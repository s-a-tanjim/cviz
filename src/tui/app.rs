use crate::analysis::{
    BudgetStats, FlatTreeRow, LintContext, LintFinding, LintReport, TimelineRow, TreeNode,
    TurnDiff, all_expanded_ids, build_timeline, build_token_tree, compute_budget,
    default_expanded_ids, diff_turns, flatten_tree, lint_turn,
};
use crate::history::History;
use crate::model::{BlockCategory, ContextBlock, Session, SourceKind, Turn};
use crate::tui::Ui;
use crate::tui::background::{LiveFeed, LoadJob, LoadedSession, SPINNER_TICK, Waker};
use crate::tui::browser::{Browser, BrowserRow};
use crate::tui::derived::{
    Derived, FilterStat, Haystack, InspectorView, Rev, Trajectory, filter_stats, haystacks,
    tool_usage,
};
use crate::tui::home::{Home, HomeFocus};
use crate::tui::input::LineInput;
use crate::tui::library::Library;
use crate::tui::loading::{LoadOptions, ParkedLive, SourceFile};
use crate::tui::next::{self, Next};
use crate::tui::text::{Query, WrapRow, sanitize, wrap};
use crate::tui::theme::graph_col_to_turn_idx;
use ratatui::layout::Rect;
use ratatui::widgets::ListState;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The three places of the app. `Session` shows the open session through one of the views.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Home,
    Sessions,
    Session,
}

/// Views of the open session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    Overview,
    Tree,
    Timeline,
    Inspector,
    LintDiff,
}

impl ActiveTab {
    pub const ALL: [ActiveTab; 5] = [
        ActiveTab::Overview,
        ActiveTab::Tree,
        ActiveTab::Timeline,
        ActiveTab::Inspector,
        ActiveTab::LintDiff,
    ];

    pub fn index(self) -> usize {
        match self {
            Self::Overview => 0,
            Self::Tree => 1,
            Self::Timeline => 2,
            Self::Inspector => 3,
            Self::LintDiff => 4,
        }
    }

