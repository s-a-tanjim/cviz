//! Streaming scanners: one transcript file -> one [`SessionSummary`].
//!
//! Lines are read into a reused buffer and decoded into structs that declare only the fields we
//! need, so message bodies are skipped rather than allocated. A line that does not decode (the
//! agent may still be writing it) is ignored.

use super::roots::SessionFile;
use super::{ScanState, SessionSummary, TokenTotals, UsageBucket, project, short_id};
use crate::model::{BlockCategory, SourceKind};
use crate::parsers::prompt::{PROMPT_CHARS, TITLE_CHARS, clean_prompt, collapse, command_line};
use crate::parsers::{InputFormat, parse_file, parse_rfc3339};
use crate::tokenizer::{estimate_request_cost_usd, model_context_limit};
use chrono::{DateTime, Local, NaiveDate, Utc};
use serde::Deserialize;
use serde::de::{Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// Largest file handed to the full parser for formats without a scanner here.
const FALLBACK_MAX_BYTES: u64 = 4 * 1024 * 1024;

/// Scan one file. `None` if it has disappeared or `stop` was raised.
pub fn scan_file(file: &SessionFile, stop: &AtomicBool) -> Option<SessionSummary> {
    let scanned = match file.source {
        SourceKind::ClaudeCode => scan_claude(file, stop),
        SourceKind::Codex => scan_codex(file, stop),
        SourceKind::Antigravity => scan_antigravity(file, stop),
        _ => scan_fallback(file),
    };
    match scanned {
        _ if stop.load(Ordering::Relaxed) => None,
        Ok(scan) => Some(scan.into_summary(file)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(_) => Some(SessionSummary::stub(file, ScanState::MetadataOnly)),
    }
}

/// One model request, normalised across formats.
struct Request {
    at: Option<DateTime<Utc>>,
    model: String,
    tokens: TokenTotals,
    /// Part of `tokens.cache_write` with a 1-hour lifetime, which costs more.
    cache_write_1h: u64,
    /// What was in the window, answer included; `None` when it is not this session's own window.
    window: Option<TokenTotals>,
}

/// Format-independent accumulator.
#[derive(Default)]
struct Scan {
    session_id: Option<String>,
    title: Option<String>,
    /// Used when there is neither a title nor a prompt.
    fallback_title: Option<String>,
    first_prompt: Option<String>,
    cwd: Option<PathBuf>,
    /// Claude Code's folder name for the launch directory.
    claude_folder: Option<String>,
    git_branch: Option<String>,
    started: Option<DateTime<Utc>>,
    last_active: Option<DateTime<Utc>>,
    is_subagent: bool,
    requests: Vec<Request>,
    prompts: Vec<Option<DateTime<Utc>>>,
    context_limit: Option<u64>,
    compactions: u64,
}

impl Scan {
    /// Parse a record's timestamp and widen the session's time span.
    fn seen(&mut self, timestamp: Option<&str>) -> Option<DateTime<Utc>> {
        let at = parse_rfc3339(timestamp?)?;
        self.started = Some(self.started.map_or(at, |s| s.min(at)));
        self.last_active = Some(self.last_active.map_or(at, |l| l.max(at)));
        Some(at)
    }

    /// Record a user message if any of its parts is text the user typed.
    fn prompt(&mut self, at: Option<DateTime<Utc>>, content: &Texts) {
        if let Some(text) = content.0.iter().find_map(|t| clean_prompt(t)) {
            self.first_prompt.get_or_insert(text);
            self.prompts.push(at);
        }
    }

    fn into_summary(self, file: &SessionFile) -> SessionSummary {
        let mut s = SessionSummary::stub(file, ScanState::Full);
        s.is_subagent |= self.is_subagent;
        if let Some(id) = self.session_id {
            s.session_id = id;
        }
        s.title = self
            .title
            .or_else(|| self.first_prompt.clone())
            .or(self.fallback_title)
            .map(|t| collapse(&t, TITLE_CHARS))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| short_id(&s.session_id));
        s.first_prompt = self.first_prompt;
        s.project_root = self
            .cwd
            .as_deref()
            .map(|cwd| project::project_root(cwd, self.claude_folder.as_deref()));
        s.cwd = self.cwd;
        s.git_branch = self.git_branch.filter(|b| !b.is_empty());
        s.started = self.started;
        s.last_active = self.last_active;
        s.compactions = self.compactions;

        let mut day = local_day(self.started.unwrap_or(file.modified));
        if !s.is_subagent {
            s.user_prompts = self.prompts.len() as u64;
            for at in self.prompts {
                let date = at.map_or(day, local_day);
                *s.prompts_by_day.entry(date).or_default() += 1;
            }
        }

        s.api_calls = self.requests.len() as u64;
        let mut buckets: BTreeMap<(NaiveDate, String), UsageBucket> = BTreeMap::new();
        let mut by_model: BTreeMap<String, u64> = BTreeMap::new();
        let mut largest_prompt = 0;
        for r in self.requests {
            // Requests without a timestamp belong to the day of the previous one.
            day = r.at.map_or(day, local_day);
            let cost = estimate_request_cost_usd(
                &r.model,
                r.tokens.context() as usize,
                r.tokens.cache_read as usize,
                r.tokens.cache_write as usize,
                r.cache_write_1h as usize,
                r.tokens.output as usize,
            );
            s.tokens += r.tokens;
            s.cost_usd += cost;
            if let Some(window) = r.window {
                // The answer counts, as it does in the turns that the parsers build.
                let held = window.total();
                s.peak_context_tokens = s.peak_context_tokens.max(held);
                s.last_context_tokens = held;
                largest_prompt = largest_prompt.max(window.context());
            }
            *by_model.entry(r.model.clone()).or_default() += r.tokens.total();
            let b = buckets
                .entry((day, r.model))
                .or_insert_with_key(|(date, model)| UsageBucket {
                    date: *date,
                    model: model.clone(),
                    tokens: TokenTotals::default(),
                    cost_usd: 0.0,
                    api_calls: 0,
                });
            b.tokens += r.tokens;
            b.cost_usd += cost;
            b.api_calls += 1;
        }
        s.buckets = buckets.into_values().collect();
        s.model = by_model.into_iter().max_by_key(|(_, n)| *n).map(|(m, _)| m);
        s.context_limit = self.context_limit.unwrap_or_else(|| {
            let known = s.model.as_deref().map_or(0, model_context_limit) as u64;
            // Some older models have an optional 1M window. The transcript does not say when it
            // is on, but a request larger than the default window proves it.
            if largest_prompt > known && known > 0 {
                largest_prompt.max(1_000_000)
            } else {
                known
            }
        });
        s
    }
}

pub(super) fn local_day(at: DateTime<Utc>) -> NaiveDate {
    at.with_timezone(&Local).date_naive()
}

/// Call `f` with each line of `path` until the end or until `stop` is raised.
fn for_each_line(path: &Path, stop: &AtomicBool, mut f: impl FnMut(&[u8])) -> io::Result<()> {
    let mut reader = BufReader::with_capacity(256 * 1024, File::open(path)?);
    let mut line = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        f(&line);
    }
    Ok(())
}

