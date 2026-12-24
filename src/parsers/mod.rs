pub mod anthropic;
pub mod claude_code;
pub mod codex;
pub mod discovery;
mod gaps;
pub mod gemini;
pub mod openai;
pub mod opencode;
pub mod prompt;

use crate::analysis::finalize_session;
use crate::model::{BlockCategory, ContextBlock, Session, truncate_str};
use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Explicit or auto-detected input format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Default)]
pub enum InputFormat {
    #[default]
    Auto,
    ClaudeCode,
    Codex,
    Gemini,
    Antigravity,
    OpenCode,
    Anthropic,
    OpenAi,
    GeminiApi,
    ProxyCapture,
    Generic,
}

/// Read and parse a file from disk into a finalized `Session`.
pub fn parse_file(path: &Path, format: InputFormat) -> Result<Session> {
    let bytes = std::fs::read(path)
        .with_context(|| format!("failed to read context file {}", path.display()))?;
    let fallback_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("session");
    parse_bytes(&bytes, fallback_name, Some(path.to_path_buf()), format)
}

/// Parse raw JSON or JSONL bytes into a finalized `Session`.
pub fn parse_bytes(
    bytes: &[u8],
    fallback_name: &str,
    source_path: Option<PathBuf>,
    format: InputFormat,
) -> Result<Session> {
    let text = std::str::from_utf8(bytes).context("input is not valid UTF-8")?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        bail!("input is empty");
    }

    let resolved = match format {
        InputFormat::Auto => detect_format(trimmed, source_path.as_deref()),
        explicit => explicit,
    };

    let mut session = match resolved {
        InputFormat::ProxyCapture => opencode::parse_proxy_capture_jsonl(trimmed, fallback_name)?,
        InputFormat::ClaudeCode => claude_code::parse_claude_code_jsonl(trimmed, fallback_name)?,
        InputFormat::Codex => codex::parse_codex_jsonl(trimmed, fallback_name)?,
        InputFormat::Gemini | InputFormat::Antigravity => {
            gemini::parse_gemini_or_antigravity(trimmed, fallback_name, resolved)?
        }
        InputFormat::OpenCode => opencode::parse_opencode_or_generic(trimmed, fallback_name)?,
        InputFormat::Anthropic => {
            let val: Value = serde_json::from_str(trimmed).context("invalid Anthropic JSON")?;
            anthropic::parse_anthropic_json(&val, fallback_name)?
        }
        InputFormat::OpenAi => {
            let val: Value = serde_json::from_str(trimmed).context("invalid OpenAI JSON")?;
            openai::parse_openai_json(&val, fallback_name)?
        }
        InputFormat::GeminiApi => {
            let val: Value = serde_json::from_str(trimmed).context("invalid Gemini API JSON")?;
            gemini::parse_gemini_api_json(&val, fallback_name)?
        }
        InputFormat::Generic | InputFormat::Auto => {
            opencode::parse_opencode_or_generic(trimmed, fallback_name)?
        }
    };

    session.source_path = source_path;
    finalize_session(&mut session);
    Ok(session)
}

/// Parse a single raw LLM API request JSON into a `Turn` (used by proxy & capture replay).
pub fn parse_api_request_value(
    val: &Value,
    provider_hint: Option<&str>,
    fallback_name: &str,
) -> Result<Session> {
    let mut session = match provider_hint {
        Some("anthropic") => anthropic::parse_anthropic_json(val, fallback_name)?,
        Some("openai") => openai::parse_openai_json(val, fallback_name)?,
        Some("gemini") => gemini::parse_gemini_api_json(val, fallback_name)?,
        _ => {
            if is_gemini_api_object(val) {
                gemini::parse_gemini_api_json(val, fallback_name)?
            } else if is_anthropic_object(val) {
                anthropic::parse_anthropic_json(val, fallback_name)?
            } else if is_openai_object(val) {
                openai::parse_openai_json(val, fallback_name)?
            } else {
                opencode::parse_generic_value(val, fallback_name)?
            }
        }
    };
    finalize_session(&mut session);
    Ok(session)
}