    pub fn key(self) -> &'static str {
        ["1", "2", "3", "4", "5"][self.index()]
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Tree => "tree",
            Self::Timeline => "timeline",
            Self::Inspector => "inspector",
            Self::LintDiff => "lint·diff",
        }
    }

    pub fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    pub fn prev(self) -> Self {
        Self::ALL[(self.index() + Self::ALL.len() - 1) % Self::ALL.len()]
    }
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

    pub fn from_category(cat: BlockCategory) -> Self {
        match cat {
            BlockCategory::System => Self::System,
            BlockCategory::ToolDefs => Self::ToolDefs,
            BlockCategory::User | BlockCategory::Assistant => Self::Messages,
            BlockCategory::Thinking => Self::Thinking,
            BlockCategory::ToolCall => Self::ToolCalls,
            BlockCategory::ToolResult => Self::ToolResults,
            BlockCategory::Attachment => Self::Attachments,
            BlockCategory::Unitemised | BlockCategory::Other => Self::All,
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
pub enum OverviewFocus {
    HeavyHitters,
    Categories,
    Health,
}

impl OverviewFocus {
    pub fn next(self) -> Self {
        match self {
            Self::HeavyHitters => Self::Categories,
            Self::Categories => Self::Health,
            Self::Health => Self::HeavyHitters,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LintDiffFocus {
    Lint,
    Diff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickAction {
    SwitchTab(ActiveTab),
    PrevTurn,
    NextTurn,
    ToggleFollow,
    GoHome,
    GoSessions,
    Reload,
    ToggleHelp,
    Quit,

    OverviewToggleWaffle,
    OverviewToggleSort,

    TreeExpandAll,
    TreeCollapseAll,

    TimelineOpenOverview,
    TimelineOpenDiff,

    InspectorEdit,
    InspectorRemove,
    InspectorOpenFilter,
    InspectorToggleSort,
    InspectorToggleSearch,
    InspectorClearSearch,
    InspectorScrollUp,
    InspectorScrollDown,

    DiffFromPrev,
    DiffFromNext,

    UsageHere(bool),
    UsageRange(usize),
    UsageMetric,
    HomeEmpty,

    BrowserScope,
    BrowserSort,
    BrowserGroup,
    BrowserOpenAgents,
    BrowserHidden,
    BrowserSearch,
    BrowserClearSearch,

    CloseModal,

    /// Something only the `next` layout has.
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
    pub graph_area: Option<Rect>,

    pub overview_cat_list: Option<Rect>,
    pub overview_heavy_list: Option<Rect>,
    pub overview_health_list: Option<Rect>,
    pub tree_list: Option<Rect>,
    pub timeline_list: Option<Rect>,
    pub inspector_list: Option<Rect>,
    pub inspector_preview: Option<Rect>,
    pub lint_list: Option<Rect>,
    pub diff_list: Option<Rect>,
    pub filter_list: Option<Rect>,

    pub home_sessions: Option<Rect>,
    pub home_projects: Option<Rect>,
    pub home_models: Option<Rect>,
    /// Too small for the usage panel and the lists of projects and models at once.
    pub home_cramped: bool,
    pub usage_chart: Option<ChartHit>,
    pub browser_list: Option<Rect>,
    pub agent_list: Option<Rect>,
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
enum ListId {
    OverviewBlocks,
    OverviewCategories,
    OverviewHealth,
    Tree,
    Timeline,
    Inspector,
    Lint,
    Diff,
    Filter,
    HomeSessions,
    HomeProjects,
    HomeModels,
    Browser,
    Agents,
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

/// Where a jump started, so it can be undone with the user's selection and filters intact.
struct ViewSnapshot {
    tab: ActiveTab,
    turn: usize,
    /// Whether that was the newest turn, which moves on while following.
    at_newest: bool,
    overview_focus: OverviewFocus,
    overview_heavy_selected: usize,
    overview_cat_selected: usize,
    overview_health_selected: usize,
    tree_expanded: Option<HashSet<String>>,
    tree_selected: usize,
    lint_diff_focus: LintDiffFocus,
    lint_selected: usize,
    diff_selected: usize,
    diff_from_turn_idx: usize,
    inspector_filter: InspectorFilter,
    inspector_sort_by_size: bool,
    inspector_search: LineInput,
    inspector_selected: usize,
    inspector_scroll: usize,
}

pub fn rect_contains(r: Rect, col: u16, row: u16) -> bool {
    col >= r.x
        && col < r.x.saturating_add(r.width)
        && row >= r.y
        && row < r.y.saturating_add(r.height)
}

pub struct App {
    pub ui: Ui,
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
    /// Where the open session was entered from, and Esc returns to.
    session_origin: Option<Place>,
    pub tab: ActiveTab,
    pub live_label: Option<String>,
    pub live_feed: Option<LiveFeed>,
    pub parked_live: Option<ParkedLive>,
    pub(super) source_file: Option<SourceFile>,
    pub(super) load_options: LoadOptions,
    pub(super) waker: Waker,
    pub auto_follow: bool,
    pub status: Option<Status>,
    dirty: bool,
    back_stack: Vec<ViewSnapshot>,

    pub library: Library,
    pub home: Home,
    pub browser: Browser,

    // Overview tab state
    pub overview_focus: OverviewFocus,
    pub overview_heavy_selected: usize,
    pub overview_heavy_sort_size: bool,
    pub overview_cat_selected: usize,
    pub overview_health_selected: usize,
    pub overview_show_waffle: bool,
    pub overview_heavy_state: ListState,
    pub overview_cat_state: ListState,
    pub overview_health_state: ListState,

    // Tree tab state
    tree_expanded: Option<HashSet<String>>, // None = the turn's default expansion
    tree_rev: u64,                          // bumped whenever `tree_expanded` changes
    pub tree_selected: usize,
    pub tree_state: ListState,

    // Timeline tab state
    pub timeline_selected: usize,
    pub timeline_state: ListState,

    // Inspector tab state
    pub inspector_selected: usize,
    pub inspector_scroll: usize, // first visible wrapped row of the preview
    pub inspector_filter: InspectorFilter,
    pub inspector_sort_by_size: bool,
    /// Blocks of a category stay together; only `next` does this.
    pub(super) inspector_grouped: bool,
    pub inspector_search: LineInput,
    pub search_input_active: bool,
    pub inspector_state: ListState,
    /// Match the preview is on, as an index into the selected block's hits.
    pub preview_match: usize,
    reveal_match: bool, // scroll to `preview_match` once the preview layout is known
    /// Highlighted entry of the filter popup while it is open.
    pub filter_picker: Option<usize>,

    // Lint & Diff tab state
    pub lint_diff_focus: LintDiffFocus,
    pub lint_selected: usize,
    pub diff_selected: usize,
    pub diff_from_turn_idx: usize, // 0-based
    pub lint_state: ListState,
    pub diff_state: ListState,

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

    /// Start in the Overview of `session`.
    pub fn new(session: Session, live_label: Option<String>, initial_turn: Option<usize>) -> Self {
        let turn_count = session.turns.len();
        let active_turn_idx = initial_turn
            .and_then(|t| t.checked_sub(1))
            .unwrap_or(usize::MAX)
            .min(turn_count.saturating_sub(1));

        Self {
            ui: Ui::Classic,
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
            session_origin: None,
            tab: ActiveTab::Overview,
            live_label,
            live_feed: None,
            parked_live: None,
            source_file: None,
            load_options: LoadOptions::default(),
            waker: Waker::default(),
            auto_follow: true,
            status: None,
            dirty: true,
            back_stack: Vec::new(),
            library: Library::default(),
            home: Home::default(),
            browser: Browser::default(),
            overview_focus: OverviewFocus::HeavyHitters,
            overview_heavy_selected: 0,
            overview_heavy_sort_size: true,
            overview_cat_selected: 0,
            overview_health_selected: 0,
            overview_show_waffle: true,
            overview_heavy_state: ListState::default(),
            overview_cat_state: ListState::default(),
            overview_health_state: ListState::default(),
            tree_expanded: None,
            tree_rev: 0,
            tree_selected: 0,
            tree_state: ListState::default(),
            timeline_selected: active_turn_idx,
            timeline_state: ListState::default(),
            inspector_selected: 0,
            inspector_scroll: 0,
            inspector_filter: InspectorFilter::All,
            inspector_sort_by_size: false,
            inspector_grouped: false,
            inspector_search: LineInput::default(),
            search_input_active: false,
            inspector_state: ListState::default(),
            preview_match: 0,
            reveal_match: false,
            filter_picker: None,
            lint_diff_focus: LintDiffFocus::Lint,
            lint_selected: 0,
            diff_selected: 0,
            diff_from_turn_idx: active_turn_idx.saturating_sub(1),
            lint_state: ListState::default(),
            diff_state: ListState::default(),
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
        let selected = (self.ui == Ui::Next).then(|| self.remember_selection());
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
        if let Some(selected) = selected {
            self.restore_selection(selected);
        }
        if new_len > prev_len {
            if self.active_turn_idx + 1 == new_len {
                self.reset_tree_expansion();
            }
            if self.place == Place::Session {
                self.notify(format!("Turn {new_len} arrived"));
            }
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

    /// Series for the trajectory graph: per turn, or per block for single-turn sessions.
    pub fn trajectory(&self) -> Arc<Trajectory> {
        let single = (self.session.turns.len() <= 1).then_some(self.active_turn_idx);
        self.derived
            .trajectory
            .get((self.rev, single), || match self.current_turn() {
                Some(turn) if single.is_some() => Trajectory::of_blocks(&turn.blocks),
                _ => Trajectory::of_turns(&self.timeline(), self.session.context_limit),
            })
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

    pub fn tree_rows(&self) -> Arc<Vec<FlatTreeRow>> {
        let key = (self.rev, self.active_turn_idx, self.tree_rev);
        self.derived.tree_rows.get(key, || {
            let Some(root) = self.tree_root() else {
                return Vec::new();
            };
            match &self.tree_expanded {
                Some(expanded) => flatten_tree(&root, expanded, 0, 4),
                None => flatten_tree(&root, &default_expanded_ids(&root), 0, 4),
            }
        })
    }

    pub fn diff(&self) -> Option<Arc<TurnDiff>> {
        let to = self.session.turns.get(self.active_turn_idx)?;
        let from = self.session.turns.get(self.diff_from_turn_idx)?;
        let key = (self.rev, self.diff_from_turn_idx, self.active_turn_idx);
        Some(self.derived.diff.get(key, || diff_turns(from, to)))
    }

    /// Block indices in the order the Overview lists them.
    pub fn overview_order(&self) -> Arc<Vec<usize>> {
        let by_size = self.overview_heavy_sort_size;
        let key = (self.rev, self.active_turn_idx, by_size);
        self.derived.overview_order.get(key, || {
            let blocks = self.current_turn().map_or(&[][..], |t| &t.blocks);
            let mut order: Vec<usize> = (0..blocks.len()).collect();
            if by_size {
                order.sort_by_key(|&i| std::cmp::Reverse(blocks[i].tokens));
            }
            order
        })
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

    /// The Inspector's block list after filter, search and sort.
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

    /// Index of the Inspector's selected block within the current turn.
    pub fn selected_block(&self) -> Option<usize> {
        if self.ui == Ui::Next {
            return self.context_block();
        }
        let view = self.inspector_view();
        let row = self.inspector_selected.min(view.rows.len().checked_sub(1)?);
        Some(view.rows[row].block)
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

    fn block(&self, index: usize) -> Option<&ContextBlock> {
        self.current_turn()?.blocks.get(index)
    }

    // ── Turns, tabs and jumps ────────────────────────────────────────────────

    pub fn set_turn(&mut self, idx: usize) {
        if self.session.turns.is_empty() {
            return;
        }
        let clamped = idx.min(self.session.turns.len() - 1);
        let selected = (self.ui == Ui::Next).then(|| self.remember_selection());
        self.active_turn_idx = clamped;
        self.timeline_selected = clamped;
        self.diff_from_turn_idx = clamped.saturating_sub(1);
        self.overview_heavy_selected = 0;
        self.overview_cat_selected = 0;
        self.overview_health_selected = 0;
        self.lint_selected = 0;
        self.diff_selected = 0;
        self.tree_selected = 0;
        self.select_inspector_row(0);
        self.reset_tree_expansion();
        if let Some(selected) = selected {
            self.restore_selection(selected);
        }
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

    /// Go to a view of the open session on the user's explicit request, which makes "back"
    /// from an earlier jump meaningless.
    pub fn switch_tab(&mut self, tab: ActiveTab) {
        if self.place != Place::Session {
            self.session_origin = Some(self.place);
            // Coming back from the session, the browser should lead on to Home.
            self.browser.origin = Place::Home;
        }
        self.enter_place(Place::Session);
        self.tab = tab;
        self.back_stack.clear();
    }

    /// Leave the current place, and with it every text field.
    pub(super) fn enter_place(&mut self, place: Place) {
        self.place = place;
        self.search_input_active = false;
        self.browser.typing = false;
        self.next.leave_page();
        if place != Place::Session {
            self.library.refresh_if_stale(&self.waker);
        }
    }

    pub fn go_home(&mut self) {
        self.enter_place(Place::Home);
    }

    /// Show the browser. From Home it starts with everything; from a session it is where it
    /// was left.
    pub fn go_sessions(&mut self) {
        match self.place {
            Place::Home => self.browse(None, ""),
            Place::Sessions => {}
            Place::Session => {
                self.enter_place(Place::Sessions);
                self.browser.origin = Place::Session;
            }
        }
    }

    pub(super) fn forget_jumps(&mut self) {
        self.back_stack.clear();
    }

    /// Name of what `go_back` would return to.
    pub fn back_target(&self) -> Option<&'static str> {
        let name = |place| match place {
            Place::Home => "home",
            Place::Sessions => "sessions",
            Place::Session => "session",
        };
        match self.place {
            Place::Home => None,
            Place::Sessions => Some(name(self.browser.origin)),
            Place::Session => match self.back_stack.last() {
                Some(view) => Some(view.tab.short_label()),
                None => self.session_origin.map(name),
            },
        }
    }

    /// Remember the current view so the jump about to happen can be undone.
    fn push_back(&mut self) {
        self.back_stack.push(ViewSnapshot {
            tab: self.tab,
            turn: self.active_turn_idx,
            at_newest: self.active_turn_idx + 1 >= self.session.turns.len(),
            overview_focus: self.overview_focus,
            overview_heavy_selected: self.overview_heavy_selected,
            overview_cat_selected: self.overview_cat_selected,
            overview_health_selected: self.overview_health_selected,
            tree_expanded: self.tree_expanded.clone(),
            tree_selected: self.tree_selected,
            lint_diff_focus: self.lint_diff_focus,
            lint_selected: self.lint_selected,
            diff_selected: self.diff_selected,
            diff_from_turn_idx: self.diff_from_turn_idx,
            inspector_filter: self.inspector_filter,
            inspector_sort_by_size: self.inspector_sort_by_size,
            inspector_search: self.inspector_search.clone(),
            inspector_selected: self.inspector_selected,
            inspector_scroll: self.inspector_scroll,
        });
    }

    /// Undo the latest jump, or else return to where this place was entered from. Returns
    /// whether there was anywhere to go.
    pub fn go_back(&mut self) -> bool {
        match self.place {
            Place::Home => return false,
            Place::Sessions => {
                let origin = self.browser.origin;
                self.enter_place(origin);
                return true;
            }
            Place::Session => {}
        }
        let Some(view) = self.back_stack.pop() else {
            let Some(origin) = self.session_origin else {
                return false;
            };
            self.enter_place(origin);
            return true;
        };
        let newest = self.session.turns.len().saturating_sub(1);
        // Someone who was following along expects the newest turn, not the one from back then.
        let turn = if view.at_newest && self.is_live() && self.auto_follow {
            newest
        } else {
            view.turn.min(newest)
        };
        if turn != self.active_turn_idx {
            self.set_turn(turn);
        }
        self.tab = view.tab;
        self.overview_focus = view.overview_focus;
        self.overview_heavy_selected = view.overview_heavy_selected;
        self.overview_cat_selected = view.overview_cat_selected;
        self.overview_health_selected = view.overview_health_selected;
        self.tree_expanded = view.tree_expanded;
        self.tree_rev += 1;
        self.tree_selected = view.tree_selected;
        self.lint_diff_focus = view.lint_diff_focus;
        self.lint_selected = view.lint_selected;
        self.diff_selected = view.diff_selected;
        if view.turn == self.active_turn_idx {
            self.diff_from_turn_idx = view.diff_from_turn_idx;
        }
        self.inspector_filter = view.inspector_filter;
        self.inspector_sort_by_size = view.inspector_sort_by_size;
        self.inspector_search = view.inspector_search;
        self.select_inspector_row(view.inspector_selected);
        self.inspector_scroll = view.inspector_scroll;
        self.reveal_match = false;
        true
    }

    pub fn jump_to_block_in_inspector(&mut self, block_index: usize) {
        self.jump_to_turn_block(self.active_turn_idx, block_index);
    }

    fn jump_to_turn_block(&mut self, turn_idx: usize, block_index: usize) {
        self.push_back();
        if turn_idx != self.active_turn_idx {
            self.set_turn(turn_idx);
        }
        self.tab = ActiveTab::Inspector;
        self.inspector_filter = InspectorFilter::All;
        self.inspector_search.clear();
        self.inspector_sort_by_size = false;
        self.select_inspector_block(Some(block_index));
    }

    /// Show the block a finding is about, which may be in an earlier turn.
    fn open_finding(&mut self, finding: &LintFinding) -> bool {
        let Some(block) = finding.block_index else {
            return false;
        };
        let turn_idx = (finding.block_turn).map_or(self.active_turn_idx, |t| t - 1);
        self.jump_to_turn_block(turn_idx, block);
        true
    }

    pub fn jump_to_category_in_inspector(&mut self, cat: BlockCategory) {
        self.push_back();
        self.tab = ActiveTab::Inspector;
        self.inspector_filter = InspectorFilter::from_category(cat);
        self.inspector_search.clear();
        self.inspector_sort_by_size = true;
        self.select_inspector_row(0);
    }

    // ── Token tree ───────────────────────────────────────────────────────────

    fn reset_tree_expansion(&mut self) {
        self.tree_expanded = None;
        self.tree_rev += 1;
    }

    fn edit_tree_expansion(&mut self, edit: impl FnOnce(&mut HashSet<String>)) {
        let Some(root) = self.tree_root() else {
            return;
        };
        let expanded = self
            .tree_expanded
            .get_or_insert_with(|| default_expanded_ids(&root));
        edit(expanded);
        self.tree_rev += 1;
    }

    pub fn tree_expand_all(&mut self) {
        if let Some(root) = self.tree_root() {
            self.edit_tree_expansion(|ids| *ids = all_expanded_ids(&root));
        }
    }

    pub fn tree_collapse_all(&mut self) {
        if let Some(root) = self.tree_root() {
            self.edit_tree_expansion(|ids| *ids = HashSet::from([root.id.clone()]));
            self.tree_selected = 0;
        }
    }

    pub fn tree_expand_current(&mut self) {
        self.set_current_node_expanded(|_| true);
    }

    pub fn tree_collapse_current(&mut self) {
        self.set_current_node_expanded(|_| false);
    }

    fn set_current_node_expanded(&mut self, wanted: impl FnOnce(bool) -> bool) {
        if self.tab != ActiveTab::Tree {
            return;
        }
        let rows = self.tree_rows();
        if let Some(row) = rows.get(self.tree_selected)
            && row.has_children
        {
            let expand = wanted(row.is_expanded);
            self.edit_tree_expansion(|ids| {
                if expand {
                    ids.insert(row.id.clone());
                } else {
                    ids.remove(&row.id);
                }
            });
        }
    }

    // ── Inspector: selection, search, filter, preview ────────────────────────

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

    pub fn toggle_inspector_sort(&mut self) {
        self.inspector_sort_by_size = !self.inspector_sort_by_size;
        self.select_inspector_row(0);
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

    // ── List navigation ──────────────────────────────────────────────────────

    fn active_list(&self) -> ListId {
        if self.filter_picker.is_some() {
            return ListId::Filter;
        }
        if self.browser.agent_picker.is_some() {
            return ListId::Agents;
        }
        match self.place {
            Place::Home => {
                return match self.home_focus() {
                    HomeFocus::Here | HomeFocus::Usage => ListId::HomeSessions,
                    HomeFocus::Projects => ListId::HomeProjects,
                    HomeFocus::Models => ListId::HomeModels,
                };
            }
            Place::Sessions => return ListId::Browser,
            Place::Session => {}
        }
        match self.tab {
            ActiveTab::Overview => match self.overview_focus {
                OverviewFocus::HeavyHitters => ListId::OverviewBlocks,
                OverviewFocus::Categories => ListId::OverviewCategories,
                OverviewFocus::Health => ListId::OverviewHealth,
            },
            ActiveTab::Tree => ListId::Tree,
            ActiveTab::Timeline => ListId::Timeline,
            ActiveTab::Inspector => ListId::Inspector,
            ActiveTab::LintDiff => match self.lint_diff_focus {
                LintDiffFocus::Lint => ListId::Lint,
                LintDiffFocus::Diff => ListId::Diff,
            },
        }
    }

    /// `(entries, selected entry, visible entries)` of a list.
    fn list_position(&self, list: ListId) -> (usize, usize, usize) {
        let findings = || self.lint_report().map_or(0, |r| r.findings.len());
        let (len, selected, area) = match list {
            ListId::OverviewBlocks => (
                self.current_turn().map_or(0, |t| t.blocks.len()),
                self.overview_heavy_selected,
                self.hit_map.overview_heavy_list,
            ),
            ListId::OverviewCategories => (
                self.budget().map_or(0, |b| b.categories.len()),
                self.overview_cat_selected,
                self.hit_map.overview_cat_list,
            ),
            ListId::OverviewHealth => (
                findings(),
                self.overview_health_selected,
                self.hit_map.overview_health_list,
            ),
            ListId::Tree => (
                self.tree_rows().len(),
                self.tree_selected,
                self.hit_map.tree_list,
            ),
            ListId::Timeline => (
                self.session.turns.len(),
                self.timeline_selected,
                self.hit_map.timeline_list,
            ),
            ListId::Inspector => (
                self.inspector_view().rows.len(),
                self.inspector_selected,
                self.hit_map.inspector_list,
            ),
            ListId::Lint => (findings(), self.lint_selected, self.hit_map.lint_list),
            ListId::Diff => (
                self.diff().map_or(0, |d| d.entries.len()),
                self.diff_selected,
                self.hit_map.diff_list,
            ),
            ListId::HomeSessions => (
                self.library.here().sessions.len(),
                self.home_selected_row(),
                self.hit_map.home_sessions,
            ),
            ListId::HomeProjects => (
                self.project_stats().projects.len(),
                self.home.project_selected,
                self.hit_map.home_projects,
            ),
            ListId::HomeModels => (
                self.usage_stats().models.len(),
                self.home.model_selected,
                self.hit_map.home_models,
            ),
            ListId::Browser => (
                self.browser_view().rows.len(),
                self.browser_selected(),
                self.hit_map.browser_list,
            ),
            ListId::Agents => (
                self.agent_choices().len(),
                self.browser.agent_picker.unwrap_or(0),
                self.hit_map.agent_list,
            ),
            ListId::Filter => (
                InspectorFilter::ALL.len(),
                self.filter_picker.unwrap_or(0),
                self.hit_map.filter_list,
            ),
        };
        let height = area.map_or(1, |r| r.height as usize);
        let row_height = if list == ListId::Lint { 2 } else { 1 };
        (len, selected, height / row_height)
    }

    fn select_in_list(&mut self, list: ListId, idx: usize) {
        match list {
            ListId::OverviewBlocks => self.overview_heavy_selected = idx,
            ListId::OverviewCategories => self.overview_cat_selected = idx,
            ListId::OverviewHealth => self.overview_health_selected = idx,
            ListId::Tree => self.tree_selected = idx,
            ListId::Timeline => self.set_turn(idx),
            ListId::Inspector => self.select_inspector_row(idx),
            ListId::Lint => self.lint_selected = idx,
            ListId::Diff => self.diff_selected = idx,
            ListId::HomeSessions => self.select_home_row(idx),
            ListId::HomeProjects => self.home.project_selected = idx,
            ListId::HomeModels => self.home.model_selected = idx,
            ListId::Browser => self.select_browser_row(idx),
            ListId::Agents => self.browser.agent_picker = Some(idx),
            ListId::Filter => self.filter_picker = Some(idx),
        }
    }

    /// Move the selection of the focused list.
    pub fn navigate(&mut self, motion: Motion) {
        if self.place == Place::Home && self.home_focus() == HomeFocus::Usage {
            return; // The chart moves sideways only.
        }
        let list = self.active_list();
        let (len, selected, page) = self.list_position(list);
        let Some(last) = len.checked_sub(1) else {
            return;
        };
        let next = motion.apply(selected, page, last);
        // Re-selecting the same row would needlessly reset the preview or turn state.
        if next != selected {
            self.select_in_list(list, next);
        }
    }

    pub fn activate_selected(&mut self) {
        if let Some(idx) = self.filter_picker {
            self.apply_filter(InspectorFilter::ALL[idx]);
            return;
        }
        if let Some(idx) = self.browser.agent_picker {
            self.apply_agent_choice(idx);
            return;
        }
        match self.place {
            Place::Home => return self.home_activate(),
            Place::Sessions => return self.browser_activate(),
            Place::Session => {}
        }
        match self.tab {
            ActiveTab::Overview => match self.overview_focus {
                OverviewFocus::HeavyHitters => {
                    if let Some(&block) = self.overview_order().get(self.overview_heavy_selected) {
                        self.jump_to_block_in_inspector(block);
                    }
                }
                OverviewFocus::Categories => {
                    if let Some(budget) = self.budget()
                        && let Some(stat) = budget.categories.get(self.overview_cat_selected)
                    {
                        self.jump_to_category_in_inspector(stat.category);
                    }
                }
                OverviewFocus::Health => {
                    if let Some(rep) = self.lint_report()
                        && let Some(f) = rep.findings.get(self.overview_health_selected)
                        && !self.open_finding(f)
                    {
                        self.push_back();
                        self.tab = ActiveTab::LintDiff;
                        self.lint_diff_focus = LintDiffFocus::Lint;
                        self.lint_selected = self.overview_health_selected;
                    }
                }
            },
            ActiveTab::Tree => {
                let rows = self.tree_rows();
                if let Some(row) = rows.get(self.tree_selected) {
                    if let Some(block) = row.block_index {
                        self.jump_to_block_in_inspector(block);
                    } else {
                        self.set_current_node_expanded(|expanded| !expanded);
                    }
                }
            }
            ActiveTab::Timeline => self.open_turn_in(ActiveTab::Overview),
            ActiveTab::LintDiff => match self.lint_diff_focus {
                LintDiffFocus::Lint => {
                    if let Some(rep) = self.lint_report()
                        && let Some(f) = rep.findings.get(self.lint_selected)
                        && !self.open_finding(f)
                    {
                        self.notify("Not about a single block");
                    }
                }
                LintDiffFocus::Diff => {
                    if let Some(diff) = self.diff()
                        && let Some(entry) = diff.entries.get(self.diff_selected)
                    {
                        match entry.block_index_after {
                            Some(block) => self.jump_to_block_in_inspector(block),
                            None => self.notify("That block is gone in this turn"),
                        }
                    }
                }
            },
            ActiveTab::Inspector => {}
        }
    }

    /// Leave the Timeline for another view of the selected turn.
    pub fn open_turn_in(&mut self, tab: ActiveTab) {
        if self.session.turns.is_empty() {
            return;
        }
        self.push_back();
        self.tab = tab;
        if tab == ActiveTab::LintDiff {
            self.lint_diff_focus = LintDiffFocus::Diff;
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
        self.loading.is_some()
            || self.show_help
            || self.filter_picker.is_some()
            || self.browser.agent_picker.is_some()
    }

    /// Close the topmost modal.
    pub fn close_modal(&mut self) {
        if self.loading.is_some() {
            self.cancel_loading();
        } else if self.show_help {
            self.show_help = false;
        } else {
            self.filter_picker = None;
            self.browser.agent_picker = None;
        }
    }

    pub fn perform_click_action(&mut self, action: ClickAction) {
        match action {
            ClickAction::SwitchTab(tab) => self.switch_tab(tab),
            ClickAction::PrevTurn => self.prev_turn(),
            ClickAction::NextTurn => self.next_turn(),
            ClickAction::ToggleFollow => self.toggle_follow(),
            ClickAction::GoHome => self.go_home(),
            ClickAction::GoSessions => self.go_sessions(),
            ClickAction::Reload => self.reload(),
            ClickAction::UsageHere(here) => self.set_usage_here(here),
            ClickAction::UsageRange(range) => self.set_usage_range(range),
            ClickAction::UsageMetric => self.toggle_usage_metric(),
            ClickAction::HomeEmpty => self.toggle_empty_here(),
            ClickAction::BrowserHidden => self.toggle_browser_hidden(),
            ClickAction::BrowserScope => self.cycle_browser_scope(),
            ClickAction::BrowserSort => self.cycle_browser_sort(),
            ClickAction::BrowserGroup => self.toggle_browser_grouping(),
            ClickAction::BrowserOpenAgents => self.open_agent_picker(),
            ClickAction::BrowserSearch => self.browser.typing = true,
            ClickAction::BrowserClearSearch => self.clear_browser_search(),
            ClickAction::ToggleHelp => self.toggle_help(),
            ClickAction::Quit => self.should_quit = true,
            ClickAction::OverviewToggleWaffle => {
                self.overview_show_waffle = !self.overview_show_waffle;
            }
            ClickAction::OverviewToggleSort => {
                self.overview_heavy_sort_size = !self.overview_heavy_sort_size;
                self.overview_heavy_selected = 0;
            }
            ClickAction::TreeExpandAll => self.tree_expand_all(),
            ClickAction::TreeCollapseAll => self.tree_collapse_all(),
            ClickAction::TimelineOpenOverview => self.open_turn_in(ActiveTab::Overview),
            ClickAction::TimelineOpenDiff => self.open_turn_in(ActiveTab::LintDiff),
            ClickAction::InspectorEdit => self.open_editor(false),
            ClickAction::InspectorRemove => self.open_editor(true),
            ClickAction::InspectorOpenFilter => self.open_filter_picker(),
            ClickAction::InspectorToggleSort => self.toggle_inspector_sort(),
            ClickAction::InspectorToggleSearch => {
                self.search_input_active = !self.search_input_active;
            }
            ClickAction::InspectorClearSearch => self.clear_search(),
            ClickAction::InspectorScrollUp => self.scroll_preview(Motion::By(-6)),
            ClickAction::InspectorScrollDown => self.scroll_preview(Motion::By(6)),
            ClickAction::DiffFromPrev | ClickAction::DiffFromNext => {
                self.shift_diff_base(action == ClickAction::DiffFromNext);
                self.lint_diff_focus = LintDiffFocus::Diff;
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

    /// Handle left mouse button click at terminal `(col, row)`.
    pub fn handle_mouse_click(&mut self, col: u16, row: u16) {
        self.mouse_pos = Some((col, row));
        self.dirty = true;

        let is_double_click = self.register_click(col, row);

        // Modals capture clicks first
        if self.modal_open() {
            self.handle_modal_click(col, row);
            return;
        }

        // Check registered buttons (top bar + border controls)
        let action = self.button_at(col, row, |_| true);
        if action != Some(ClickAction::InspectorToggleSearch) {
            // Clicking anywhere else leaves inline search input mode
            self.search_input_active = false;
        }
        self.browser.typing = false;
        if let Some(action) = action {
            self.perform_click_action(action);
            return;
        }

        // Clicking on Braille trajectory graph scrubs directly to that turn
        if let Some(graph_rect) = self.hit_map.graph_area
            && rect_contains(graph_rect, col, row)
            && !self.session.turns.is_empty()
        {
            let target = graph_col_to_turn_idx(
                col - graph_rect.x,
                graph_rect.width,
                self.session.turns.len(),
            );
            let was_same = target == self.active_turn_idx;
            self.set_turn(target);
            if is_double_click && was_same && self.tab == ActiveTab::Timeline {
                self.open_turn_in(ActiveTab::Overview);
            }
            return;
        }

        if let Some(chart) = self.hit_map.usage_chart
            && rect_contains(chart.area, col, row)
        {
            self.focus_home(HomeFocus::Usage);
            let column = ((col - chart.area.x) / chart.column_width.max(1)) as usize;
            self.home.day_cursor = chart.columns.checked_sub(column + 1);
            return;
        }

        self.focus_pane_at(col, row);
        let list = self.active_list();
        let Some(visual_row) = self.list_row_at(list, col, row) else {
            return;
        };
        let idx = if list == ListId::Inspector {
            match self.inspector_view().row_at(visual_row) {
                Some(idx) => idx,
                None => return,
            }
        } else {
            visual_row
        };
        let (len, selected, _) = self.list_position(list);
        if idx >= len {
            return;
        }
        let was_same = idx == selected;
        if !was_same {
            self.select_in_list(list, idx);
        }
        let on_branch = list == ListId::Tree
            && self
                .tree_rows()
                .get(idx)
                .is_some_and(|r| r.block_index.is_none())
            || list == ListId::Browser && matches!(self.browser_row(), Some(BrowserRow::Group(_)));
        if was_same && (is_double_click || on_branch) {
            self.activate_selected();
        }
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
        let list = self.active_list();
        let (len, ..) = self.list_position(list);
        if let Some(idx) = self.list_row_at(list, col, row).filter(|&i| i < len) {
            self.select_in_list(list, idx);
            // A filter is cheap to change again, so one click is enough.
            self.activate_selected();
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

    /// Focus whichever panel of a multi-panel view is under the pointer.
    fn focus_pane_at(&mut self, col: u16, row: u16) {
        let hit = |r: Option<Rect>| r.is_some_and(|r| rect_contains(r, col, row));
        if self.place == Place::Home {
            if hit(self.hit_map.home_sessions) {
                self.focus_home(HomeFocus::Here);
            } else if hit(self.hit_map.home_projects) {
                self.focus_home(HomeFocus::Projects);
            } else if hit(self.hit_map.home_models) {
                self.focus_home(HomeFocus::Models);
            }
        }
        if self.place != Place::Session {
            return;
        }
        match self.tab {
            ActiveTab::Overview => {
                if hit(self.hit_map.overview_heavy_list) {
                    self.overview_focus = OverviewFocus::HeavyHitters;
                } else if hit(self.hit_map.overview_cat_list) {
                    self.overview_focus = OverviewFocus::Categories;
                } else if hit(self.hit_map.overview_health_list) {
                    self.overview_focus = OverviewFocus::Health;
                }
            }
            ActiveTab::LintDiff => {
                if hit(self.hit_map.lint_list) {
                    self.lint_diff_focus = LintDiffFocus::Lint;
                } else if hit(self.hit_map.diff_list) {
                    self.lint_diff_focus = LintDiffFocus::Diff;
                }
            }
            _ => {}
        }
    }

    /// Entry of `list` drawn at `(col, row)`, not checked against the list's length.
    fn list_row_at(&self, list: ListId, col: u16, row: u16) -> Option<usize> {
        let (area, state) = match list {
            ListId::OverviewBlocks => {
                (self.hit_map.overview_heavy_list, &self.overview_heavy_state)
            }
            ListId::OverviewCategories => {
                (self.hit_map.overview_cat_list, &self.overview_cat_state)
            }
            ListId::OverviewHealth => (
                self.hit_map.overview_health_list,
                &self.overview_health_state,
            ),
            ListId::Tree => (self.hit_map.tree_list, &self.tree_state),
            ListId::Timeline => (self.hit_map.timeline_list, &self.timeline_state),
            ListId::Inspector => (self.hit_map.inspector_list, &self.inspector_state),
            ListId::Lint => (self.hit_map.lint_list, &self.lint_state),
            ListId::Diff => (self.hit_map.diff_list, &self.diff_state),
            ListId::HomeSessions => (self.hit_map.home_sessions, &self.home.here_state),
            ListId::HomeProjects => (self.hit_map.home_projects, &self.home.project_state),
            ListId::HomeModels => (self.hit_map.home_models, &self.home.model_state),
            ListId::Browser => (self.hit_map.browser_list, &self.browser.state),
            ListId::Agents => {
                let area = self.hit_map.agent_list?;
                return rect_contains(area, col, row).then(|| (row - area.y) as usize);
            }
            ListId::Filter => {
                let area = self.hit_map.filter_list?;
                return rect_contains(area, col, row).then(|| (row - area.y) as usize);
            }
        };
        let area = area.filter(|r| rect_contains(*r, col, row))?;
        // Each lint finding occupies 2 terminal rows
        let row_height = if list == ListId::Lint { 2 } else { 1 };
        Some(state.offset() + (row - area.y) as usize / row_height)
    }

    /// Pane-aware mouse wheel scrolling at terminal `(col, row)`.
    pub fn handle_mouse_scroll(&mut self, col: u16, row: u16, down: bool) {
        self.mouse_pos = Some((col, row));
        self.dirty = true;
        let direction = if down { 1 } else { -1 };

        if self.loading.is_some() {
            return;
        }
        if self.show_help {
            self.help_scroll = self.help_scroll.saturating_add_signed(direction * 3);
            return;
        }
        if !self.modal_open() {
            // Scroll whichever pane the cursor is over!
            if let Some(r) = self.hit_map.inspector_preview
                && rect_contains(r, col, row)
            {
                self.scroll_preview(Motion::By(direction * 3));
                return;
            }
            self.focus_pane_at(col, row);
        }
        self.navigate(Motion::By(direction));
    }
}
