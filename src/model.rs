use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;

/// Origin format / agent source of a parsed context session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    ClaudeCode,
    Codex,
    GeminiCli,
    Antigravity,
    OpenCode,
    AnthropicApi,
    OpenAiApi,
    GeminiApi,
    ProxyCapture,
    GenericJson,
    Demo,
}

impl SourceKind {
    pub fn short_label(&self) -> &'static str {
        match self {
            Self::ClaudeCode => "CLAUDE",
            Self::Codex => "CODEX",
            Self::GeminiCli => "GEMINI-CLI",
            Self::Antigravity => "ANTIGRAVITY",
            Self::OpenCode => "OPENCODE",
            Self::AnthropicApi => "ANTHROPIC",
            Self::OpenAiApi => "OPENAI",
            Self::GeminiApi => "GEMINI-API",
            Self::ProxyCapture => "PROXY",
            Self::GenericJson => "JSON",
            Self::Demo => "DEMO",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex CLI",
            Self::GeminiCli => "Gemini CLI",
            Self::Antigravity => "Antigravity",
            Self::OpenCode => "OpenCode",
            Self::AnthropicApi => "Anthropic API",
            Self::OpenAiApi => "OpenAI API",
            Self::GeminiApi => "Gemini API",
            Self::ProxyCapture => "Proxy Capture",
            Self::GenericJson => "Generic JSON",
            Self::Demo => "Built-in Demo",
        }
    }
}

impl fmt::Display for SourceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.display_name())
    }
}

/// Logical category of a block inside the agent context window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockCategory {
    System,
    ToolDefs,
    User,
    Assistant,
    Thinking,
    ToolCall,
    ToolResult,
    Attachment,
    Other,
}

impl BlockCategory {
    pub const ALL: [BlockCategory; 9] = [
        BlockCategory::System,
        BlockCategory::ToolDefs,
        BlockCategory::User,
        BlockCategory::Assistant,
        BlockCategory::Thinking,
        BlockCategory::ToolCall,
        BlockCategory::ToolResult,
        BlockCategory::Attachment,
        BlockCategory::Other,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            Self::System => "System",
            Self::ToolDefs => "Tool Defs",
            Self::User => "User",
            Self::Assistant => "Assistant",
            Self::Thinking => "Thinking",
            Self::ToolCall => "Tool Calls",
            Self::ToolResult => "Tool Results",
            Self::Attachment => "Attachments",
            Self::Other => "Other",
        }
    }

    pub fn key(&self) -> &'static str {
        match self {
            Self::System => "system",
            Self::ToolDefs => "tool_defs",
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Thinking => "thinking",
            Self::ToolCall => "tool_calls",
            Self::ToolResult => "tool_results",
            Self::Attachment => "attachments",
            Self::Other => "other",
        }
    }

    /// Distinct ASCII/Unicode glyph for monochrome & compact bar visualization.
    pub fn glyph(&self) -> char {
        match self {
            Self::System => '▓',
            Self::ToolDefs => '▒',
            Self::User => '░',
            Self::Assistant => '▄',
            Self::Thinking => '=',
            Self::ToolCall => '+',
            Self::ToolResult => '█',
            Self::Attachment => '#',
            Self::Other => '~',
        }
    }

    /// RGB accent color used consistently across CLI ANSI and Ratatui TUI.
    pub fn rgb(&self) -> (u8, u8, u8) {
        match self {
            Self::System => (175, 135, 255),     // Violet
            Self::ToolDefs => (255, 175, 95),    // Amber
            Self::User => (95, 215, 135),        // Emerald
            Self::Assistant => (95, 175, 255),   // Sky Blue
            Self::Thinking => (255, 135, 215),   // Magenta
            Self::ToolCall => (95, 215, 215),    // Cyan
            Self::ToolResult => (255, 110, 110), // Coral / Red
            Self::Attachment => (230, 215, 95),  // Gold
            Self::Other => (160, 165, 175),      // Slate
        }
    }
}

impl fmt::Display for BlockCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.label())
    }
}

/// API-reported token accounting for a single turn (when available).
/// Parsers normalize `input_tokens` to represent total input tokens (including cached reads/writes).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input_tokens: usize,
    pub output_tokens: usize,
    pub cache_read_tokens: usize,
    pub cache_write_tokens: usize,
    pub reasoning_tokens: usize,
}

/// Detected or explicit context compaction / truncation event between turns.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactionEvent {
    pub tokens_before: usize,
    pub tokens_after: usize,
    pub tokens_freed: usize,
    pub reason: String,
}

/// One ordered block inside a turn's context window.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextBlock {
    #[serde(skip)]
    pub live_target: Option<crate::proxy_edits::ToolTarget>,
    pub id: String,
    pub index: usize,
    pub category: BlockCategory,
    pub role: String,
    pub label: String,
    pub source_group: Option<String>,
    pub tool_name: Option<String>,
    pub tool_call_id: Option<String>,
    pub file_path: Option<String>,
    pub content: String,
    pub content_hash: u64,
    pub tokens: usize,
    pub chars: usize,
    pub cached: bool,
    pub cache_breakpoint: bool,
    pub turn_added: usize,
    pub is_error: bool,
}

