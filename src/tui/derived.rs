//! Values derived from the session, each memoised under the inputs it depends on.
//!
//! Drawing and navigation read everything through [`Derived`], so a frame whose inputs did
//! not change recomputes nothing. Results are `Arc`s: cheap to hold while `App` is mutated.

use crate::analysis::{
    BudgetStats, FlatTreeRow, LintContext, LintReport, TimelineRow, TreeNode, TurnDiff,
    build_timeline,
};
use crate::history::History;
use crate::insights::SessionIssue;
use crate::model::{BlockCategory, ContextBlock, Session, Turn};
use crate::tui::app::InspectorFilter;
use crate::tui::text::{Query, WrapRow, fold, sanitize};
use std::cell::{Cell, RefCell};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

/// Single-entry cache: the value for the most recent key.
pub struct Memo<K, V> {
    slot: RefCell<Option<(K, Arc<V>)>>,
    misses: Cell<usize>,
}

impl<K, V> Default for Memo<K, V> {
    fn default() -> Self {
        Self {
            slot: RefCell::new(None),
            misses: Cell::new(0),
        }
    }
}

impl<K: PartialEq, V> Memo<K, V> {
    pub fn get(&self, key: K, compute: impl FnOnce() -> V) -> Arc<V> {
        if let Some((cached, value)) = &*self.slot.borrow()
            && *cached == key
        {
            return Arc::clone(value);
        }
        // Not borrowed while computing: `compute` may read other memos.
        let value = Arc::new(compute());
        self.misses.set(self.misses.get() + 1);
        *self.slot.borrow_mut() = Some((key, Arc::clone(&value)));
        value
    }

    fn put(&self, key: K, value: Arc<V>) {
        *self.slot.borrow_mut() = Some((key, value));
    }

    #[cfg(test)]
    pub fn misses(&self) -> usize {
        self.misses.get()
    }
}

/// Session revision: bumped on every load, live update and in-memory edit.
pub type Rev = u64;

#[derive(Default)]
pub struct Derived {
    pub timeline: Memo<Rev, Vec<TimelineRow>>,
    pub history: Memo<Rev, History>,
    pub session_issues: Memo<Rev, Vec<SessionIssue>>,
    pub tool_usage: Memo<Rev, Session>,
    pub lint_context: Memo<Rev, LintContext>,
    pub trajectory: Memo<(Rev, Option<usize>), Trajectory>,
    pub budget: Memo<(Rev, usize), BudgetStats>,
    pub lint: Memo<(Rev, usize), LintReport>,
    pub tree_root: Memo<(Rev, usize), TreeNode>,
    pub tree_rows: Memo<(Rev, usize, u64), Vec<FlatTreeRow>>,
    pub diff: Memo<(Rev, usize, usize), TurnDiff>,
    pub overview_order: Memo<(Rev, usize, bool), Vec<usize>>,
    pub filter_stats: Memo<(Rev, usize), Vec<FilterStat>>,
    pub haystacks: Memo<(Rev, usize), Vec<Haystack>>,
    pub inspector: Memo<(Rev, usize, InspectorFilter, String, bool, bool), InspectorView>,
    pub preview_text: Memo<(Rev, usize, usize), String>,
    pub preview_rows: Memo<(Rev, usize, usize, usize), Vec<WrapRow>>,
    pub preview_hits: Memo<(Rev, usize, usize, String), Vec<Range<usize>>>,
}

impl Derived {
    /// Adopt facts that a worker thread already computed for revision `rev`.
    pub fn seed(&self, rev: Rev, facts: SessionFacts) {
        self.timeline.put(rev, facts.timeline);
        self.history.put(rev, facts.history);
        self.tool_usage.put(rev, facts.tool_usage);
        self.lint_context.put(rev, facts.lint_context);
    }