fn detect_format(trimmed: &str, path: Option<&Path>) -> InputFormat {
    // Path hints first for known directory structures
    if let Some(p) = path {
        let p_str = p.to_string_lossy();
        if p_str.contains("/.claude/projects/") || p_str.contains("\\.claude\\projects\\") {
            return InputFormat::ClaudeCode;
        }
        if p_str.contains("/.codex/sessions/") || p_str.contains("\\.codex\\sessions\\") {
            return InputFormat::Codex;
        }
        if p_str.contains("/.gemini/antigravity/") || p_str.contains("\\.gemini\\antigravity\\") {
            return InputFormat::Antigravity;
        }
        if p_str.contains("/.gemini/tmp/") || p_str.contains("\\.gemini\\tmp\\") {
            return InputFormat::Gemini;
        }
        if p_str.contains("/opencode/") || p_str.contains("\\opencode\\") {
            return InputFormat::OpenCode;
        }
    }

    // Try single JSON document first
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        if val.get("record_type").and_then(|x| x.as_str()) == Some("proxy_capture") {
            return InputFormat::ProxyCapture;
        }
        if matches!(
            val.get("type").and_then(|x| x.as_str()),
            Some("session_meta" | "response_item" | "turn_context" | "event_msg")
        ) {
            return InputFormat::Codex;
        }
        if val.get("sessionId").is_some() && val.get("message").is_some() {
            return InputFormat::ClaudeCode;
        }
        if val.get("turns").and_then(|v| v.as_array()).is_some()
            && val.get("context_limit").is_some()
        {
            return InputFormat::Generic;
        }
        let target = val.get("request").unwrap_or(&val);
        if is_gemini_api_object(target) {
            return InputFormat::GeminiApi;
        }
        if is_gemini_cli_session(&val) {
            return InputFormat::Gemini;
        }
        if is_anthropic_object(target) {
            return InputFormat::Anthropic;
        }
        if is_openai_object(target) {
            return InputFormat::OpenAi;
        }
        return InputFormat::OpenCode;
    }

    // Otherwise inspect JSONL lines
    let sample_lines: Vec<Value> = trimmed
        .lines()
        .filter(|l| !l.trim().is_empty())
        .take(15)
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .collect();

    if sample_lines.is_empty() {
        return InputFormat::Generic;
    }

    for v in &sample_lines {
        if v.get("record_type").and_then(|x| x.as_str()) == Some("proxy_capture") {
            return InputFormat::ProxyCapture;
        }
        if let Some(t) = v.get("type").and_then(|x| x.as_str()) {
            if matches!(
                t,
                "session_meta" | "response_item" | "turn_context" | "event_msg"
            ) {
                return InputFormat::Codex;
            }
            if matches!(t, "user" | "assistant" | "summary" | "progress")
                && (v.get("message").is_some()
                    || v.get("sessionId").is_some()
                    || v.get("uuid").is_some())
            {
                return InputFormat::ClaudeCode;
            }
        }
        if v.get("sessionId").is_some() && v.get("parentUuid").is_some() {
            return InputFormat::ClaudeCode;
        }
        if v.get("usageMetadata").is_some()
            || v.get("candidates").is_some()
            || v.get("parts").and_then(|p| p.as_array()).is_some()
        {
            return InputFormat::Antigravity;
        }
    }

    InputFormat::Generic
}

pub(crate) fn is_gemini_api_object(v: &Value) -> bool {
    v.get("contents").and_then(|x| x.as_array()).is_some()
        || v.get("systemInstruction").is_some()
        || v.get("system_instruction").is_some()
}

fn is_gemini_cli_session(v: &Value) -> bool {
    if let Some(msgs) = v.get("messages").and_then(|m| m.as_array()) {
        return msgs.iter().any(|m| {
            matches!(
                m.get("type").and_then(|t| t.as_str()),
                Some("gemini" | "info" | "error")
            ) || m.get("thoughts").is_some()
        });
    }
    false
}

