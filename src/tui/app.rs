use crate::analysis::{
    BudgetStats, LintContext, LintReport, TimelineRow, TreeNode, TurnDiff, build_timeline,
    build_token_tree, compute_budget, diff_turns, lint_turn,
};
use crate::history::History;
use crate::model::{BlockCategory, ContextBlock, Session, SourceKind, Turn};
use crate::tui::background::{LiveFeed, LoadJob, LoadedSession, SPINNER_TICK, Waker};
use crate::tui::derived::{
    Derived, FilterStat, Haystack, InspectorView, Rev, filter_stats, haystacks, tool_usage,
};
use crate::tui::home::Home;
use crate::tui::input::LineInput;
use crate::tui::library::Library;
use crate::tui::loading::{LoadOptions, ParkedLive, SourceFile};
use crate::tui::next::{self, Next};
use crate::tui::text::{Query, WrapRow, sanitize, wrap};
use ratatui::layout::Rect;
use ratatui::widgets::ListState;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Outside of the open session, or in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Home,
    Session,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InspectorFilter {
    All,
    ToolResults,
    ToolDefs,
    ToolCalls,
    System,
    Messages,
    Thinking,
    Attachments,
    Cached,
    Uncached,
    Errors,
}

impl InspectorFilter {
    pub const ALL: [InspectorFilter; 11] = [
        Self::All,
        Self::ToolResults,
        Self::ToolDefs,
        Self::ToolCalls,
        Self::System,
        Self::Messages,
        Self::Thinking,
        Self::Attachments,
        Self::Cached,
        Self::Uncached,
        Self::Errors,
    ];

    /// Shortcut inside the filter picker. `j`, `k`, `f` and `q` are taken by the popup.
    pub fn key(self) -> char {
        match self {
            Self::All => 'a',
            Self::ToolResults => 'r',
            Self::ToolDefs => 'd',
            Self::ToolCalls => 'c',
            Self::System => 's',
            Self::Messages => 'm',
            Self::Thinking => 't',
            Self::Attachments => 'i',
            Self::Cached => 'p',
            Self::Uncached => 'u',
            Self::Errors => 'e',
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::ToolResults => "Tool results",
            Self::ToolDefs => "Tool defs",
            Self::ToolCalls => "Tool calls",
            Self::System => "System",
            Self::Messages => "Chat",
            Self::Thinking => "Thinking",
            Self::Attachments => "Attachments",
            Self::Cached => "Cached",
            Self::Uncached => "Uncached",
            Self::Errors => "Errors",
        }
    }