/// Every text in a message's `content`: a plain string, or the `text` of its parts. Accepts any
/// JSON value so an unexpected shape never discards the rest of the line.
#[derive(Default)]
struct Texts(Vec<String>);

impl<'de> Deserialize<'de> for Texts {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Texts;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("message content")
            }
            fn visit_str<E>(self, s: &str) -> Result<Texts, E> {
                Ok(Texts(vec![s.to_string()]))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Texts, A::Error> {
                let mut out = Vec::new();
                while let Some(Texts(part)) = seq.next_element()? {
                    out.extend(part);
                }
                Ok(Texts(out))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Texts, A::Error> {
                let mut out = Texts::default();
                while let Some(key) = map.next_key::<String>()? {
                    if key == "text" {
                        out = map.next_value()?;
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(out)
            }
            fn visit_bool<E>(self, _: bool) -> Result<Texts, E> {
                Ok(Texts::default())
            }
            fn visit_i64<E>(self, _: i64) -> Result<Texts, E> {
                Ok(Texts::default())
            }
            fn visit_u64<E>(self, _: u64) -> Result<Texts, E> {
                Ok(Texts::default())
            }
            fn visit_f64<E>(self, _: f64) -> Result<Texts, E> {
                Ok(Texts::default())
            }
            fn visit_unit<E>(self) -> Result<Texts, E> {
                Ok(Texts::default())
            }
        }
        d.deserialize_any(V)
    }
}

// ---------------------------------------------------------------------------------------------
// Claude Code
// ---------------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeLine {
    r#type: Option<String>,
    subtype: Option<String>,
    timestamp: Option<String>,
    cwd: Option<PathBuf>,
    git_branch: Option<String>,
    session_id: Option<String>,
    ai_title: Option<String>,
    custom_title: Option<String>,
    is_meta: Option<bool>,
    is_sidechain: Option<bool>,
    is_compact_summary: Option<bool>,
    message: Option<ClaudeMessage>,
}

#[derive(Deserialize)]
struct ClaudeMessage {
    id: Option<String>,
    model: Option<String>,
    usage: Option<ClaudeUsage>,
    #[serde(default)]
    content: Texts,
}

#[derive(Deserialize)]
struct ClaudeUsage {
    input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_creation: Option<ClaudeCacheCreation>,
}

/// Cache writes by lifetime; the rest of the total is short-lived.
#[derive(Deserialize)]
struct ClaudeCacheCreation {
    ephemeral_1h_input_tokens: Option<u64>,
}

/// Bookkeeping lines (request logs, modes, ...) start with their type and make up a large part
/// of a transcript. Message lines start with `parentUuid` in current versions.
fn claude_line_is_irrelevant(line: &[u8]) -> bool {
    const RELEVANT: &[&[u8]] = &[
        b"user\"",
        b"assistant\"",
        b"system\"",
        b"summary\"",
        b"ai-title\"",
        b"custom-title\"",
    ];
    line.strip_prefix(b"{\"type\":\"")
        .is_some_and(|rest| !RELEVANT.iter().any(|t| rest.starts_with(t)))
}