    /// The facts about `session` at revision `rev`, to seed again later.
    pub fn facts(&self, rev: Rev, session: &Session) -> SessionFacts {
        SessionFacts {
            timeline: self.timeline.get(rev, || build_timeline(session)),
            history: self.history.get(rev, || History::of(session)),
            tool_usage: self.tool_usage.get(rev, || tool_usage(session)),
            lint_context: self.lint_context.get(rev, || LintContext::of(session)),
        }
    }
}

/// The derived values that need a walk over the whole session, however large.
pub struct SessionFacts {
    timeline: Arc<Vec<TimelineRow>>,
    history: Arc<History>,
    tool_usage: Arc<Session>,
    lint_context: Arc<LintContext>,
}

impl SessionFacts {
    pub fn compute(session: &Session) -> Self {
        Self {
            timeline: Arc::new(build_timeline(session)),
            history: Arc::new(History::of(session)),
            tool_usage: Arc::new(tool_usage(session)),
            lint_context: Arc::new(LintContext::of(session)),
        }
    }
}

/// A miniature session holding one block per distinct tool called anywhere in `session`.
///
/// `build_token_tree` only consults the session for that set of names, but walks every
/// block of every turn to collect it. Handing it this stand-in gives the same tree without
/// paying for the whole session on each turn change.
pub fn tool_usage(session: &Session) -> Session {
    let mut seen = HashSet::new();
    let mut turn = Turn::new(1);
    for b in session.turns.iter().flat_map(|t| &t.blocks) {
        if matches!(
            b.category,
            BlockCategory::ToolCall | BlockCategory::ToolResult
        ) && let Some(name) = b.tool_name.as_deref()
            && seen.insert(name)
        {
            let mut stub = ContextBlock::new(b.category, "", "", "", 0);
            stub.tool_name = Some(name.to_string());
            turn.blocks.push(stub);
        }
    }
    Session {
        id: session.id.clone(),
        title: session.title.clone(),
        source: session.source,
        source_path: None,
        model: session.model.clone(),
        context_limit: session.context_limit,
        turns: vec![turn],
    }
}

/// Series behind the braille graph, normalised to `0.0..=1.0`.
pub struct Trajectory {
    pub upper: Vec<f64>,
    pub lower: Vec<f64>,
    pub max_tokens: usize,
}

impl Trajectory {
    /// Usage and cache-hit share per turn.
    pub fn of_turns(timeline: &[TimelineRow], limit: usize) -> Self {
        let limit = limit.max(1) as f64;
        Self {
            upper: timeline
                .iter()
                .map(|r| (r.total_tokens as f64 / limit).clamp(0.0, 1.0))
                .collect(),
            lower: timeline
                .iter()
                .map(|r| (r.cache_hit_pct / 100.0).clamp(0.0, 1.0))
                .collect(),
            max_tokens: timeline.iter().map(|r| r.total_tokens).max().unwrap_or(0),
        }
    }

