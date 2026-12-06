use crate::analysis::finalize_session;
use crate::model::{
    ProxyCaptureRecord, Session, SourceKind, TokenUsage, format_delta, format_tokens,
};
use crate::parsers::anthropic::parse_anthropic_usage;
use crate::parsers::discovery::default_captures_dir;
use crate::parsers::gemini::parse_gemini_usage;
use crate::parsers::openai::parse_openai_usage;
use crate::parsers::parse_api_request_value;
use crate::proxy_edits::{ProxyEdits, ToolTarget};
use crate::tokenizer::model_context_limit;
use anyhow::{Context, Result};
use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use bytes::Bytes;
use chrono::Utc;
use futures_util::StreamExt;
use serde_json::Value;
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

#[derive(Debug, Clone)]
pub struct ProxyConfig {
    pub bind_addr: SocketAddr,
    pub upstream: UpstreamMode,
    pub capture_path: PathBuf,
    pub log_to_stderr: bool,
}

#[derive(Debug, Clone)]
pub enum UpstreamMode {
    Auto,
    Fixed(String),
}

impl UpstreamMode {
    pub fn parse(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "auto" => Self::Auto,
            "anthropic" => Self::Fixed("https://api.anthropic.com".to_string()),
            "openai" => Self::Fixed("https://api.openai.com".to_string()),
            "gemini" => Self::Fixed("https://generativelanguage.googleapis.com".to_string()),
            _ => Self::Fixed(s.trim_end_matches('/').to_string()),
        }
    }
}

struct ProxyState {
    edits: Option<ProxyEdits>,
    client: reqwest::Client,
    config: ProxyConfig,
    session: Mutex<Session>,
    tx: watch::Sender<Session>,
    capture_file: Mutex<Option<std::fs::File>>,
}

pub fn default_capture_file_path() -> PathBuf {
    let dir = default_captures_dir();
    let _ = std::fs::create_dir_all(&dir);
    let ts = Utc::now().format("%Y%m%d-%H%M%S");
    dir.join(format!("proxy-{ts}.jsonl"))
}

impl ProxyState {
    fn open(
        config: ProxyConfig,
        edits: Option<ProxyEdits>,
    ) -> Result<(Arc<Self>, watch::Receiver<Session>)> {
        if let Some(parent) = config.capture_path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create capture dir {}", parent.display()))?;
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&config.capture_path)
            .with_context(|| {
                format!(
                    "failed to open capture file {}",
                    config.capture_path.display()
                )
            })?;

        let initial_session = Session {
            id: format!("proxy-{}", Utc::now().format("%H%M%S")),
            title: format!("Live Proxy ({})", config.bind_addr),
            source: SourceKind::ProxyCapture,
            source_path: Some(config.capture_path.clone()),
            model: "waiting for request...".to_string(),
            context_limit: 200_000,
            turns: Vec::new(),
        };

        let (tx, rx) = watch::channel(initial_session.clone());
        let client = reqwest::Client::builder()
            .build()
            .context("failed to build upstream HTTP client")?;

        let state = Arc::new(ProxyState {
            edits,
            client,
            config,
            session: Mutex::new(initial_session),
            tx,
            capture_file: Mutex::new(Some(file)),
        });

        Ok((state, rx))
    }

    fn prepare_inference(
        &self,
        body: &mut Bytes,
        provider: &str,
        path_and_query: &str,
        headers: &HeaderMap,
    ) -> Option<(usize, Value)> {
        let mut request: Value = serde_json::from_slice(body).ok()?;
        let (targets, changed) = self
            .edits
            .as_ref()
            .map(|edits| edits.apply(&mut request, provider, path_and_query, headers))
            .unwrap_or_default();
        if changed {
            *body = Bytes::from(serde_json::to_vec(&request).expect("JSON value serializes"));
        }
        let turn = record_incoming_turn(self, &request, provider, body.len(), &targets)?;
        Some((turn, request))
    }
}

/// Start the transparent HTTP proxy server and return a watch receiver for live `Session` updates.
pub async fn spawn_proxy(
    config: ProxyConfig,
    edits: Option<ProxyEdits>,
) -> Result<(watch::Receiver<Session>, SocketAddr)> {
    let bind_addr = config.bind_addr;
    let (state, rx) = ProxyState::open(config, edits)?;
    let app = Router::new()
        .route("/", any(handle_proxy))
        .route("/{*path}", any(handle_proxy))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(bind_addr)
        .await
        .with_context(|| format!("failed to bind proxy to {bind_addr}"))?;
    let actual_addr = listener.local_addr()?;

    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            eprintln!("[cviz proxy] server error: {e}");
        }
    });

    Ok((rx, actual_addr))
}