fn scan_claude(file: &SessionFile, stop: &AtomicBool) -> io::Result<Scan> {
    let mut scan = Scan::default();
    let mut ai_title = None;
    let mut custom_title = None;
    let mut request_by_message: HashMap<String, usize> = HashMap::new();
    let (mut boundaries, mut compact_summaries, mut legacy_summaries) = (0, 0, 0);

    for_each_line(&file.path, stop, |line| {
        if claude_line_is_irrelevant(line) {
            return;
        }
        let Ok(rec) = serde_json::from_slice::<ClaudeLine>(line) else {
            return;
        };
        let at = scan.seen(rec.timestamp.as_deref());
        if scan.cwd.is_none() {
            scan.cwd = rec.cwd;
        }
        if rec.git_branch.is_some() {
            scan.git_branch = rec.git_branch;
        }
        // Subagent lines carry the parent's id; their own is in the file name.
        if !file.is_subagent && scan.session_id.is_none() {
            scan.session_id = rec.session_id;
        }
        let sidechain = rec.is_sidechain == Some(true) && !file.is_subagent;

        match rec.r#type.as_deref() {
            Some("ai-title") => ai_title = rec.ai_title.or(ai_title.take()),
            Some("custom-title") => custom_title = rec.custom_title.or(custom_title.take()),
            Some("summary") => legacy_summaries += 1,
            Some("system") if rec.subtype.as_deref() == Some("compact_boundary") => boundaries += 1,
            Some("user") if rec.is_compact_summary == Some(true) => compact_summaries += 1,
            Some("user") if rec.is_meta != Some(true) && !sidechain => {
                if let Some(msg) = rec.message {
                    scan.prompt(at, &msg.content);
                    if scan.fallback_title.is_none() {
                        scan.fallback_title = msg.content.0.iter().find_map(|t| command_line(t));
                    }
                }
            }
            Some("assistant") => {
                let Some(ClaudeMessage {
                    id,
                    model: Some(model),
                    usage: Some(u),
                    ..
                }) = rec.message
                else {
                    return;
                };
                if model == "<synthetic>" {
                    return;
                }
                let tokens = TokenTotals {
                    input: u.input_tokens.unwrap_or(0),
                    cache_read: u.cache_read_input_tokens.unwrap_or(0),
                    cache_write: u.cache_creation_input_tokens.unwrap_or(0),
                    output: u.output_tokens.unwrap_or(0),
                };
                let cache_write_1h = u
                    .cache_creation
                    .and_then(|c| c.ephemeral_1h_input_tokens)
                    .unwrap_or(0);
                let window = (!sidechain).then_some(tokens);
                // One response spans several lines with the same message id; the last one has
                // the final usage.
                if let Some(&i) = id.as_ref().and_then(|id| request_by_message.get(id)) {
                    scan.requests[i].tokens = tokens;
                    scan.requests[i].cache_write_1h = cache_write_1h;
                    scan.requests[i].window = window;
                    return;
                }
                if let Some(id) = id {
                    request_by_message.insert(id, scan.requests.len());
                }
                scan.requests.push(Request {
                    at,
                    model,
                    tokens,
                    cache_write_1h,
                    window,
                });
            }
            _ => {}
        }
    })?;

    // Each compaction writes both a boundary and a summary line.
    scan.compactions = match boundaries.max(compact_summaries) {
        0 => legacy_summaries,
        n => n,
    };
    scan.title = custom_title.or(ai_title);
    if file.is_subagent {
        scan.title = subagent_description(&file.path).or(scan.title);
    }
    // <projects>/<folder>/<session>.jsonl, or deeper below <folder> for subagents
    scan.claude_folder = file
        .path
        .ancestors()
        .skip(1)
        .find(|a| {
            a.parent()
                .and_then(Path::file_name)
                .is_some_and(|n| n == "projects")
        })
        .and_then(Path::file_name)
        .map(|n| n.to_string_lossy().into_owned());
    Ok(scan)
}

/// Task description from the `agent-*.meta.json` next to a subagent transcript.
fn subagent_description(path: &Path) -> Option<String> {
    #[derive(Deserialize)]
    struct Meta {
        description: Option<String>,
    }
    let bytes = std::fs::read(path.with_extension("meta.json")).ok()?;
    serde_json::from_slice::<Meta>(&bytes).ok()?.description
}

// ---------------------------------------------------------------------------------------------
// Codex CLI
// ---------------------------------------------------------------------------------------------

/// First pass over a line: just enough to tell what it is.
#[derive(Deserialize)]
struct CodexHead {
    timestamp: Option<String>,
    r#type: Option<String>,
    payload: Option<CodexPayloadHead>,
}

#[derive(Deserialize)]
struct CodexPayloadHead {
    r#type: Option<String>,
    role: Option<String>,
    item: Option<CodexItemHead>,
}

#[derive(Deserialize)]
struct CodexItemHead {
    r#type: Option<String>,
}

#[derive(Deserialize)]
struct CodexLine<P> {
    payload: P,
}

#[derive(Deserialize)]
struct CodexMeta {
    id: Option<String>,
    cwd: Option<PathBuf>,
    git: Option<CodexGit>,
    thread_source: Option<String>,
}

#[derive(Deserialize)]
struct CodexGit {
    branch: Option<String>,
}

#[derive(Deserialize)]
struct CodexTurnContext {
    cwd: Option<PathBuf>,
    model: Option<String>,
}

#[derive(Deserialize)]
struct CodexTokenCount {
    info: Option<CodexTokenInfo>,
}

#[derive(Deserialize)]
struct CodexTokenInfo {
    total_token_usage: Option<CodexUsage>,
    last_token_usage: Option<CodexUsage>,
    model_context_window: Option<u64>,
}

/// `input_tokens` includes both cached and cache-written tokens.
#[derive(Deserialize, Clone, Copy, Default, PartialEq)]
#[serde(default)]
struct CodexUsage {
    input_tokens: u64,
    cached_input_tokens: u64,
    cache_write_input_tokens: u64,
    output_tokens: u64,
}

