//! Lightweight usage index over every local agent session.
//!
//! `parsers::parse_file` rebuilds whole context windows, which is far too heavy to run over
//! hundreds of transcripts. This module streams each file once, keeps only counters and
//! metadata ([`SessionSummary`]), caches the result on disk, and aggregates it for display.
//!
//! - [`roots`]: enumerate session files (stat only)
//! - [`scan`]: one file -> one [`SessionSummary`]
//! - [`index`]: disk cache, background indexer, synchronous build
//! - [`project`]: directory <-> session matching and path labels
//! - [`stats`]: pure aggregation for the Home page and `cviz usage`

pub mod index;
pub mod project;
pub mod roots;
pub mod scan;
pub mod stats;

use crate::model::SourceKind;
use chrono::{DateTime, NaiveDate, Utc};
use roots::SessionFile;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ops::AddAssign;
use std::path::PathBuf;

/// Token counters with disjoint components: `input` never includes cached tokens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenTotals {
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub output: u64,
}

impl TokenTotals {
    /// All tokens processed; the ranking metric.
    pub fn total(&self) -> u64 {
        self.context() + self.output
    }

    /// Prompt side only: the context window fill when applied to a single request.
    pub fn context(&self) -> u64 {
        self.input + self.cache_read + self.cache_write
    }

    /// Share of prompt tokens served from cache, 0-100.
    pub fn cache_hit_pct(&self) -> f64 {
        match self.context() {
            0 => 0.0,
            ctx => self.cache_read as f64 / ctx as f64 * 100.0,
        }
    }
}

impl AddAssign for TokenTotals {
    fn add_assign(&mut self, o: Self) {
        self.input += o.input;
        self.cache_read += o.cache_read;
        self.cache_write += o.cache_write;
        self.output += o.output;
    }
}

/// How much of a [`SessionSummary`] can be trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanState {
    /// Queued for scanning. Counters are zero, or from the previous scan if the file has grown.
    Pending,
    /// Cannot be scanned cheaply (unknown format or too large); only file metadata is known.
    MetadataOnly,
    /// Fully scanned.
    Full,
}

/// Usage of one model on one local calendar day within a session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageBucket {
    pub date: NaiveDate,
    pub model: String,
    pub tokens: TokenTotals,
    pub cost_usd: f64,
    pub api_calls: u64,
}

/// Everything the UI needs to list, search and aggregate one session file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub path: PathBuf,
    pub source: SourceKind,
    pub session_id: String,
    pub size_bytes: u64,
    pub modified: DateTime<Utc>,
    pub is_subagent: bool,
    pub scan_state: ScanState,

    pub title: String,
    pub first_prompt: Option<String>,
    /// Directory the agent started in.
    pub cwd: Option<PathBuf>,
    /// `cwd` rolled up to the main project (worktrees and launch directory resolved).
    pub project_root: Option<PathBuf>,
    /// See [`SessionFile::filed_as`]; found out on every start.
    #[serde(skip)]
    pub filed_as: Option<PathBuf>,
    /// Existing directory that the transcript's folder is named after. Looked up on every start,
    /// as directories come and go.
    #[serde(skip)]
    pub launch_dir: Option<PathBuf>,
    pub git_branch: Option<String>,
    /// Model with the most tokens in this session.
    pub model: Option<String>,
    pub started: Option<DateTime<Utc>>,
    pub last_active: Option<DateTime<Utc>>,

    pub api_calls: u64,
    /// Prompts typed by the user; always 0 for subagents.
    pub user_prompts: u64,
    pub tokens: TokenTotals,
    pub cost_usd: f64,
    /// Fullest the window was, and how full it is now: a request with its answer, which is also
    /// what a parsed turn adds up to.
    pub peak_context_tokens: u64,
    pub last_context_tokens: u64,
    pub context_limit: u64,
    pub compactions: u64,
    /// Sorted by (date, model).
    pub buckets: Vec<UsageBucket>,
    pub prompts_by_day: BTreeMap<NaiveDate, u64>,
}

impl SessionSummary {
    /// Metadata-only summary from a directory listing.
    pub fn stub(file: &SessionFile, scan_state: ScanState) -> Self {
        let session_id = file.session_id();
        Self {
            path: file.path.clone(),
            source: file.source,
            title: short_id(&session_id),
            session_id,
            size_bytes: file.size_bytes,
            modified: file.modified,
            is_subagent: file.is_subagent,
            scan_state,
            first_prompt: None,
            cwd: None,
            project_root: None,
            filed_as: Some(file.filed_as.clone()),
            launch_dir: None,
            git_branch: None,
            model: None,
            started: None,
            last_active: None,
            api_calls: 0,
            user_prompts: 0,
            tokens: TokenTotals::default(),
            cost_usd: 0.0,
            peak_context_tokens: 0,
            last_context_tokens: 0,
            context_limit: 0,
            compactions: 0,
            buckets: Vec::new(),
            prompts_by_day: BTreeMap::new(),
        }
    }

    /// Whether it is known that no model was ever asked anything: an agent that was started and
    /// quit, or a file without a conversation in it.
    pub fn is_empty(&self) -> bool {
        self.scan_state == ScanState::Full && self.api_calls == 0
    }

    /// Last record timestamp, or the file's mtime when unknown.
    pub fn last_seen(&self) -> DateTime<Utc> {
        self.last_active.unwrap_or(self.modified)
    }
}

fn short_id(id: &str) -> String {
    let id = id.strip_prefix("agent-").unwrap_or(id);
    id.chars().take(8).collect()
}