async fn handle_proxy(State(state): State<Arc<ProxyState>>, req: Request) -> Response {
    let method = req.method().clone();
    let uri = req.uri().clone();
    let path_and_query = uri
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or("/")
        .to_string();
    let path_only = uri.path().to_string();
    let headers = req.headers().clone();

    // Collect request body (up to 64MB)
    let mut body_bytes = match axum::body::to_bytes(req.into_body(), 64 * 1024 * 1024).await {
        Ok(b) => b,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                format!("cviz proxy failed reading request body: {e}"),
            )
                .into_response();
        }
    };

    let (provider, upstream_base) = resolve_upstream(&state.config.upstream, &path_only, &headers);
    let target_url = format!("{upstream_base}{path_and_query}");

    let capture = if is_inference_path(&path_only) {
        state.prepare_inference(&mut body_bytes, &provider, &path_and_query, &headers)
    } else {
        None
    };

    // Build upstream request
    let Ok(req_method) = reqwest::Method::from_bytes(method.as_str().as_bytes()) else {
        return (StatusCode::BAD_REQUEST, "invalid HTTP method").into_response();
    };
    let mut builder = state.client.request(req_method, &target_url);

    for (name, val) in &headers {
        let lower = name.as_str().to_ascii_lowercase();
        // Strip hop-by-hop headers and host/content-length/accept-encoding
        if matches!(
            lower.as_str(),
            "host"
                | "content-length"
                | "connection"
                | "transfer-encoding"
                | "accept-encoding"
                | "keep-alive"
                | "proxy-connection"
        ) {
            continue;
        }
        if let (Ok(rn), Ok(rv)) = (
            reqwest::header::HeaderName::from_bytes(name.as_str().as_bytes()),
            reqwest::header::HeaderValue::from_bytes(val.as_bytes()),
        ) {
            builder = builder.header(rn, rv);
        }
    }
    builder = builder.body(body_bytes);

    let upstream_resp = match builder.send().await {
        Ok(r) => r,
        Err(e) => {
            return (
                StatusCode::BAD_GATEWAY,
                format!("cviz proxy upstream error ({target_url}): {e}"),
            )
                .into_response();
        }
    };

    let status_u16 = upstream_resp.status().as_u16();
    let status = StatusCode::from_u16(status_u16).unwrap_or(StatusCode::BAD_GATEWAY);

    let mut resp_headers = HeaderMap::new();
    for (name, val) in upstream_resp.headers() {
        let lower = name.as_str().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "transfer-encoding" | "connection" | "content-length" | "content-encoding"
        ) {
            continue;
        }
        if let (Ok(hn), Ok(hv)) = (
            HeaderName::from_bytes(name.as_str().as_bytes()),
            HeaderValue::from_bytes(val.as_bytes()),
        ) {
            resp_headers.insert(hn, hv);
        }
    }

    // Stream response transparently while passively sniffing token usage metadata
    let state_clone = Arc::clone(&state);
    let provider_clone = provider.clone();
    let path_clone = path_only.clone();

    let byte_stream = upstream_resp.bytes_stream();
    let sniff_buf: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let sniff_buf_clone = Arc::clone(&sniff_buf);

    let wrapped = async_stream(
        byte_stream,
        move |chunk_res| {
            if let Ok(chunk) = chunk_res
                && let Ok(mut buf) = sniff_buf_clone.lock()
                && buf.len() < 512 * 1024
            {
                buf.extend_from_slice(chunk);
            }
        },
        move || {
            // Executed when upstream response finishes streaming
            if let Some((turn_idx, req_val)) = capture.as_ref() {
                let raw_resp = sniff_buf.lock().map(|b| b.clone()).unwrap_or_default();
                let usage = sniff_usage_from_response(&raw_resp, &provider_clone);
                finalize_captured_turn(
                    &state_clone,
                    *turn_idx,
                    req_val,
                    &provider_clone,
                    &path_clone,
                    status_u16,
                    usage,
                );
            }
        },
    );

    let mut response = Response::new(Body::from_stream(wrapped));
    *response.status_mut() = status;
    *response.headers_mut() = resp_headers;
    response
}