impl CodexUsage {
    /// Usage since `prev`; `None` if any counter went backwards.
    fn since(self, prev: Self) -> Option<Self> {
        Some(Self {
            input_tokens: self.input_tokens.checked_sub(prev.input_tokens)?,
            cached_input_tokens: self
                .cached_input_tokens
                .checked_sub(prev.cached_input_tokens)?,
            cache_write_input_tokens: self
                .cache_write_input_tokens
                .checked_sub(prev.cache_write_input_tokens)?,
            output_tokens: self.output_tokens.checked_sub(prev.output_tokens)?,
        })
    }

    fn totals(self) -> TokenTotals {
        TokenTotals {
            input: self
                .input_tokens
                .saturating_sub(self.cached_input_tokens)
                .saturating_sub(self.cache_write_input_tokens),
            cache_read: self.cached_input_tokens,
            cache_write: self.cache_write_input_tokens,
            output: self.output_tokens,
        }
    }
}

#[derive(Deserialize)]
struct CodexUserItem {
    item: CodexContent,
}

#[derive(Deserialize)]
struct CodexContent {
    #[serde(default)]
    content: Texts,
}

#[derive(Deserialize)]
struct CodexUserEvent {
    #[serde(default)]
    message: Texts,
}

fn payload<'a, P: Deserialize<'a>>(line: &'a [u8]) -> Option<P> {
    serde_json::from_slice::<CodexLine<P>>(line)
        .ok()
        .map(|l| l.payload)
}

fn scan_codex(file: &SessionFile, stop: &AtomicBool) -> io::Result<Scan> {
    let mut scan = Scan::default();
    let mut model = "gpt-5-codex".to_string();
    let mut previous = CodexUsage::default();
    let mut has_meta = false;
    // The same prompt is logged up to three ways depending on the Codex version. Keep them
    // apart and use the most reliable kind the file has.
    let mut prompts: [Vec<(Option<DateTime<Utc>>, Texts)>; 3] = Default::default();
    let mut compactions = [0u64; 2];

    for_each_line(&file.path, stop, |line| {
        let Ok(head) = serde_json::from_slice::<CodexHead>(line) else {
            return;
        };
        let at = scan.seen(head.timestamp.as_deref());
        let (kind, role, item) = match &head.payload {
            Some(p) => (
                p.r#type.as_deref(),
                p.role.as_deref(),
                p.item.as_ref().and_then(|i| i.r#type.as_deref()),
            ),
            None => (None, None, None),
        };
        match (head.r#type.as_deref(), kind) {
            // A forked thread repeats its parent's meta after its own.
            (Some("session_meta"), _) if !has_meta => {
                if let Some(meta) = payload::<CodexMeta>(line) {
                    has_meta = true;
                    scan.session_id = meta.id;
                    scan.cwd = meta.cwd.or(scan.cwd.take());
                    scan.git_branch = meta.git.and_then(|g| g.branch);
                    scan.is_subagent = meta.thread_source.as_deref() == Some("subagent");
                }
            }
            (Some("turn_context"), _) => {
                if let Some(ctx) = payload::<CodexTurnContext>(line) {
                    if scan.cwd.is_none() {
                        scan.cwd = ctx.cwd;
                    }
                    model = ctx.model.unwrap_or_else(|| std::mem::take(&mut model));
                }
            }
            (Some("event_msg"), Some("token_count")) => {
                let Some(info) = payload::<CodexTokenCount>(line).and_then(|p| p.info) else {
                    return;
                };
                scan.context_limit = info.model_context_window.or(scan.context_limit);
                // Events repeat, so measure requests by how far the running total moved. If the
                // total was reset, fall back to the request's own numbers.
                let usage = match (info.total_token_usage, info.last_token_usage) {
                    (Some(total), last) => {
                        let delta = total.since(previous).or(last).unwrap_or(total);
                        previous = total;
                        delta
                    }
                    (None, Some(last)) => last,
                    (None, None) => return,
                };
                if usage != CodexUsage::default() {
                    let window = info.last_token_usage.unwrap_or(usage);
                    scan.requests.push(Request {
                        at,
                        model: model.clone(),
                        tokens: usage.totals(),
                        cache_write_1h: 0,
                        window: Some(window.totals()),
                    });
                }
            }
            (Some("event_msg"), Some("item_completed")) if item == Some("UserMessage") => {
                if let Some(p) = payload::<CodexUserItem>(line) {
                    prompts[0].push((at, p.item.content));
                }
            }
            (Some("event_msg"), Some("user_message")) => {
                if let Some(p) = payload::<CodexUserEvent>(line) {
                    prompts[1].push((at, p.message));
                }
            }
            (Some("response_item"), Some("message")) if role == Some("user") => {
                if let Some(p) = payload::<CodexContent>(line) {
                    prompts[2].push((at, p.content));
                }
            }
            (Some("compacted"), _) => compactions[0] += 1,
            (Some("event_msg"), Some("context_compacted")) => compactions[1] += 1,
            _ => {}
        }
    })?;

    scan.compactions = compactions[0].max(compactions[1]);
    for kind in prompts {
        for (at, texts) in kind {
            scan.prompt(at, &texts);
        }
        if !scan.prompts.is_empty() {
            break;
        }
    }
    Ok(scan)
}

// ---------------------------------------------------------------------------------------------
// Antigravity
// ---------------------------------------------------------------------------------------------

/// `input_tokens` excludes `cache_read_tokens`.
#[derive(Deserialize)]
struct AntigravityLine {
    r#type: Option<String>,
    created_at: Option<String>,
    model: Option<String>,
    input_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    output_tokens: Option<u64>,
    #[serde(default)]
    content: Texts,
}

fn scan_antigravity(file: &SessionFile, stop: &AtomicBool) -> io::Result<Scan> {
    let mut scan = Scan::default();
    let mut model = None;
    let mut is_first = true;
    for_each_line(&file.path, stop, |line| {
        let Ok(rec) = serde_json::from_slice::<AntigravityLine>(line) else {
            return;
        };
        let at = scan.seen(rec.created_at.as_deref());
        // A conversation opened by a message from another conversation is a subagent.
        if std::mem::take(&mut is_first)
            && rec.r#type.as_deref() == Some("SYSTEM_MESSAGE")
            && let Some(task) = rec.content.0.iter().find_map(|t| antigravity_task(t))
        {
            scan.is_subagent = true;
            scan.first_prompt = Some(task);
        }
        match rec.r#type.as_deref() {
            Some("USER_INPUT") => scan.prompt(at, &rec.content),
            // A checkpoint summarises the conversation with a model call of its own, but does
            // not name the model.
            Some(kind @ ("PLANNER_RESPONSE" | "CHECKPOINT")) => {
                if kind == "CHECKPOINT" {
                    scan.compactions += 1;
                }
                if rec.model.is_some() {
                    model = rec.model;
                }
                let tokens = TokenTotals {
                    input: rec.input_tokens.unwrap_or(0),
                    cache_read: rec.cache_read_tokens.unwrap_or(0),
                    cache_write: 0,
                    output: rec.output_tokens.unwrap_or(0),
                };
                if tokens.total() > 0 {
                    scan.requests.push(Request {
                        at,
                        model: model.clone().unwrap_or_else(|| "gemini".to_string()),
                        tokens,
                        cache_write_1h: 0,
                        window: Some(tokens),
                    });
                }
            }
            _ => {}
        }
    })?;
    Ok(scan)
}