    pub fn matches(self, b: &ContextBlock) -> bool {
        match self {
            Self::All => true,
            Self::ToolResults => b.category == BlockCategory::ToolResult,
            Self::ToolDefs => b.category == BlockCategory::ToolDefs,
            Self::ToolCalls => b.category == BlockCategory::ToolCall,
            Self::System => b.category == BlockCategory::System,
            Self::Messages => matches!(b.category, BlockCategory::User | BlockCategory::Assistant),
            Self::Thinking => b.category == BlockCategory::Thinking,
            Self::Attachments => b.category == BlockCategory::Attachment,
            Self::Cached => b.cached,
            Self::Uncached => !b.cached,
            Self::Errors => b.is_error,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickAction {
    PrevTurn,
    NextTurn,
    ToggleFollow,
    Reload,
    ToggleHelp,
    Quit,

    InspectorEdit,
    InspectorRemove,
    InspectorOpenFilter,
    InspectorToggleSearch,
    InspectorClearSearch,

    DiffFromPrev,
    DiffFromNext,

    UsageHere(bool),
    UsageRange(usize),
    UsageMetric,

    CloseModal,

    /// Something of the layout itself.
    Next(next::Click),
}

/// The usage chart as drawn: equally wide columns, oldest first.
#[derive(Debug, Clone, Copy)]
pub struct ChartHit {
    pub area: Rect,
    pub column_width: u16,
    pub columns: usize,
}

#[derive(Debug, Clone, Default)]
pub struct HitMap {
    pub buttons: Vec<(Rect, ClickAction)>,
    pub modal_bounds: Option<Rect>,

    pub inspector_preview: Option<Rect>,
    pub filter_list: Option<Rect>,

    pub usage_chart: Option<ChartHit>,
    pub next: next::Areas,
}

impl HitMap {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn push_button(&mut self, rect: Rect, action: ClickAction) {
        if rect.width > 0 && rect.height > 0 {
            self.buttons.push((rect, action));
        }
    }
}

/// A cursor movement, applied to whichever list or text pane should receive it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    By(isize),
    /// Whole pages, keeping one row of overlap.
    Page(isize),
    HalfPage(isize),
    Top,
    Bottom,
}

impl Motion {
    /// New position after moving from `pos` within `0..=max`, with `page` rows visible.
    pub fn apply(self, pos: usize, page: usize, max: usize) -> usize {
        let by = |delta: isize| pos.min(max).saturating_add_signed(delta).min(max);
        match self {
            Self::By(n) => by(n),
            Self::Page(n) => by(n * page.saturating_sub(1).max(1) as isize),
            Self::HalfPage(n) => by(n * (page / 2).max(1) as isize),
            Self::Top => 0,
            Self::Bottom => max,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Info,
    Error,
}

/// A message shown in the footer until `until`.
#[derive(Debug, Clone)]
pub struct Status {
    pub kind: StatusKind,
    pub text: String,
    pub(super) until: Instant,
}

pub fn rect_contains(r: Rect, col: u16, row: u16) -> bool {
    col >= r.x
        && col < r.x.saturating_add(r.width)
        && row >= r.y
        && row < r.y.saturating_add(r.height)
}

pub struct App {
    pub(super) next: Next,
    pub editor: Option<super::edit::BlockEditor>,
    pub proxy_edits: Option<crate::proxy_edits::ProxyEdits>,
    pub edited_turns: HashSet<usize>,
    /// The session in memory; an empty stand-in until `session_open`.
    pub session: Arc<Session>,
    pub(super) session_open: bool,
    rev: Rev,
    pub(super) derived: Derived,
    pub active_turn_idx: usize, // 0-based index into session.turns
    pub place: Place,
    pub live_label: Option<String>,
    pub live_feed: Option<LiveFeed>,
    pub parked_live: Option<ParkedLive>,
    pub(super) source_file: Option<SourceFile>,
    pub(super) load_options: LoadOptions,
    pub(super) waker: Waker,
    pub auto_follow: bool,
    pub status: Option<Status>,
    dirty: bool,

    pub library: Library,
    pub home: Home,

    // Timeline tab state
    pub timeline_selected: usize,
    pub timeline_state: ListState,

    // Block list and content
    pub inspector_selected: usize,
    pub inspector_scroll: usize, // first visible wrapped row of the preview
    pub inspector_filter: InspectorFilter,
    pub inspector_sort_by_size: bool,
    /// Blocks of a category stay together.
    pub(super) inspector_grouped: bool,
    pub inspector_search: LineInput,
    pub search_input_active: bool,
    /// Match the preview is on, as an index into the selected block's hits.
    pub preview_match: usize,
    reveal_match: bool, // scroll to `preview_match` once the preview layout is known
    /// Highlighted entry of the filter popup while it is open.
    pub filter_picker: Option<usize>,

    // Lint & Diff tab state
    pub lint_selected: usize,
    pub diff_selected: usize,
    pub diff_from_turn_idx: usize, // 0-based
    pub lint_state: ListState,

    // Modals / Popups
    /// Load behind the overlay.
    pub loading: Option<LoadJob>,
    /// Load that doesn't get in the way.
    pub(super) preload: Option<LoadJob>,
    /// Whether to open this directory's newest session as soon as it is known.
    pub(super) auto_open: bool,
    /// Large session that opens if the user asks for it once more.
    pub warned_about: Option<std::path::PathBuf>,
    pub(super) preload_error: Option<String>,
    loading_frame: u128,
    pub show_help: bool,
    pub help_scroll: usize,
    pub should_quit: bool,
    /// Text for the terminal's clipboard, sent with the next frame.
    pub(super) clipboard: Option<String>,

    // Mouse interaction & layout hitboxes (populated during draw)
    pub hit_map: HitMap,
    pub mouse_pos: Option<(u16, u16)>,
    pub last_click: Option<(Instant, u16, u16)>,
}

impl App {
    /// Start on Home with no session open.
    pub fn without_session() -> Self {
        let nothing = Session {
            id: String::new(),
            title: String::new(),
            source: SourceKind::GenericJson,
            source_path: None,
            model: String::new(),
            context_limit: 0,
            turns: Vec::new(),
        };
        Self {
            place: Place::Home,
            session_open: false,
            ..Self::new(nothing, None, None)
        }
    }

    /// Start in `session`.
    pub fn new(session: Session, live_label: Option<String>, initial_turn: Option<usize>) -> Self {
        let turn_count = session.turns.len();
        let active_turn_idx = initial_turn
            .and_then(|t| t.checked_sub(1))
            .unwrap_or(usize::MAX)
            .min(turn_count.saturating_sub(1));

        Self {
            next: Next::default(),
            editor: None,
            proxy_edits: None,
            edited_turns: HashSet::new(),
            session: Arc::new(session),
            session_open: true,
            rev: 0,
            derived: Derived::default(),
            active_turn_idx,
            place: Place::Session,
            live_label,
            live_feed: None,
            parked_live: None,
            source_file: None,
            load_options: LoadOptions::default(),
            waker: Waker::default(),
            auto_follow: true,
            status: None,
            dirty: true,
            library: Library::default(),
            home: Home::default(),
            timeline_selected: active_turn_idx,
            timeline_state: ListState::default(),
            inspector_selected: 0,
            inspector_scroll: 0,
            inspector_filter: InspectorFilter::All,
            inspector_sort_by_size: true,
            inspector_grouped: true,
            inspector_search: LineInput::default(),
            search_input_active: false,
            preview_match: 0,
            reveal_match: false,
            filter_picker: None,
            lint_selected: 0,
            diff_selected: 0,
            diff_from_turn_idx: active_turn_idx.saturating_sub(1),
            lint_state: ListState::default(),
            loading: None,
            preload: None,
            auto_open: false,
            warned_about: None,
            preload_error: None,
            loading_frame: 0,
            show_help: false,
            help_scroll: 0,
            should_quit: false,
            clipboard: None,
            hit_map: HitMap::default(),
            mouse_pos: None,
            last_click: None,
        }
    }

    // ── Redraw scheduling ────────────────────────────────────────────────────

    /// Request a repaint. Anything that changes what is on screen must end up here.
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Whether a frame is due; resets the request.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// Let time pass: expire the status message and step the loading animation.
    pub fn tick(&mut self, now: Instant) {
        if self.status.as_ref().is_some_and(|s| s.until <= now) {
            self.status = None;
            self.dirty = true;
        }
        if let Some(job) = &self.loading
            && job.frame() != self.loading_frame
        {
            self.loading_frame = job.frame();
            self.dirty = true;
        }
    }

    /// How long the event loop may sleep without missing a timed change.
    /// `None` means only input can change anything.
    pub fn next_wake(&self, now: Instant) -> Option<Duration> {
        let status = self
            .status
            .as_ref()
            .map(|s| s.until.saturating_duration_since(now));
        // Background work announces itself through `Waker`; only the spinner needs a timer.
        let animation = self.loading.is_some().then_some(SPINNER_TICK / 2);
        status.into_iter().chain(animation).min()
    }

    pub fn notify(&mut self, text: impl Into<String>) {
        self.set_status(StatusKind::Info, text.into(), Duration::from_secs(4));
    }

    pub fn notify_error(&mut self, text: impl Into<String>) {
        self.set_status(StatusKind::Error, text.into(), Duration::from_secs(8));
    }

    fn set_status(&mut self, kind: StatusKind, text: String, ttl: Duration) {
        self.status = Some(Status {
            kind,
            text,
            until: Instant::now() + ttl,
        });
        self.dirty = true;
    }

    // ── Replacing the session ────────────────────────────────────────────────

    /// Whether there is a session to look at, or a live source that will deliver one.
    pub fn has_session(&self) -> bool {
        self.session_open
    }

    /// Show a newer version of the open session without losing the user's place. Follow moves
    /// on to a new turn only from the previously newest one, like `tail -f`.
    pub fn apply_live_update(&mut self, update: impl Into<LoadedSession>) {
        let prev_len = self.session.turns.len();
        let at_newest = self.active_turn_idx + 1 >= prev_len;
        let selected = self.remember_selection();
        self.replace_session(update.into());
        let new_len = self.session.turns.len();
        if new_len == 0 {
            self.active_turn_idx = 0;
            return;
        }
        if (self.auto_follow && at_newest) || self.active_turn_idx >= new_len {
            self.active_turn_idx = new_len - 1;
            self.timeline_selected = self.active_turn_idx;
            self.diff_from_turn_idx = self.active_turn_idx.saturating_sub(1);
        }
        self.restore_selection(selected);
        if new_len > prev_len && self.place == Place::Session {
            self.notify(format!("Turn {new_len} arrived"));
        }
    }

    /// The open session together with its facts, to install it again later.
    pub(super) fn current_as_loaded(&self) -> LoadedSession {
        LoadedSession {
            session: Arc::clone(&self.session),
            facts: self.derived.facts(self.rev, &self.session),
            stamp: None,
        }
    }

    pub(super) fn replace_session(&mut self, loaded: LoadedSession) {
        let old = std::mem::replace(&mut self.session, loaded.session);
        // Freeing millions of strings can take seconds; don't make the UI wait for it.
        std::thread::spawn(move || drop(old));
        self.session_changed();
        self.derived.seed(self.rev, loaded.facts);
    }

    /// Invalidate everything derived from the session after changing it in place.
    pub(super) fn session_changed(&mut self) {
        self.rev += 1;
        self.dirty = true;
    }

    // ── Derived data (memoised; cheap to call from drawing code) ─────────────

    /// Changes whenever the session does.
    pub(super) fn session_rev(&self) -> Rev {
        self.rev
    }

    pub fn current_turn(&self) -> Option<&Turn> {
        self.session.turns.get(self.active_turn_idx)
    }

    fn turn_key(&self) -> (Rev, usize) {
        (self.rev, self.active_turn_idx)
    }

    pub fn budget(&self) -> Option<Arc<BudgetStats>> {
        let turn = self.current_turn()?;
        let compute = || compute_budget(&self.session, turn);
        Some(self.derived.budget.get(self.turn_key(), compute))
    }

    pub fn lint_context(&self) -> Arc<LintContext> {
        let compute = || LintContext::of(&self.session);
        self.derived.lint_context.get(self.rev, compute)
    }

    pub fn lint_report(&self) -> Option<Arc<LintReport>> {
        let turn = self.current_turn()?;
        let compute = || {
            let context = self.lint_context();
            lint_turn(&context, self.session.context_limit, turn)
        };
        Some(self.derived.lint.get(self.turn_key(), compute))
    }

    pub fn timeline(&self) -> Arc<Vec<TimelineRow>> {
        self.derived
            .timeline
            .get(self.rev, || build_timeline(&self.session))
    }

    /// Lives of all blocks, and what each turn cost.
    pub fn history(&self) -> Arc<History> {
        let compute = || History::of(&self.session);
        self.derived.history.get(self.rev, compute)
    }

    pub(super) fn tree_root(&self) -> Option<Arc<TreeNode>> {
        let turn = self.current_turn()?;
        Some(self.derived.tree_root.get(self.turn_key(), || {
            let tools = self
                .derived
                .tool_usage
                .get(self.rev, || tool_usage(&self.session));
            build_token_tree(&tools, turn)
        }))
    }

    pub fn diff(&self) -> Option<Arc<TurnDiff>> {
        let to = self.session.turns.get(self.active_turn_idx)?;
        let from = self.session.turns.get(self.diff_from_turn_idx)?;
        let key = (self.rev, self.diff_from_turn_idx, self.active_turn_idx);
        Some(self.derived.diff.get(key, || diff_turns(from, to)))
    }

    /// Block count and token total per entry of [`InspectorFilter::ALL`].
    pub fn filter_stats(&self) -> Arc<Vec<FilterStat>> {
        self.derived.filter_stats.get(self.turn_key(), || {
            self.current_turn().map(filter_stats).unwrap_or_default()
        })
    }

    fn haystacks(&self) -> Arc<Vec<Haystack>> {
        self.derived.haystacks.get(self.turn_key(), || {
            self.current_turn().map(haystacks).unwrap_or_default()
        })
    }

    pub fn search_query(&self) -> Query {
        Query::parse(self.inspector_search.text())
    }

    /// The turn's blocks after filter, search and sort.
    pub fn inspector_view(&self) -> Arc<InspectorView> {
        let key = (
            self.rev,
            self.active_turn_idx,
            self.inspector_filter,
            self.inspector_search.text().to_string(),
            self.inspector_sort_by_size,
            self.inspector_grouped,
        );
        self.derived.inspector.get(key, || {
            let Some(turn) = self.current_turn() else {
                return InspectorView::default();
            };
            InspectorView::build(
                turn,
                self.inspector_filter,
                &self.search_query(),
                self.inspector_sort_by_size,
                self.inspector_grouped,
                || self.haystacks(),
            )
        })
    }

    /// Index of the selected block within the current turn.
    pub fn selected_block(&self) -> Option<usize> {
        self.context_block()
    }

    /// Sanitised content of a block, as shown in the preview.
    pub fn preview_text(&self, block: usize) -> Arc<String> {
        let key = (self.rev, self.active_turn_idx, block);
        self.derived.preview_text.get(key, || {
            self.block(block)
                .map(|b| sanitize(&b.content).into_owned())
                .unwrap_or_default()
        })
    }

    pub fn preview_rows(&self, block: usize, width: usize) -> Arc<Vec<WrapRow>> {
        let key = (self.rev, self.active_turn_idx, block, width);
        self.derived
            .preview_rows
            .get(key, || wrap(&self.preview_text(block), width))
    }

    /// Search matches inside a block, as byte ranges of [`Self::preview_text`].
    pub fn preview_hits(&self, block: usize) -> Arc<Vec<Range<usize>>> {
        let query = self.inspector_search.text().to_string();
        let key = (self.rev, self.active_turn_idx, block, query);
        self.derived.preview_hits.get(key, || {
            let query = self.search_query();
            if query.is_empty() {
                return Vec::new();
            }
            self.haystacks()
                .get(block)
                .map(|h| query.find(&h.content))
                .unwrap_or_default()
        })
    }

    #[cfg(test)]
    pub fn select_first(&mut self, category: BlockCategory) {
        let turn = self.current_turn().unwrap();
        let block = turn.blocks.iter().position(|b| b.category == category);
        self.reveal_block(block.unwrap());
    }

    fn block(&self, index: usize) -> Option<&ContextBlock> {
        self.current_turn()?.blocks.get(index)
    }

    // ── Turns, tabs and jumps ────────────────────────────────────────────────

    pub fn set_turn(&mut self, idx: usize) {
        if self.session.turns.is_empty() {
            return;
        }
        let clamped = idx.min(self.session.turns.len() - 1);
        let selected = self.remember_selection();
        self.active_turn_idx = clamped;
        self.timeline_selected = clamped;
        self.diff_from_turn_idx = clamped.saturating_sub(1);
        self.lint_selected = 0;
        self.diff_selected = 0;
        self.select_inspector_row(0);
        self.restore_selection(selected);
    }

    pub fn prev_turn(&mut self) {
        if self.active_turn_idx > 0 {
            self.set_turn(self.active_turn_idx - 1);
        }
    }

    pub fn next_turn(&mut self) {
        if self.active_turn_idx + 1 < self.session.turns.len() {
            self.set_turn(self.active_turn_idx + 1);
        }
    }

    /// Leave the current place, and with it every text field.
    pub(super) fn enter_place(&mut self, place: Place) {
        self.place = place;
        self.search_input_active = false;
        self.next.leave_page();
        if place != Place::Session {
            self.library.refresh_if_stale(&self.waker);
        }
    }

    pub fn go_home(&mut self) {
        self.enter_place(Place::Home);
    }

    // ── Blocks: selection, search, filter, preview ────────────────────────

    /// Select a row of the block list and show its preview from the top, or from the first
    /// match while searching.
    pub(super) fn select_inspector_row(&mut self, row: usize) {
        self.inspector_selected = row;
        self.inspector_scroll = 0;
        self.preview_match = 0;
        self.reveal_match = !self.inspector_search.is_empty();
    }

    /// Select `block` if the current filter and search still show it, else the first row.
    pub(super) fn select_inspector_block(&mut self, block: Option<usize>) {
        let view = self.inspector_view();
        let row = view.rows.iter().position(|r| Some(r.block) == block);
        self.select_inspector_row(row.unwrap_or(0));
    }

    pub fn focus_search(&mut self) {
        self.search_input_active = true;
    }

    /// Call after editing `inspector_search`.
    pub fn search_changed(&mut self) {
        self.select_inspector_row(0);
    }

    /// Drop the query but stay on the block it led to.
    pub fn clear_search(&mut self) {
        let (block, scroll) = (self.selected_block(), self.inspector_scroll);
        self.inspector_search.clear();
        self.search_input_active = false;
        self.select_inspector_block(block);
        if self.selected_block() == block {
            self.inspector_scroll = scroll;
        }
    }

    /// Go to the next or previous match, rolling over into neighbouring matching blocks.
    pub fn step_match(&mut self, forward: bool) {
        if self.inspector_search.is_empty() {
            return;
        }
        let view = self.inspector_view();
        if view.total_hits == 0 {
            self.notify("No matches inside block content");
            return;
        }
        let count = view.rows.len();
        let here = self.inspector_selected.min(count - 1);
        self.reveal_match = true;
        if forward && self.preview_match + 1 < view.rows[here].hits {
            self.preview_match += 1;
            return;
        }
        if !forward && self.preview_match > 0 {
            self.preview_match -= 1;
            return;
        }
        let ahead = |k: usize| {
            if forward {
                (here + k) % count
            } else {
                (here + count - k) % count
            }
        };
        let Some(next) = (1..=count).map(ahead).find(|&i| view.rows[i].hits > 0) else {
            return;
        };
        self.select_inspector_row(next);
        if !forward {
            self.preview_match = view.rows[next].hits - 1;
        }
        if forward && next <= here {
            self.notify("Back at the first match");
        } else if !forward && next >= here {
            self.notify("Back at the last match");
        }
    }

    pub fn open_filter_picker(&mut self) {
        self.search_input_active = false;
        self.filter_picker = InspectorFilter::ALL
            .iter()
            .position(|f| *f == self.inspector_filter);
    }

    pub fn apply_filter(&mut self, filter: InspectorFilter) {
        let block = self.selected_block();
        self.inspector_filter = filter;
        self.filter_picker = None;
        self.select_inspector_block(block);
    }

    pub fn scroll_preview(&mut self, motion: Motion) {
        let Some(area) = self.hit_map.inspector_preview else {
            return;
        };
        let max = self.max_preview_scroll(area);
        self.inspector_scroll = motion.apply(self.inspector_scroll, area.height as usize, max);
        self.reveal_match = false;
    }

    fn max_preview_scroll(&self, area: Rect) -> usize {
        self.selected_block().map_or(0, |block| {
            self.preview_rows(block, area.width as usize)
                .len()
                .saturating_sub(area.height as usize)
        })
    }

    /// Fit the scroll position to the preview's size, following a pending match jump.
    /// Called while drawing, when that size is known.
    pub fn settle_preview(&mut self, area: Rect) {
        if std::mem::take(&mut self.reveal_match)
            && let Some(block) = self.selected_block()
            && let Some(hit) = self.preview_hits(block).get(self.preview_match)
        {
            let rows = self.preview_rows(block, area.width as usize);
            let row = rows
                .partition_point(|r| r.start <= hit.start)
                .saturating_sub(1);
            let height = area.height as usize;
            if !(self.inspector_scroll..self.inspector_scroll + height).contains(&row) {
                self.inspector_scroll = row.saturating_sub(height / 3);
            }
        }
        self.inspector_scroll = self.inspector_scroll.min(self.max_preview_scroll(area));
    }

    // ── Popups ──────────────────────────────────────────────────────

    /// Move the cursor of the filter popup.
    pub fn move_filter(&mut self, motion: Motion) {
        if let Some(at) = self.filter_picker {
            let page = self.hit_map.filter_list.map_or(1, |r| r.height as usize);
            self.filter_picker = Some(motion.apply(at, page, InspectorFilter::ALL.len() - 1));
        }
    }

    pub fn apply_picked_filter(&mut self) {
        if let Some(at) = self.filter_picker {
            self.apply_filter(InspectorFilter::ALL[at]);
        }
    }

    pub fn toggle_help(&mut self) {
        self.show_help = !self.show_help;
        self.help_scroll = 0;
    }

    /// Move the diff baseline by one turn.
    pub fn shift_diff_base(&mut self, forward: bool) {
        let last = self.session.turns.len().saturating_sub(1);
        let step = if forward { 1 } else { -1 };
        let base = Motion::By(step).apply(self.diff_from_turn_idx, 1, last);
        if base != self.diff_from_turn_idx {
            self.diff_from_turn_idx = base;
            self.diff_selected = 0;
        }
    }

    // ── Mouse ────────────────────────────────────────────────────────────────

    pub fn is_hovered(&self, rect: Rect) -> bool {
        self.mouse_pos
            .is_some_and(|(c, r)| rect_contains(rect, c, r))
    }

    /// Track the pointer, repainting only when it enters or leaves a button.
    pub fn handle_mouse_move(&mut self, col: u16, row: u16) {
        let before = self.hovered_button();
        self.mouse_pos = Some((col, row));
        if self.hovered_button() != before {
            self.dirty = true;
        }
    }

    fn hovered_button(&self) -> Option<Rect> {
        self.hit_map
            .buttons
            .iter()
            .rev()
            .map(|(r, _)| *r)
            .find(|r| self.is_hovered(*r))
    }

    pub(super) fn modal_open(&self) -> bool {
        self.loading.is_some() || self.show_help || self.filter_picker.is_some()
    }

    /// Close the topmost modal.
    pub fn close_modal(&mut self) {
        if self.loading.is_some() {
            self.cancel_loading();
        } else if self.show_help {
            self.show_help = false;
        } else {
            self.filter_picker = None;
        }
    }

    pub fn perform_click_action(&mut self, action: ClickAction) {
        match action {
            ClickAction::PrevTurn => self.prev_turn(),
            ClickAction::NextTurn => self.next_turn(),
            ClickAction::ToggleFollow => self.toggle_follow(),
            ClickAction::Reload => self.reload(),
            ClickAction::UsageHere(here) => self.set_usage_here(here),
            ClickAction::UsageRange(range) => self.set_usage_range(range),
            ClickAction::UsageMetric => self.toggle_usage_metric(),
            ClickAction::ToggleHelp => self.toggle_help(),
            ClickAction::Quit => self.should_quit = true,
            ClickAction::InspectorEdit => self.open_editor(false),
            ClickAction::InspectorRemove => self.open_editor(true),
            ClickAction::InspectorOpenFilter => self.open_filter_picker(),
            ClickAction::InspectorToggleSearch => {
                self.search_input_active = !self.search_input_active;
            }
            ClickAction::InspectorClearSearch => self.clear_search(),
            ClickAction::DiffFromPrev | ClickAction::DiffFromNext => {
                self.shift_diff_base(action == ClickAction::DiffFromNext);
            }
            ClickAction::CloseModal => self.close_modal(),
            ClickAction::Next(click) => self.next_click(click),
        }
    }

    /// Note a click, for the next one to know whether it makes a double click.
    pub(super) fn register_click(&mut self, col: u16, row: u16) -> bool {
        let now = Instant::now();
        let is_double_click = self.last_click.is_some_and(|(t, lc, lr)| {
            now.duration_since(t) <= Duration::from_millis(450)
                && lr == row
                && lc.abs_diff(col) <= 2
        });
        self.last_click = if is_double_click {
            None
        } else {
            Some((now, col, row))
        };
        is_double_click
    }

    pub(super) fn handle_modal_click(&mut self, col: u16, row: u16) {
        let modal_button = |a| matches!(a, ClickAction::CloseModal);
        if let Some(action) = self.button_at(col, row, modal_button) {
            self.perform_click_action(action);
            return;
        }
        if self.loading.is_some() {
            return;
        }
        if let Some(bounds) = self.hit_map.modal_bounds
            && !rect_contains(bounds, col, row)
        {
            self.close_modal();
            return;
        }
        if self.show_help {
            return;
        }
        // A filter is cheap to change again, so one click is enough.
        if let Some(list) = self.hit_map.filter_list
            && rect_contains(list, col, row)
            && let Some(&filter) = InspectorFilter::ALL.get((row - list.y) as usize)
        {
            self.apply_filter(filter);
        }
    }

    pub(super) fn button_at(
        &self,
        col: u16,
        row: u16,
        eligible: impl Fn(ClickAction) -> bool,
    ) -> Option<ClickAction> {
        self.hit_map
            .buttons
            .iter()
            .rev()
            .find(|(r, a)| eligible(*a) && rect_contains(*r, col, row))
            .map(|(_, a)| *a)
    }
}