fn async_stream<S, F, D>(
    mut inner: S,
    on_chunk: F,
    on_done: D,
) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>>
where
    S: futures_util::Stream<Item = Result<Bytes, reqwest::Error>> + Unpin + Send + 'static,
    F: Fn(&Result<Bytes, reqwest::Error>) + Send + 'static,
    D: FnOnce() + Send + 'static,
{
    let mut on_done = Some(on_done);
    futures_util::stream::poll_fn(move |cx| match inner.poll_next_unpin(cx) {
        std::task::Poll::Ready(Some(item)) => {
            on_chunk(&item);
            let mapped = item.map_err(std::io::Error::other);
            std::task::Poll::Ready(Some(mapped))
        }
        std::task::Poll::Ready(None) => {
            if let Some(done) = on_done.take() {
                done();
            }
            std::task::Poll::Ready(None)
        }
        std::task::Poll::Pending => std::task::Poll::Pending,
    })
}

fn record_incoming_turn(
    state: &ProxyState,
    req_val: &Value,
    provider: &str,
    raw_bytes: usize,
    targets: &HashMap<String, ToolTarget>,
) -> Option<usize> {
    let mut parsed = parse_api_request_value(req_val, Some(provider), "live").ok()?;
    let mut turn = parsed.turns.pop()?;
    for block in &mut turn.blocks {
        if block.category == crate::model::BlockCategory::ToolResult {
            block.live_target = block
                .tool_call_id
                .as_ref()
                .and_then(|id| targets.get(id))
                .cloned();
        }
    }
    turn.timestamp = Some(Utc::now());
    turn.raw_request_bytes = Some(raw_bytes);

    let mut session = state.session.lock().ok()?;
    if session.turns.is_empty() {
        session.title = parsed.title;
    }
    if let Some(ref m) = turn.model {
        session.model = m.clone();
        session.context_limit = model_context_limit(m);
    }
    turn.index = session.turns.len() + 1;
    let turn_idx = turn.index;
    session.turns.push(turn);
    finalize_session(&mut session);

    if state.config.log_to_stderr
        && let Some(t) = session.turns.last()
    {
        eprintln!(
            "[cviz] Turn {:>2} | {:<9} | {:<24} | {:>7} tok ({:>7}) | cache {:>4.0}%",
            t.index,
            provider,
            session.model,
            format_tokens(t.total_tokens),
            format_delta(t.delta_tokens),
            t.cache_hit_ratio() * 100.0
        );
    }

    let _ = state.tx.send(session.clone());
    Some(turn_idx)
}

fn finalize_captured_turn(
    state: &ProxyState,
    turn_idx: usize,
    req_val: &Value,
    provider: &str,
    path: &str,
    status: u16,
    usage: Option<TokenUsage>,
) {
    if let Ok(mut session) = state.session.lock()
        && let Some(u) = usage.clone()
        && let Some(turn) = session.turns.get_mut(turn_idx.saturating_sub(1))
    {
        turn.usage = Some(u);
        finalize_session(&mut session);
        let _ = state.tx.send(session.clone());
    }

    let record = ProxyCaptureRecord {
        record_type: "proxy_capture".to_string(),
        turn_index: turn_idx,
        timestamp: Utc::now(),
        provider: provider.to_string(),
        path: path.to_string(),
        status,
        request: req_val.clone(),
        usage,
        response_preview: None,
    };

    if let Ok(mut guard) = state.capture_file.lock()
        && let Some(ref mut file) = *guard
        && let Ok(line) = serde_json::to_string(&record)
    {
        let _ = writeln!(file, "{line}");
        let _ = file.flush();
    }
}

fn resolve_upstream(mode: &UpstreamMode, path: &str, headers: &HeaderMap) -> (String, String) {
    let detected = if path.contains("/messages")
        || headers.contains_key("anthropic-version")
        || headers.contains_key("x-api-key")
    {
        ("anthropic", "https://api.anthropic.com")
    } else if path.contains("generateContent")
        || path.contains("streamGenerateContent")
        || path.starts_with("/v1beta/models")
    {
        ("gemini", "https://generativelanguage.googleapis.com")
    } else {
        ("openai", "https://api.openai.com")
    };

    match mode {
        UpstreamMode::Auto => (detected.0.to_string(), detected.1.to_string()),
        UpstreamMode::Fixed(url) => (detected.0.to_string(), url.clone()),
    }
}

fn is_inference_path(path: &str) -> bool {
    path.contains("/messages")
        || path.contains("/chat/completions")
        || path.contains("/responses")
        || path.contains("generateContent")
        || path.contains("streamGenerateContent")
}