/// Task text of `[Message] timestamp=... sender=<conversation id> ... content=<task>`.
fn antigravity_task(text: &str) -> Option<String> {
    let (_, message) = text.split_once("[Message] ")?;
    let (header, task) = message.split_once("content=")?;
    header.contains("sender=").then_some(())?;
    let task = task.split("</SYSTEM_MESSAGE>").next().unwrap_or(task);
    Some(collapse(task, PROMPT_CHARS))
}

// ---------------------------------------------------------------------------------------------
// Everything else
// ---------------------------------------------------------------------------------------------

/// Derive a scan from the full parser; only for small files.
fn scan_fallback(file: &SessionFile) -> io::Result<Scan> {
    if file.size_bytes > FALLBACK_MAX_BYTES {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let session = parse_file(&file.path, InputFormat::Auto).map_err(io::Error::other)?;
    let mut scan = Scan {
        session_id: Some(session.id),
        title: Some(session.title),
        cwd: match file.source {
            SourceKind::OpenCode => opencode_directory(&file.path),
            _ => None,
        },
        context_limit: Some(session.context_limit as u64),
        ..Scan::default()
    };
    for turn in &session.turns {
        if let Some(at) = turn.timestamp {
            scan.started = Some(scan.started.map_or(at, |s| s.min(at)));
            scan.last_active = Some(scan.last_active.map_or(at, |l| l.max(at)));
        }
        if turn.compaction.is_some() {
            scan.compactions += 1;
        }
        let Some(u) = &turn.usage else {
            // Not every agent records usage, but an answer means that there was a request.
            let answered = turn.blocks.iter().any(|b| {
                b.turn_added == turn.index
                    && matches!(
                        b.category,
                        BlockCategory::Assistant
                            | BlockCategory::Thinking
                            | BlockCategory::ToolCall
                    )
            });
            if answered {
                scan.requests.push(Request {
                    at: turn.timestamp,
                    model: turn.model.clone().unwrap_or_else(|| session.model.clone()),
                    tokens: TokenTotals::default(),
                    cache_write_1h: 0,
                    window: None,
                });
            }
            continue;
        };
        let (read, write) = (u.cache_read_tokens as u64, u.cache_write_tokens as u64);
        let tokens = TokenTotals {
            input: (u.input_tokens as u64)
                .saturating_sub(read)
                .saturating_sub(write),
            cache_read: read,
            cache_write: write,
            output: u.output_tokens as u64,
        };
        scan.requests.push(Request {
            at: turn.timestamp,
            model: turn.model.clone().unwrap_or_else(|| session.model.clone()),
            tokens,
            cache_write_1h: 0,
            window: Some(tokens),
        });
    }
    // The last window holds the whole conversation unless it was compacted.
    let mut prompts = Vec::new();
    for block in session.turns.last().iter().flat_map(|t| &t.blocks) {
        if block.category == BlockCategory::User {
            let at = session
                .turns
                .get(block.turn_added.saturating_sub(1))
                .and_then(|t| t.timestamp);
            prompts.push((at, Texts(vec![block.content.to_string()])));
        }
    }
    for (at, texts) in prompts {
        scan.prompt(at, &texts);
    }
    Ok(scan)
}

fn opencode_directory(path: &Path) -> Option<PathBuf> {
    #[derive(Deserialize)]
    struct Info {
        directory: Option<PathBuf>,
    }
    let reader = BufReader::new(File::open(path).ok()?);
    serde_json::from_reader::<_, Info>(reader).ok()?.directory
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::project::FolderDirs;
    use crate::usage::roots::{SessionRoots, list_sessions};
    use chrono::TimeZone;
    use serde_json::{Value, json};
    use std::fs;

    /// Write `lines` at `rel` below a temp home and scan the resulting single session.
    fn scan_lines(rel: &str, lines: &[Value], tail: &str) -> SessionSummary {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        text.push_str(tail);
        fs::write(&path, text).unwrap();
        let files = list_sessions(
            &SessionRoots::from_home(tmp.path()),
            &mut FolderDirs::default(),
        );
        assert_eq!(files.len(), 1);
        scan_file(&files[0], &AtomicBool::new(false)).unwrap()
    }

    fn assistant(id: &str, ts: &str, model: &str, usage: [u64; 4]) -> Value {
        json!({"parentUuid": null, "type": "assistant", "timestamp": ts, "cwd": "/w/app",
        "gitBranch": "main", "sessionId": "sid",
        "message": {"id": id, "model": model, "role": "assistant",
            "content": [{"type": "text", "text": "hi"}],
            "usage": {"input_tokens": usage[0], "cache_read_input_tokens": usage[1],
                "cache_creation_input_tokens": usage[2], "output_tokens": usage[3]}}})
    }

    fn user(content: Value) -> Value {
        json!({"parentUuid": null, "type": "user", "timestamp": "2026-01-02T10:00:00Z",
            "cwd": "/w/app", "message": {"role": "user", "content": content}})
    }

    const CLAUDE: &str = ".claude/projects/-w-app/sid.jsonl";
    const T: &str = "2026-01-02T10:00:01Z";

    #[test]
    fn claude_counts_each_message_once_with_final_usage() {
        let s = scan_lines(
            CLAUDE,
            &[
                user(json!("Fix   the\nbug")),
                assistant("m1", T, "claude-opus-5", [10, 100, 20, 1]),
                assistant("m1", T, "claude-opus-5", [10, 100, 20, 7]),
                assistant("m2", T, "claude-opus-5", [5, 130, 0, 3]),
                assistant("m3", T, "<synthetic>", [9, 9, 9, 9]),
            ],
            // Truncated line, as left by a live writer.
            "{\"type\":\"assistant\",\"message\":{\"id\":\"m4\",\"usa",
        );
        assert_eq!(s.api_calls, 2);
        assert_eq!(
            s.tokens,
            TokenTotals {
                input: 15,
                cache_read: 230,
                cache_write: 20,
                output: 10
            }
        );
        assert_eq!((s.peak_context_tokens, s.last_context_tokens), (138, 138));
        assert_eq!(s.model.as_deref(), Some("claude-opus-5"));
        assert_eq!((s.session_id.as_str(), s.user_prompts), ("sid", 1));
        assert_eq!(s.title, "Fix the bug");
        assert_eq!(s.git_branch.as_deref(), Some("main"));
        assert_eq!(s.project_root, Some(PathBuf::from("/w/app")));
        assert_eq!(s.scan_state, ScanState::Full);
        // No lifetime split recorded: 5-minute cache writes.
        let expected = estimate_request_cost_usd("claude-opus-5", 265, 230, 20, 0, 10);
        assert!((s.cost_usd - expected).abs() < 1e-9);

        let mut line = assistant("m1", T, "claude-opus-5", [10, 100, 20, 1]);
        line["message"]["usage"]["cache_creation"] =
            json!({"ephemeral_5m_input_tokens": 5, "ephemeral_1h_input_tokens": 15});
        let s = scan_lines(CLAUDE, &[line], "");
        let expected = estimate_request_cost_usd("claude-opus-5", 130, 100, 20, 15, 1);
        assert!((s.cost_usd - expected).abs() < 1e-9);
    }

    #[test]
    fn claude_title_and_prompt_selection() {
        let mut meta = user(json!("injected"));
        meta["isMeta"] = json!(true);
        let mut lines = vec![
            meta,
            user(json!([{"type": "tool_result", "content": "output"}])),
            user(json!(
                "<command-message>x</command-message>\n<command-name>/x</command-name>"
            )),
            user(json!("<local-command-stdout>ok</local-command-stdout>")),
            user(json!("Caveat: the messages below")),
            user(json!([
                {"type": "text", "text": "<system-reminder>r</system-reminder>"},
                {"type": "text", "text": "<ide_opened_file>f</ide_opened_file>\nReal  question"},
            ])),
            user(json!("second")),
        ];
        let s = scan_lines(CLAUDE, &lines, "");
        assert_eq!(s.first_prompt.as_deref(), Some("Real question"));
        assert_eq!((s.title.as_str(), s.user_prompts), ("Real question", 2));

        lines.push(json!({"type": "ai-title", "aiTitle": "Old", "sessionId": "sid"}));
        lines.push(json!({"type": "ai-title", "aiTitle": "New", "sessionId": "sid"}));
        assert_eq!(scan_lines(CLAUDE, &lines, "").title, "New");
        lines.push(json!({"type": "custom-title", "customTitle": "Mine", "sessionId": "sid"}));
        assert_eq!(scan_lines(CLAUDE, &lines, "").title, "Mine");
    }

    #[test]
    fn command_only_session_is_named_after_the_command() {
        let s = scan_lines(
            CLAUDE,
            &[
                user(json!(
                    "<command-name>/model</command-name>\n<command-args></command-args>"
                )),
                user(json!(
                    "<command-name>/goal</command-name>\n<command-args>Ship  it</command-args>"
                )),
            ],
            "",
        );
        assert_eq!((s.title.as_str(), s.user_prompts), ("/goal Ship it", 0));
        assert_eq!(s.first_prompt, None);
    }

    #[test]
    fn prompt_cleaning() {
        let clean = |s: &str| clean_prompt(s);
        assert_eq!(
            clean("<USER_REQUEST>\ndo it\n</USER_REQUEST>\n<ADDITIONAL_METADATA>x"),
            Some("do it".into())
        );
        assert_eq!(clean("<div> is broken"), Some("<div> is broken".into()));
        assert_eq!(clean("<system-reminder>never closed"), None);
        assert_eq!(
            clean("# Context from my IDE setup:\n## My request for Codex:\ngo"),
            Some("go".into())
        );
        assert_eq!(clean(&"é ".repeat(5000)).unwrap().chars().count(), 400);
        assert_eq!(clean("  \n"), None);
    }

    #[test]
    fn claude_worktree_compaction_and_subagent() {
        let mut a = assistant("m1", T, "claude-sonnet-4-5", [1, 250_000, 0, 1]);
        a["cwd"] = json!("/w/app/.claude/worktrees/feat");
        let boundary = json!({"parentUuid": null, "type": "system",
            "subtype": "compact_boundary", "timestamp": T});
        let mut summary = user(json!("This session is being continued"));
        summary["isCompactSummary"] = json!(true);
        let s = scan_lines(
            ".claude/projects/-w-app/sid/subagents/agent-7.jsonl",
            &[user(json!("Task")), a, boundary, summary],
            "",
        );
        // The first cwd wins; it is the launch directory here.
        assert_eq!(s.cwd, Some(PathBuf::from("/w/app")));
        assert!(s.is_subagent);
        assert_eq!((s.session_id.as_str(), s.user_prompts), ("agent-7", 0));
        assert_eq!(s.first_prompt.as_deref(), Some("Task"));
        assert_eq!(s.compactions, 1);
        // Above the default 200k window, so this must be the 1M variant.
        assert_eq!(s.context_limit, 1_000_000);
    }

    #[test]
    fn midnight_splits_buckets_by_local_day() {
        let at = |h, m| {
            Local
                .with_ymd_and_hms(2026, 3, 4, h, m, 0)
                .unwrap()
                .with_timezone(&Utc)
        };
        let late = at(23, 59);
        let next = late + chrono::TimeDelta::minutes(2);
        let s = scan_lines(
            CLAUDE,
            &[
                assistant("a", &at(12, 0).to_rfc3339(), "claude-opus-5", [1, 0, 0, 1]),
                assistant("b", &late.to_rfc3339(), "claude-haiku-5", [2, 0, 0, 0]),
                assistant("c", &next.to_rfc3339(), "claude-opus-5", [4, 0, 0, 0]),
            ],
            "",
        );
        let got: Vec<_> = s
            .buckets
            .iter()
            .map(|b| (b.date.to_string(), b.model.as_str(), b.tokens.total()))
            .collect();
        assert_eq!(
            got,
            [
                ("2026-03-04".to_string(), "claude-haiku-5", 2),
                ("2026-03-04".to_string(), "claude-opus-5", 2),
                ("2026-03-05".to_string(), "claude-opus-5", 4),
            ]
        );
    }

    #[test]
    fn codex_total_matches_last_running_total() {
        let count = |total: [u64; 3], last: [u64; 3]| {
            let usage = |u: [u64; 3]| {
                json!({"input_tokens": u[0], "cached_input_tokens": u[1],
                    "output_tokens": u[2], "total_tokens": u[0] + u[2]})
            };
            json!({"timestamp": T, "type": "event_msg", "payload": {"type": "token_count",
                "info": {"total_token_usage": usage(total), "last_token_usage": usage(last),
                    "model_context_window": 258_400}}})
        };
        let s = scan_lines(
            ".codex/sessions/2026/01/02/rollout-x.jsonl",
            &[
                json!({"timestamp": T, "type": "session_meta", "payload": {"id": "c1",
                    "cwd": "/w/app", "git": {"branch": "dev"}, "source": {"any": "shape"}}}),
                json!({"timestamp": T, "type": "session_meta", "payload": {"id": "parent"}}),
                json!({"timestamp": T, "type": "turn_context", "payload": {"model": "gpt-9"}}),
                json!({"timestamp": T, "type": "response_item", "payload": {"type": "message",
                    "role": "user", "content": [{"type": "input_text", "text": "Hello"}]}}),
                json!({"timestamp": T, "type": "event_msg", "payload": {"type": "item_completed",
                    "item": {"type": "UserMessage",
                        "content": [{"type": "text", "text": "Hello"}]}}}),
                json!({"timestamp": T, "type": "event_msg",
                    "payload": {"type": "token_count", "info": null}}),
                count([100, 40, 5], [100, 40, 5]),
                count([100, 40, 5], [100, 40, 5]),
                count([300, 200, 15], [200, 160, 10]),
                json!({"timestamp": T, "type": "compacted", "payload": {"message": "s"}}),
            ],
            "",
        );
        assert_eq!(
            s.tokens,
            TokenTotals {
                input: 100,
                cache_read: 200,
                cache_write: 0,
                output: 15
            }
        );
        assert_eq!((s.api_calls, s.user_prompts, s.compactions), (2, 1, 1));
        assert_eq!((s.peak_context_tokens, s.context_limit), (210, 258_400));
        assert_eq!((s.session_id.as_str(), s.title.as_str()), ("c1", "Hello"));
        assert_eq!(s.model.as_deref(), Some("gpt-9"));
        assert_eq!(s.git_branch.as_deref(), Some("dev"));
    }

    /// Lists show the summary, an opened session the parsed turns.
    #[test]
    fn the_window_is_as_full_as_the_parser_says() {
        let codex_count = json!({"timestamp": T, "type": "event_msg", "payload": {
            "type": "token_count", "info": {
                "last_token_usage": {"input_tokens": 27_400, "output_tokens": 37},
                "model_context_window": 258_400}}});
        let item = |payload| json!({"timestamp": T, "type": "response_item", "payload": payload});
        let said = |role: &str, text: &str| {
            item(json!({"type": "message", "role": role,
                "content": [{"type": "input_text", "text": text}]}))
        };
        // The estimate of this text alone is above what the API reported.
        let long = "word ".repeat(28_500);
        let codex = [said("user", &long), said("assistant", "ok"), codex_count];
        let mut thinking = assistant("m1", T, "claude-opus-5", [10, 9_000, 20, 2_500]);
        thinking["message"]["content"] = json!([{"type": "thinking", "thinking": ""}]);
        let claude = [user(json!("Hello")), thinking];
        let antigravity = [
            json!({"type": "USER_INPUT", "created_at": T, "content": "Plan it"}),
            json!({"type": "PLANNER_RESPONSE", "created_at": T, "model": "gemini-9", "content":
                "Done", "input_tokens": 10, "cache_read_tokens": 9_000, "output_tokens": 400}),
        ];
        let brain = ".gemini/antigravity/brain/c/.system_generated/logs/transcript.jsonl";
        for (path, lines, full) in [
            (
                ".codex/sessions/2026/01/02/rollout-y.jsonl",
                &codex[..],
                27_437,
            ),
            (CLAUDE, &claude, 11_530),
            (brain, &antigravity, 9_410),
        ] {
            assert_eq!(
                scan_lines(path, lines, "").last_context_tokens,
                full,
                "{path}"
            );
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            let text: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
            fs::write(&file, text.join("\n")).unwrap();
            let session = parse_file(&file, InputFormat::Auto).unwrap();
            let turn = session.turns.last().unwrap();
            assert_eq!(turn.total_tokens as u64, full, "{path}");
            assert!(!turn.approximate);
        }
    }

    #[test]
    fn folders_are_known_with_either_separator() {
        let dir = tempfile::tempdir().unwrap();
        let name = r"\.gemini\antigravity/brain\c.jsonl";
        let file = PathBuf::from(format!("{}{name}", dir.path().display()));
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let line = json!({"type": "USER_INPUT", "created_at": T, "content": "Plan it"});
        fs::write(&file, line.to_string()).unwrap();
        let session = parse_file(&file, InputFormat::Auto).unwrap();
        assert_eq!(session.source, SourceKind::Antigravity);
    }

    #[test]
    fn antigravity() {
        let s = scan_lines(
            ".gemini/antigravity/brain/conv-id/.system_generated/logs/transcript.jsonl",
            &[
                json!({"type": "USER_INPUT", "created_at": T,
                    "content": "<USER_REQUEST>\nPlan it\n</USER_REQUEST>"}),
                json!({"type": "PLANNER_RESPONSE", "created_at": T, "model": "gemini-9",
                    "input_tokens": 10, "cache_read_tokens": 90, "output_tokens": 4}),
                json!({"type": "GENERIC", "created_at": "2026-01-02T11:00:00Z", "content": "x"}),
            ],
            "",
        );
        assert_eq!(
            (s.session_id.as_str(), s.title.as_str()),
            ("conv-id", "Plan it")
        );
        assert_eq!((s.tokens.total(), s.peak_context_tokens), (104, 104));
        assert_eq!((s.api_calls, s.user_prompts), (1, 1));
        assert_eq!(s.cwd, None);
        assert_eq!(s.last_active, parse_rfc3339("2026-01-02T11:00:00Z"));
        assert!(!s.is_subagent);

        let s = scan_lines(
            ".gemini/antigravity/brain/child/.system_generated/logs/transcript.jsonl",
            &[json!({"type": "SYSTEM_MESSAGE", "created_at": T, "content":
                "Not sent by the user. <SYSTEM_MESSAGE>\n[Message] timestamp=t sender=conv-id \
                     priority=HIGH content=Review it\n</SYSTEM_MESSAGE>"})],
            "",
        );
        assert!(s.is_subagent);
        assert_eq!(s.title, "Review it");
    }

    #[test]
    fn fallback_uses_full_parser_and_survives_garbage() {
        let gemini = json!({"sessionId": "g1", "messages": [
            {"type": "user", "content": "Hi there", "timestamp": T},
            {"type": "gemini", "content": "yo", "timestamp": T, "model": "gemini-2.5-pro",
                "tokens": {"input": 50, "cached": 20, "output": 5}}]});
        let s = scan_lines(".gemini/tmp/h/chats/s.json", &[gemini], "");
        assert_eq!(s.scan_state, ScanState::Full);
        assert_eq!(
            (s.api_calls, s.tokens.context(), s.tokens.cache_read),
            (1, 50, 20)
        );
        assert_eq!(s.first_prompt.as_deref(), Some("Hi there"));

        let bad = scan_lines(".gemini/tmp/h/chats/s.json", &[], "not json at all {");
        assert_eq!(bad.api_calls, 0);
    }
}