impl ContextBlock {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        category: BlockCategory,
        role: impl Into<String>,
        label: impl Into<String>,
        content: impl Into<String>,
        tokens: usize,
    ) -> Self {
        let content_str = content.into();
        let chars = content_str.chars().count();
        let content_hash = hash_str(&content_str);
        let role_str = role.into();
        let label_str = label.into();
        Self {
            live_target: None,
            id: format!("{:016x}", content_hash),
            index: 0,
            category,
            role: role_str,
            label: label_str,
            source_group: None,
            tool_name: None,
            tool_call_id: None,
            file_path: None,
            content: content_str,
            content_hash,
            tokens,
            chars,
            cached: false,
            cache_breakpoint: false,
            turn_added: 1,
            is_error: false,
        }
    }

    pub fn chars_per_token(&self) -> f64 {
        if self.tokens == 0 {
            0.0
        } else {
            self.chars as f64 / self.tokens as f64
        }
    }
}

/// Snapshot of the full agent context window at a specific model turn.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Turn {
    pub index: usize,
    pub timestamp: Option<DateTime<Utc>>,
    pub model: Option<String>,
    pub blocks: Vec<ContextBlock>,
    pub usage: Option<TokenUsage>,
    pub total_tokens: usize,
    pub cache_prefix_tokens: usize,
    pub cache_boundary_block: Option<usize>,
    pub delta_tokens: isize,
    pub compaction: Option<CompactionEvent>,
    pub raw_request_bytes: Option<usize>,
}

impl Turn {
    pub fn new(index: usize) -> Self {
        Self {
            index,
            timestamp: None,
            model: None,
            blocks: Vec::new(),
            usage: None,
            total_tokens: 0,
            cache_prefix_tokens: 0,
            cache_boundary_block: None,
            delta_tokens: 0,
            compaction: None,
            raw_request_bytes: None,
        }
    }

    pub fn cache_hit_ratio(&self) -> f64 {
        if self.total_tokens == 0 {
            0.0
        } else {
            (self.cache_prefix_tokens as f64 / self.total_tokens as f64).clamp(0.0, 1.0)
        }
    }
}

/// A full agent session containing 1..N chronological context snapshots.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub title: String,
    pub source: SourceKind,
    pub source_path: Option<PathBuf>,
    pub model: String,
    pub context_limit: usize,
    pub turns: Vec<Turn>,
}

impl Session {
    pub fn latest_turn(&self) -> Option<&Turn> {
        self.turns.last()
    }

    pub fn turn(&self, one_based_index: usize) -> Option<&Turn> {
        if one_based_index == 0 {
            return None;
        }
        self.turns.get(one_based_index - 1)
    }

    pub fn turn_count(&self) -> usize {
        self.turns.len()
    }
}

/// Record format written by `cviz proxy` to JSONL capture files.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyCaptureRecord {
    pub record_type: String,
    pub turn_index: usize,
    pub timestamp: DateTime<Utc>,
    pub provider: String,
    pub path: String,
    pub status: u16,
    pub request: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<TokenUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_preview: Option<String>,
}

/// Metadata for a locally discovered agent session on disk.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredSession {
    pub source: SourceKind,
    pub path: PathBuf,
    pub title: String,
    pub modified: Option<DateTime<Utc>>,
    pub size_bytes: u64,
}

/// Deterministic fast hash for block content matching & caching.
pub fn hash_str(s: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    s.hash(&mut hasher);
    hasher.finish()
}

/// Format token counts compactly (e.g. `142.4k`, `1.2M`, `840`).
pub fn format_tokens(n: usize) -> String {
    if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    } else if n >= 10_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else if n >= 1_000 {
        format!("{:.2}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

/// Format signed token deltas (e.g. `+58.2k`, `-94.0k`, `0`).
pub fn format_delta(d: isize) -> String {
    if d > 0 {
        format!("+{}", format_tokens(d as usize))
    } else if d < 0 {
        format!("-{}", format_tokens(d.unsigned_abs()))
    } else {
        "0".to_string()
    }
}

/// Format byte sizes cleanly.
pub fn format_bytes(b: u64) -> String {
    if b >= 1_048_576 {
        format!("{:.1} MB", b as f64 / 1_048_576.0)
    } else if b >= 1_024 {
        format!("{:.1} KB", b as f64 / 1_024.0)
    } else {
        format!("{b} B")
    }
}

/// Truncate text safely on UTF-8 char boundaries with an ellipsis.
pub fn truncate_str(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let single_line = s.replace(['\r', '\n', '\t'], " ");
    let count = single_line.chars().count();
    if count <= max_chars {
        single_line
    } else if max_chars == 1 {
        "…".to_string()
    } else {
        let prefix: String = single_line.chars().take(max_chars - 1).collect();
        format!("{prefix}…")
    }
}