/// Extract token usage from either a plain JSON response or SSE `data: {...}` stream chunks.
fn sniff_usage_from_response(raw: &[u8], provider: &str) -> Option<TokenUsage> {
    let text = std::str::from_utf8(raw).ok()?;

    // Case 1: Single non-streaming JSON response
    if let Ok(v) = serde_json::from_str::<Value>(text.trim()) {
        return match provider {
            "anthropic" => parse_anthropic_usage(v.get("usage")),
            "gemini" => parse_gemini_usage(v.get("usageMetadata")),
            _ => parse_openai_usage(v.get("usage")),
        };
    }

    // Case 2: SSE streaming chunks (`data: { ... }`)
    let mut acc = TokenUsage::default();
    let mut saw_any = false;
    for line in text.lines() {
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let payload = data.trim();
        if payload.is_empty() || payload == "[DONE]" {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(payload) else {
            continue;
        };

        // Anthropic SSE: `message_start` has input/cache tokens, `message_delta` has output tokens
        if let Some(u) = parse_anthropic_usage(v.pointer("/message/usage")) {
            acc.input_tokens = acc.input_tokens.max(u.input_tokens);
            acc.cache_read_tokens = acc.cache_read_tokens.max(u.cache_read_tokens);
            acc.cache_write_tokens = acc.cache_write_tokens.max(u.cache_write_tokens);
            acc.output_tokens = acc.output_tokens.max(u.output_tokens);
            saw_any = true;
        }
        if let Some(u) = parse_anthropic_usage(v.get("usage")) {
            if u.input_tokens > 0 {
                acc.input_tokens = acc.input_tokens.max(u.input_tokens);
            }
            acc.cache_read_tokens = acc.cache_read_tokens.max(u.cache_read_tokens);
            acc.cache_write_tokens = acc.cache_write_tokens.max(u.cache_write_tokens);
            acc.output_tokens = acc.output_tokens.max(u.output_tokens);
            saw_any = true;
        }
        // OpenAI Chat / Responses SSE
        if let Some(u) = parse_openai_usage(v.get("usage").or_else(|| v.pointer("/response/usage")))
        {
            acc = u;
            saw_any = true;
        }
        // Gemini SSE
        if let Some(u) = parse_gemini_usage(v.get("usageMetadata")) {
            acc = u;
            saw_any = true;
        }
    }

    if saw_any { Some(acc) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::BlockCategory;
    use crate::parsers::{InputFormat, parse_file};
    use crate::tui::app::App;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    #[test]
    fn inspector_edits_reach_forwarding_body_and_capture() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.jsonl");
        let edits = ProxyEdits::default();
        let config = ProxyConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            upstream: UpstreamMode::Auto,
            capture_path: path.clone(),
            log_to_stderr: false,
        };
        let (state, rx) = ProxyState::open(config, Some(edits.clone())).unwrap();
        let original = Bytes::from_static(
            br#"{ "input": [
            {"type":"function_call_output","call_id":"read-1","output":"original"}] }"#,
        );
        let prepare = |mut body: Bytes| {
            let (idx, value) = state
                .prepare_inference(&mut body, "openai", "/v1/responses", &HeaderMap::new())
                .unwrap();
            finalize_captured_turn(&state, idx, &value, "openai", "/v1/responses", 200, None);
            body
        };
        assert_eq!(prepare(original.clone()), original);
        let mut app = App::new(rx.borrow().clone(), Some("proxy".into()), None);
        app.proxy_edits = Some(edits);
        app.jump_to_category_in_inspector(BlockCategory::ToolResult);
        app.open_editor(false);
        app.editor_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        app.editor.as_mut().unwrap().insert("summary");
        app.editor_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        let effective = prepare(original.clone());
        let mut expected: Value = serde_json::from_slice(&original).unwrap();
        expected["input"][0]["output"] = "summary".into();
        assert_eq!(
            serde_json::from_slice::<Value>(&effective).unwrap(),
            expected
        );
        let replay = parse_file(&path, InputFormat::ProxyCapture).unwrap();
        assert_eq!(replay.turns[0].blocks[0].content, "original");
        assert_eq!(replay.turns[1].blocks[0].content, "summary");
        assert_eq!(
            rx.borrow().turns[1].raw_request_bytes,
            Some(effective.len())
        );

        app.apply_live_update(rx.borrow().clone());
        app.open_editor(true);
        app.editor_key(KeyCode::Enter.into());
        expected["input"][0]["output"] = "[output removed]".into();
        assert_eq!(
            serde_json::from_slice::<Value>(&prepare(original.clone())).unwrap(),
            expected
        );

        app.apply_live_update(rx.borrow().clone());
        app.open_editor(false);
        app.editor_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
        app.editor_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert_eq!(prepare(original.clone()), original);
    }
}