pub(crate) fn is_anthropic_object(v: &Value) -> bool {
    if v.get("anthropic_version").is_some() {
        return true;
    }
    if v.get("system").is_some() && v.get("messages").and_then(|m| m.as_array()).is_some() {
        return true;
    }
    if let Some(model) = v.get("model").and_then(|m| m.as_str())
        && model.to_lowercase().contains("claude")
        && v.get("messages").is_some()
    {
        return true;
    }
    if let Some(tools) = v.get("tools").and_then(|t| t.as_array())
        && tools.iter().any(|t| t.get("input_schema").is_some())
    {
        return true;
    }
    if let Some(msgs) = v.get("messages").and_then(|m| m.as_array()) {
        for m in msgs {
            if let Some(parts) = m.get("content").and_then(|c| c.as_array())
                && parts.iter().any(|p| {
                    matches!(
                        p.get("type").and_then(|t| t.as_str()),
                        Some("tool_use" | "tool_result" | "thinking" | "redacted_thinking")
                    )
                })
            {
                return true;
            }
        }
    }
    false
}

pub(crate) fn is_openai_object(v: &Value) -> bool {
    if v.get("input").is_some() && (v.get("instructions").is_some() || v.get("model").is_some()) {
        return true;
    }
    if v.get("messages").and_then(|m| m.as_array()).is_some() {
        return true;
    }
    false
}

/// Group tool names logically (e.g. `mcp__github__get_issue` -> `mcp:github`).
pub(crate) fn classify_tool_group(tool_name: &str) -> String {
    if let Some(rest) = tool_name.strip_prefix("mcp__") {
        if let Some((server, _)) = rest.split_once("__") {
            return format!("mcp:{server}");
        }
        return format!("mcp:{rest}");
    }
    if let Some(rest) = tool_name.strip_prefix("mcp_")
        && let Some((server, _)) = rest.split_once('_')
    {
        return format!("mcp:{server}");
    }
    if let Some((prefix, _)) = tool_name.split_once(':') {
        return prefix.to_string();
    }
    if let Some((prefix, _)) = tool_name.split_once('/') {
        return prefix.to_string();
    }
    if let Some((prefix, _)) = tool_name.split_once('.') {
        return prefix.to_string();
    }
    tool_name.to_string()
}

/// Extract file path from tool call arguments or JSON payloads when present.
pub(crate) fn extract_file_path(args: &Value) -> Option<String> {
    if let Some(obj) = args.as_object() {
        for key in [
            "file_path",
            "path",
            "Path",
            "TargetFile",
            "AbsolutePath",
            "filename",
            "file",
            "target_file",
            "filepath",
        ] {
            if let Some(s) = obj.get(key).and_then(|v| v.as_str())
                && !s.trim().is_empty()
            {
                return Some(s.trim().to_string());
            }
        }
    }
    if let Some(s) = args.as_str()
        && let Ok(parsed) = serde_json::from_str::<Value>(s)
    {
        return extract_file_path(&parsed);
    }
    None
}

/// Extract concise command preview for bash/shell tool calls.
pub(crate) fn extract_command_preview(args: &Value) -> Option<String> {
    if let Some(obj) = args.as_object() {
        for key in ["command", "CommandLine", "cmd", "script"] {
            if let Some(s) = obj.get(key).and_then(|v| v.as_str())
                && !s.trim().is_empty()
            {
                return Some(truncate_str(s.trim(), 48));
            }
        }
    }
    if let Some(s) = args.as_str()
        && let Ok(parsed) = serde_json::from_str::<Value>(s)
    {
        return extract_command_preview(&parsed);
    }
    None
}

pub(crate) fn value_to_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_else(|_| other.to_string()),
    }
}

/// The first thing the user typed, without the wrappers agents put around it.
pub(crate) fn infer_title_from_blocks(blocks: &[ContextBlock], fallback: &str) -> String {
    let user = || {
        blocks
            .iter()
            .filter(|b| b.category == BlockCategory::User)
            .map(|b| &*b.content)
    };
    user()
        .find_map(prompt::clean_prompt)
        .or_else(|| user().find_map(prompt::command_line))
        .map_or_else(
            || fallback.to_string(),
            |t| truncate_str(&t, prompt::TITLE_CHARS),
        )
}

pub(crate) fn parse_rfc3339(s: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|dt| dt.with_timezone(&chrono::Utc))
}