    /// Token profile and cache coverage per block, for single-turn snapshots.
    pub fn of_blocks(blocks: &[ContextBlock]) -> Self {
        let max_tokens = blocks.iter().map(|b| b.tokens).max().unwrap_or(0);
        Self {
            upper: blocks
                .iter()
                .map(|b| b.tokens as f64 / max_tokens.max(1) as f64)
                .collect(),
            lower: blocks
                .iter()
                .map(|b| if b.cached { 0.85 } else { 0.12 })
                .collect(),
            max_tokens,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FilterStat {
    pub blocks: usize,
    pub tokens: usize,
}

/// Blocks and tokens each entry of [`InspectorFilter::ALL`] would show.
pub fn filter_stats(turn: &Turn) -> Vec<FilterStat> {
    InspectorFilter::ALL
        .iter()
        .map(|f| {
            turn.blocks
                .iter()
                .filter(|b| f.matches(b))
                .fold(FilterStat::default(), |s, b| FilterStat {
                    blocks: s.blocks + 1,
                    tokens: s.tokens + b.tokens,
                })
        })
        .collect()
}

/// Folded text a query is matched against, one per block.
pub struct Haystack {
    label: String,
    tool: String,
    path: String,
    /// Same byte offsets as the sanitised preview text.
    pub content: String,
}

pub fn haystacks(turn: &Turn) -> Vec<Haystack> {
    turn.blocks
        .iter()
        .map(|b| Haystack {
            label: fold(&b.label),
            tool: fold(b.tool_name.as_deref().unwrap_or("")),
            path: fold(b.file_path.as_deref().unwrap_or("")),
            content: fold(&sanitize(&b.content)),
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InspectorRow {
    /// Index into the turn's blocks.
    pub block: usize,
    /// Search matches inside the block's content.
    pub hits: usize,
}

/// The Inspector's block list after filter, search and sort.
#[derive(Debug, Default)]
pub struct InspectorView {
    pub rows: Vec<InspectorRow>,
    pub total_hits: usize,
    pub max_tokens: usize,
    /// Row index the cache-prefix divider is drawn above, in chronological order.
    pub boundary: Option<usize>,
}

impl InspectorView {
    /// Lines the list occupies, including the cache divider.
    pub fn visual_len(&self) -> usize {
        self.rows.len() + usize::from(self.boundary.is_some())
    }

    /// Line on which a row is drawn.
    pub fn visual_row(&self, row: usize) -> usize {
        row + usize::from(self.boundary.is_some_and(|b| row >= b))
    }

    /// Row drawn on a line; `None` for the divider.
    pub fn row_at(&self, visual: usize) -> Option<usize> {
        match self.boundary {
            Some(b) if visual == b => None,
            Some(b) if visual > b => Some(visual - 1),
            _ => Some(visual),
        }
    }

    pub fn build(
        turn: &Turn,
        filter: InspectorFilter,
        query: &Query,
        by_size: bool,
        grouped: bool,
        haystacks: impl FnOnce() -> Arc<Vec<Haystack>>,
    ) -> Self {
        let candidates = (0..turn.blocks.len()).filter(|&i| filter.matches(&turn.blocks[i]));
        let mut rows: Vec<InspectorRow> = if query.is_empty() {
            candidates
                .map(|block| InspectorRow { block, hits: 0 })
                .collect()
        } else {
            let hay = haystacks();
            candidates
                .filter(|&i| {
                    let h = &hay[i];
                    query.matches(&[&h.label, &h.tool, &h.path, &h.content])
                })
                .map(|block| InspectorRow {
                    block,
                    hits: query.find(&hay[block].content).len(),
                })
                .collect()
        };
        if by_size {
            rows.sort_by_key(|r| Reverse(turn.blocks[r.block].tokens));
        }
        if grouped {
            keep_groups_together(turn, &mut rows);
        }
        let boundary = turn
            .cache_boundary_block
            .filter(|_| !by_size && !grouped)
            .and_then(|b| rows.iter().position(|r| r.block > b));
        Self {
            total_hits: rows.iter().map(|r| r.hits).sum(),
            max_tokens: rows
                .iter()
                .map(|r| turn.blocks[r.block].tokens)
                .max()
                .unwrap_or(0),
            boundary,
            rows,
        }
    }
}

/// Second level of grouping: tool definitions by the server they come from.
pub fn sub_group(block: &ContextBlock) -> Option<&str> {
    (block.category == BlockCategory::ToolDefs)
        .then(|| block.source_group.as_deref().unwrap_or("tools"))
}

/// Sort by category, then by [`sub_group`], the largest ones first. Within a group the order
/// stays.
fn keep_groups_together(turn: &Turn, rows: &mut [InspectorRow]) {
    let mut sizes = HashMap::new();
    for row in rows.iter() {
        let b = &turn.blocks[row.block];
        *sizes.entry((b.category, None)).or_insert(0) += b.tokens;
        if let Some(group) = sub_group(b) {
            *sizes.entry((b.category, Some(group))).or_insert(0) += b.tokens;
        }
    }
    rows.sort_by_key(|row| {
        let b = &turn.blocks[row.block];
        let group = sub_group(b);
        let size = |group| Reverse(sizes[&(b.category, group)]);
        (size(None), b.category, size(group), group)
    });
}
