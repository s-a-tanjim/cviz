use crate::analysis::{
    BudgetStats, FlatTreeRow, LintReport, TimelineRow, TurnDiff, build_timeline, build_token_tree,
    compute_budget, default_expanded_ids, diff_turns, flatten_tree, lint_session,
};
use crate::demo::build_demo_session;
use crate::model::{BlockCategory, ContextBlock, DiscoveredSession, Session, Turn};
use crate::parsers::discovery::discover_local_sessions;
use crate::parsers::{InputFormat, parse_file};
use crate::tui::theme::graph_col_to_turn_idx;
use ratatui::layout::Rect;
use ratatui::widgets::ListState;
use std::collections::HashSet;
use std::time::{Duration, Instant};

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

    pub fn key_sup(self) -> &'static str {
        match self {
            Self::Overview => "¹",
            Self::Tree => "²",
            Self::Timeline => "³",
            Self::Inspector => "⁴",
            Self::LintDiff => "⁵",
        }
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
    pub fn next(self) -> Self {
        match self {
            Self::All => Self::ToolResults,
            Self::ToolResults => Self::ToolDefs,
            Self::ToolDefs => Self::ToolCalls,
            Self::ToolCalls => Self::System,
            Self::System => Self::Messages,
            Self::Messages => Self::Thinking,
            Self::Thinking => Self::Attachments,
            Self::Attachments => Self::Cached,
            Self::Cached => Self::Uncached,
            Self::Uncached => Self::Errors,
            Self::Errors => Self::All,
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
            BlockCategory::Other => Self::All,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::ToolResults => "Tool Results",
            Self::ToolDefs => "Tool Defs",
            Self::ToolCalls => "Tool Calls",
            Self::System => "System",
            Self::Messages => "Chat",
            Self::Thinking => "Thinking",
            Self::Attachments => "Attachments",
            Self::Cached => "Cached ✦",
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
    OpenSessions,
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
    InspectorCycleFilter,
    InspectorToggleSort,
    InspectorToggleSearch,
    InspectorClearSearch,
    InspectorScrollUp,
    InspectorScrollDown,

    DiffFromPrev,
    DiffFromNext,

    CloseModal,
    PickerLoadSelected,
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
    pub inspector_boundary_visual_row: Option<usize>,
    pub inspector_preview: Option<Rect>,
    pub lint_list: Option<Rect>,
    pub diff_list: Option<Rect>,
    pub picker_list: Option<Rect>,
}

impl HitMap {
    pub fn clear(&mut self) {
        self.buttons.clear();
        self.modal_bounds = None;
        self.graph_area = None;
        self.overview_cat_list = None;
        self.overview_heavy_list = None;
        self.overview_health_list = None;
        self.tree_list = None;
        self.timeline_list = None;
        self.inspector_list = None;
        self.inspector_boundary_visual_row = None;
        self.inspector_preview = None;
        self.lint_list = None;
        self.diff_list = None;
        self.picker_list = None;
    }

    pub fn push_button(&mut self, rect: Rect, action: ClickAction) {
        if rect.width > 0 && rect.height > 0 {
            self.buttons.push((rect, action));
        }
    }
}

pub fn rect_contains(r: Rect, col: u16, row: u16) -> bool {
    col >= r.x
        && col < r.x.saturating_add(r.width)
        && row >= r.y
        && row < r.y.saturating_add(r.height)
}

pub struct App {
    pub editor: Option<super::edit::BlockEditor>,
    pub proxy_edits: Option<crate::proxy_edits::ProxyEdits>,
    pub edited_turns: HashSet<usize>,
    pub session: Session,
    pub active_turn_idx: usize, // 0-based index into session.turns
    pub tab: ActiveTab,
    pub live_label: Option<String>,
    pub auto_follow: bool,
    pub status_message: Option<String>,

    // Overview tab state (btop interactive panels)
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
    pub tree_expanded: HashSet<String>,
    pub tree_selected: usize,
    pub tree_state: ListState,

    // Timeline tab state
    pub timeline_selected: usize,
    pub timeline_state: ListState,

    // Inspector tab state
    pub inspector_selected: usize,
    pub inspector_scroll: u16,
    pub inspector_filter: InspectorFilter,
    pub inspector_sort_by_size: bool,
    pub inspector_search: String,
    pub search_input_active: bool,
    pub inspector_state: ListState,

    // Lint & Diff tab state
    pub lint_diff_focus: LintDiffFocus,
    pub lint_selected: usize,
    pub diff_selected: usize,
    pub diff_from_turn_idx: usize, // 0-based
    pub lint_state: ListState,
    pub diff_state: ListState,

    // Modals / Popups
    pub show_help: bool,
    pub show_session_picker: bool,
    pub discovered_sessions: Vec<DiscoveredSession>,
    pub picker_selected: usize,
    pub picker_state: ListState,
    pub should_quit: bool,

    // Mouse interaction & layout hitboxes (populated during draw)
    pub hit_map: HitMap,
    pub mouse_pos: Option<(u16, u16)>,
    pub last_click: Option<(Instant, u16, u16)>,
}

impl App {
    pub fn new(session: Session, live_label: Option<String>, initial_turn: Option<usize>) -> Self {
        let turn_count = session.turns.len();
        let active_turn_idx = initial_turn
            .and_then(|t| t.checked_sub(1))
            .map(|i| i.min(turn_count.saturating_sub(1)))
            .unwrap_or_else(|| turn_count.saturating_sub(1));

        let tree_expanded = session
            .turns
            .get(active_turn_idx)
            .map(|t| {
                let root = build_token_tree(&session, t);
                default_expanded_ids(&root)
            })
            .unwrap_or_default();

        let diff_from_turn_idx = active_turn_idx.saturating_sub(1);

        Self {
            editor: None,
            proxy_edits: None,
            edited_turns: HashSet::new(),
            session,
            active_turn_idx,
            tab: ActiveTab::Overview,
            live_label,
            auto_follow: true,
            status_message: None,
            overview_focus: OverviewFocus::HeavyHitters,
            overview_heavy_selected: 0,
            overview_heavy_sort_size: true,
            overview_cat_selected: 0,
            overview_health_selected: 0,
            overview_show_waffle: true,
            overview_heavy_state: ListState::default(),
            overview_cat_state: ListState::default(),
            overview_health_state: ListState::default(),
            tree_expanded,
            tree_selected: 0,
            tree_state: ListState::default(),
            timeline_selected: active_turn_idx,
            timeline_state: ListState::default(),
            inspector_selected: 0,
            inspector_scroll: 0,
            inspector_filter: InspectorFilter::All,
            inspector_sort_by_size: false,
            inspector_search: String::new(),
            search_input_active: false,
            inspector_state: ListState::default(),
            lint_diff_focus: LintDiffFocus::Lint,
            lint_selected: 0,
            diff_selected: 0,
            diff_from_turn_idx,
            lint_state: ListState::default(),
            diff_state: ListState::default(),
            show_help: false,
            show_session_picker: false,
            discovered_sessions: Vec::new(),
            picker_selected: 0,
            picker_state: ListState::default(),
            should_quit: false,
            hit_map: HitMap::default(),
            mouse_pos: None,
            last_click: None,
        }
    }

    pub fn is_hovered(&self, rect: Rect) -> bool {
        self.mouse_pos
            .is_some_and(|(c, r)| rect_contains(rect, c, r))
    }

    pub fn current_turn(&self) -> Option<&Turn> {
        self.session.turns.get(self.active_turn_idx)
    }

    pub fn current_budget(&self) -> Option<BudgetStats> {
        self.current_turn()
            .map(|t| compute_budget(&self.session, t))
    }

    pub fn current_tree_rows(&self) -> Vec<FlatTreeRow> {
        let Some(turn) = self.current_turn() else {
            return Vec::new();
        };
        let root = build_token_tree(&self.session, turn);
        flatten_tree(&root, &self.tree_expanded, 0, 4)
    }

    pub fn current_timeline_rows(&self) -> Vec<TimelineRow> {
        build_timeline(&self.session)
    }

    pub fn current_lint_report(&self) -> Option<LintReport> {
        self.current_turn().map(|t| lint_session(&self.session, t))
    }

    pub fn current_diff(&self) -> Option<TurnDiff> {
        let to = self.session.turns.get(self.active_turn_idx)?;
        let from = self.session.turns.get(self.diff_from_turn_idx)?;
        Some(diff_turns(from, to))
    }

    pub fn overview_blocks(&self) -> Vec<&ContextBlock> {
        let Some(turn) = self.current_turn() else {
            return Vec::new();
        };
        let mut blocks: Vec<&ContextBlock> = turn.blocks.iter().collect();
        if self.overview_heavy_sort_size {
            blocks.sort_by_key(|a| std::cmp::Reverse(a.tokens));
        }
        blocks
    }

    pub fn filtered_inspector_blocks(&self) -> Vec<&ContextBlock> {
        let Some(turn) = self.current_turn() else {
            return Vec::new();
        };
        let q = self.inspector_search.to_lowercase();
        let mut blocks: Vec<&ContextBlock> = turn
            .blocks
            .iter()
            .filter(|b| self.inspector_filter.matches(b))
            .filter(|b| {
                q.is_empty()
                    || b.label.to_lowercase().contains(&q)
                    || b.content.to_lowercase().contains(&q)
                    || b.tool_name
                        .as_deref()
                        .is_some_and(|t| t.to_lowercase().contains(&q))
            })
            .collect();

        if self.inspector_sort_by_size {
            blocks.sort_by_key(|a| std::cmp::Reverse(a.tokens));
        }
        blocks
    }

    pub fn apply_live_update(&mut self, new_session: Session) {
        let prev_len = self.session.turns.len();
        self.session = new_session;
        let new_len = self.session.turns.len();
        if new_len == 0 {
            self.active_turn_idx = 0;
            return;
        }
        if self.auto_follow || self.active_turn_idx >= new_len {
            self.active_turn_idx = new_len - 1;
            self.timeline_selected = self.active_turn_idx;
            self.diff_from_turn_idx = self.active_turn_idx.saturating_sub(1);
        }
        if new_len > prev_len {
            self.refresh_tree_defaults();
            self.status_message = Some(format!("Updated: Turn {new_len} captured"));
        }
    }

    pub fn set_turn(&mut self, idx: usize) {
        if self.session.turns.is_empty() {
            return;
        }
        let clamped = idx.min(self.session.turns.len() - 1);
        self.active_turn_idx = clamped;
        self.timeline_selected = clamped;
        self.diff_from_turn_idx = clamped.saturating_sub(1);
        self.overview_heavy_selected = 0;
        self.overview_cat_selected = 0;
        self.overview_health_selected = 0;
        self.inspector_selected = 0;
        self.inspector_scroll = 0;
        self.lint_selected = 0;
        self.diff_selected = 0;
        self.tree_selected = 0;
        self.refresh_tree_defaults();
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

    fn refresh_tree_defaults(&mut self) {
        if let Some(turn) = self.current_turn() {
            let root = build_token_tree(&self.session, turn);
            self.tree_expanded = default_expanded_ids(&root);
        }
    }

    pub fn tree_expand_all(&mut self) {
        if let Some(turn) = self.current_turn() {
            let root = build_token_tree(&self.session, turn);
            let mut ids = HashSet::new();
            collect_all_parent_ids(&root, &mut ids);
            self.tree_expanded = ids;
        }
    }

    pub fn tree_collapse_all(&mut self) {
        if let Some(turn) = self.current_turn() {
            let root = build_token_tree(&self.session, turn);
            self.tree_expanded.clear();
            self.tree_expanded.insert(root.id);
            self.tree_selected = 0;
        }
    }

    pub fn jump_to_block_in_inspector(&mut self, block_index: usize) {
        self.tab = ActiveTab::Inspector;
        self.inspector_filter = InspectorFilter::All;
        self.inspector_search.clear();
        self.inspector_sort_by_size = false;
        self.inspector_scroll = 0;
        let blocks = self.filtered_inspector_blocks();
        if let Some(pos) = blocks.iter().position(|b| b.index == block_index) {
            self.inspector_selected = pos;
        }
    }

    pub fn jump_to_category_in_inspector(&mut self, cat: BlockCategory) {
        self.tab = ActiveTab::Inspector;
        self.inspector_filter = InspectorFilter::from_category(cat);
        self.inspector_search.clear();
        self.inspector_sort_by_size = true;
        self.inspector_selected = 0;
        self.inspector_scroll = 0;
    }

    pub fn open_session_picker(&mut self) {
        self.discovered_sessions = discover_local_sessions(40);
        self.picker_selected = 0;
        self.show_session_picker = true;
        self.show_help = false;
    }

    pub fn load_picker_selection(&mut self) {
        if self.picker_selected == 0 {
            self.edited_turns.clear();
            self.session = build_demo_session();
            self.active_turn_idx = self.session.turns.len().saturating_sub(1);
            self.set_turn(self.active_turn_idx);
            self.show_session_picker = false;
            self.status_message = Some("Loaded built-in demo session".to_string());
            return;
        }

        if let Some(item) = self
            .discovered_sessions
            .get(self.picker_selected - 1)
            .cloned()
        {
            match parse_file(&item.path, InputFormat::Auto) {
                Ok(sess) => {
                    let turns = sess.turns.len();
                    self.edited_turns.clear();
                    self.session = sess;
                    self.set_turn(turns.saturating_sub(1));
                    self.show_session_picker = false;
                    self.status_message = Some(format!("Loaded {} ({turns} turns)", item.title));
                }
                Err(e) => {
                    self.status_message = Some(format!("Failed to load: {e}"));
                }
            }
        }
    }

    pub fn move_down(&mut self) {
        if self.show_session_picker {
            let total = self.discovered_sessions.len() + 1;
            if total > 0 {
                self.picker_selected = (self.picker_selected + 1).min(total - 1);
            }
            return;
        }
        match self.tab {
            ActiveTab::Overview => match self.overview_focus {
                OverviewFocus::HeavyHitters => {
                    let len = self.overview_blocks().len();
                    if len > 0 {
                        self.overview_heavy_selected =
                            (self.overview_heavy_selected + 1).min(len - 1);
                    }
                }
                OverviewFocus::Categories => {
                    let len = self
                        .current_budget()
                        .map(|b| b.categories.len())
                        .unwrap_or(0);
                    if len > 0 {
                        self.overview_cat_selected = (self.overview_cat_selected + 1).min(len - 1);
                    }
                }
                OverviewFocus::Health => {
                    let len = self
                        .current_lint_report()
                        .map(|r| r.findings.len())
                        .unwrap_or(0);
                    if len > 0 {
                        self.overview_health_selected =
                            (self.overview_health_selected + 1).min(len - 1);
                    }
                }
            },
            ActiveTab::Tree => {
                let len = self.current_tree_rows().len();
                if len > 0 {
                    self.tree_selected = (self.tree_selected + 1).min(len - 1);
                }
            }
            ActiveTab::Timeline => {
                let len = self.session.turns.len();
                if len > 0 {
                    let next = (self.timeline_selected + 1).min(len - 1);
                    self.set_turn(next);
                }
            }
            ActiveTab::Inspector => {
                let len = self.filtered_inspector_blocks().len();
                if len > 0 {
                    self.inspector_selected = (self.inspector_selected + 1).min(len - 1);
                    self.inspector_scroll = 0;
                }
            }
            ActiveTab::LintDiff => match self.lint_diff_focus {
                LintDiffFocus::Lint => {
                    let len = self
                        .current_lint_report()
                        .map(|r| r.findings.len())
                        .unwrap_or(0);
                    if len > 0 {
                        self.lint_selected = (self.lint_selected + 1).min(len - 1);
                    }
                }
                LintDiffFocus::Diff => {
                    let len = self.current_diff().map(|d| d.entries.len()).unwrap_or(0);
                    if len > 0 {
                        self.diff_selected = (self.diff_selected + 1).min(len - 1);
                    }
                }
            },
        }
    }

    pub fn move_up(&mut self) {
        if self.show_session_picker {
            self.picker_selected = self.picker_selected.saturating_sub(1);
            return;
        }
        match self.tab {
            ActiveTab::Overview => match self.overview_focus {
                OverviewFocus::HeavyHitters => {
                    self.overview_heavy_selected = self.overview_heavy_selected.saturating_sub(1);
                }
                OverviewFocus::Categories => {
                    self.overview_cat_selected = self.overview_cat_selected.saturating_sub(1);
                }
                OverviewFocus::Health => {
                    self.overview_health_selected = self.overview_health_selected.saturating_sub(1);
                }
            },
            ActiveTab::Tree => {
                self.tree_selected = self.tree_selected.saturating_sub(1);
            }
            ActiveTab::Timeline => {
                let prev = self.timeline_selected.saturating_sub(1);
                self.set_turn(prev);
            }
            ActiveTab::Inspector => {
                self.inspector_selected = self.inspector_selected.saturating_sub(1);
                self.inspector_scroll = 0;
            }
            ActiveTab::LintDiff => match self.lint_diff_focus {
                LintDiffFocus::Lint => {
                    self.lint_selected = self.lint_selected.saturating_sub(1);
                }
                LintDiffFocus::Diff => {
                    self.diff_selected = self.diff_selected.saturating_sub(1);
                }
            },
        }
    }

    pub fn activate_selected(&mut self) {
        if self.show_session_picker {
            self.load_picker_selection();
            return;
        }
        match self.tab {
            ActiveTab::Overview => match self.overview_focus {
                OverviewFocus::HeavyHitters => {
                    let idx_opt = self
                        .overview_blocks()
                        .get(self.overview_heavy_selected)
                        .map(|b| b.index);
                    if let Some(blk_idx) = idx_opt {
                        self.jump_to_block_in_inspector(blk_idx);
                    }
                }
                OverviewFocus::Categories => {
                    let cat_opt = self.current_budget().and_then(|b| {
                        b.categories
                            .get(self.overview_cat_selected)
                            .map(|c| c.category)
                    });
                    if let Some(cat) = cat_opt {
                        self.jump_to_category_in_inspector(cat);
                    }
                }
                OverviewFocus::Health => {
                    if let Some(rep) = self.current_lint_report()
                        && let Some(f) = rep.findings.get(self.overview_health_selected)
                    {
                        if let Some(blk_idx) = f.block_index {
                            self.jump_to_block_in_inspector(blk_idx);
                        } else {
                            self.tab = ActiveTab::LintDiff;
                            self.lint_diff_focus = LintDiffFocus::Lint;
                            self.lint_selected = self.overview_health_selected;
                        }
                    }
                }
            },
            ActiveTab::Tree => {
                let rows = self.current_tree_rows();
                if let Some(row) = rows.get(self.tree_selected) {
                    if let Some(blk_idx) = row.block_index {
                        self.jump_to_block_in_inspector(blk_idx);
                    } else if row.has_children {
                        if self.tree_expanded.contains(&row.id) {
                            self.tree_expanded.remove(&row.id);
                        } else {
                            self.tree_expanded.insert(row.id.clone());
                        }
                    }
                }
            }
            ActiveTab::Timeline => {
                self.set_turn(self.timeline_selected);
                self.tab = ActiveTab::Overview;
            }
            ActiveTab::LintDiff => match self.lint_diff_focus {
                LintDiffFocus::Lint => {
                    if let Some(rep) = self.current_lint_report()
                        && let Some(f) = rep.findings.get(self.lint_selected)
                        && let Some(blk_idx) = f.block_index
                    {
                        self.jump_to_block_in_inspector(blk_idx);
                    }
                }
                LintDiffFocus::Diff => {
                    if let Some(diff) = self.current_diff()
                        && let Some(entry) = diff.entries.get(self.diff_selected)
                        && let Some(blk_idx) = entry.block_index_after
                    {
                        self.jump_to_block_in_inspector(blk_idx);
                    }
                }
            },
            ActiveTab::Inspector => {}
        }
    }

    pub fn tree_expand_current(&mut self) {
        if self.tab != ActiveTab::Tree {
            return;
        }
        let rows = self.current_tree_rows();
        if let Some(row) = rows.get(self.tree_selected)
            && row.has_children
        {
            self.tree_expanded.insert(row.id.clone());
        }
    }

    pub fn tree_collapse_current(&mut self) {
        if self.tab != ActiveTab::Tree {
            return;
        }
        let rows = self.current_tree_rows();
        if let Some(row) = rows.get(self.tree_selected)
            && row.has_children
        {
            self.tree_expanded.remove(&row.id);
        }
    }

    pub fn perform_click_action(&mut self, action: ClickAction) {
        self.status_message = None;
        match action {
            ClickAction::SwitchTab(tab) => {
                self.tab = tab;
                self.search_input_active = false;
            }
            ClickAction::PrevTurn => self.prev_turn(),
            ClickAction::NextTurn => self.next_turn(),
            ClickAction::ToggleFollow => {
                self.auto_follow = !self.auto_follow;
                self.status_message = Some(if self.auto_follow {
                    "Auto-follow enabled".to_string()
                } else {
                    "Auto-follow paused".to_string()
                });
            }
            ClickAction::OpenSessions => self.open_session_picker(),
            ClickAction::ToggleHelp => {
                self.show_help = !self.show_help;
                self.show_session_picker = false;
            }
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
            ClickAction::TimelineOpenOverview => {
                self.set_turn(self.timeline_selected);
                self.tab = ActiveTab::Overview;
            }
            ClickAction::TimelineOpenDiff => {
                self.set_turn(self.timeline_selected);
                self.tab = ActiveTab::LintDiff;
                self.lint_diff_focus = LintDiffFocus::Diff;
            }
            ClickAction::InspectorEdit => self.open_editor(false),
            ClickAction::InspectorRemove => self.open_editor(true),
            ClickAction::InspectorCycleFilter => {
                self.inspector_filter = self.inspector_filter.next();
                self.inspector_selected = 0;
                self.inspector_scroll = 0;
            }
            ClickAction::InspectorToggleSort => {
                self.inspector_sort_by_size = !self.inspector_sort_by_size;
                self.inspector_selected = 0;
            }
            ClickAction::InspectorToggleSearch => {
                self.search_input_active = !self.search_input_active;
            }
            ClickAction::InspectorClearSearch => {
                self.inspector_search.clear();
                self.search_input_active = false;
                self.inspector_selected = 0;
                self.inspector_scroll = 0;
            }
            ClickAction::InspectorScrollUp => {
                self.inspector_scroll = self.inspector_scroll.saturating_sub(6);
            }
            ClickAction::InspectorScrollDown => {
                self.inspector_scroll = self.inspector_scroll.saturating_add(6);
            }
            ClickAction::DiffFromPrev => {
                self.diff_from_turn_idx = self.diff_from_turn_idx.saturating_sub(1);
                self.diff_selected = 0;
                self.lint_diff_focus = LintDiffFocus::Diff;
            }
            ClickAction::DiffFromNext => {
                if self.diff_from_turn_idx + 1 < self.session.turns.len() {
                    self.diff_from_turn_idx += 1;
                    self.diff_selected = 0;
                }
                self.lint_diff_focus = LintDiffFocus::Diff;
            }
            ClickAction::CloseModal => {
                self.show_help = false;
                self.show_session_picker = false;
            }
            ClickAction::PickerLoadSelected => self.load_picker_selection(),
        }
    }

    /// Handle left mouse button click at terminal `(col, row)`.
    pub fn handle_mouse_click(&mut self, col: u16, row: u16) {
        self.mouse_pos = Some((col, row));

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

        // Modals capture clicks first
        if self.show_help || self.show_session_picker {
            // Check modal buttons first (CloseModal, PickerLoadSelected)
            if let Some(action) = self
                .hit_map
                .buttons
                .iter()
                .rev()
                .find(|(r, a)| {
                    matches!(a, ClickAction::CloseModal | ClickAction::PickerLoadSelected)
                        && rect_contains(*r, col, row)
                })
                .map(|(_, a)| *a)
            {
                self.perform_click_action(action);
                return;
            }

            if let Some(bounds) = self.hit_map.modal_bounds
                && !rect_contains(bounds, col, row)
            {
                self.show_help = false;
                self.show_session_picker = false;
                return;
            }

            if self.show_session_picker
                && let Some(list_rect) = self.hit_map.picker_list
                && rect_contains(list_rect, col, row)
            {
                let total = self.discovered_sessions.len() + 1;
                let idx = self.picker_state.offset() + (row - list_rect.y) as usize;
                if idx < total {
                    let was_same = idx == self.picker_selected;
                    self.picker_selected = idx;
                    if is_double_click && was_same {
                        self.load_picker_selection();
                    }
                }
            }
            return;
        }

        // Check registered buttons (top bar + border controls)
        if let Some(action) = self
            .hit_map
            .buttons
            .iter()
            .rev()
            .find(|(r, _)| rect_contains(*r, col, row))
            .map(|(_, a)| *a)
        {
            if action != ClickAction::InspectorToggleSearch {
                self.search_input_active = false;
            }
            self.perform_click_action(action);
            return;
        }

        // Clicking anywhere else leaves inline search input mode
        self.search_input_active = false;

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
                self.tab = ActiveTab::Overview;
            }
            return;
        }

        // Tab-specific interactive lists & panes
        match self.tab {
            ActiveTab::Overview => {
                if let Some(r) = self.hit_map.overview_heavy_list
                    && rect_contains(r, col, row)
                {
                    self.overview_focus = OverviewFocus::HeavyHitters;
                    let idx = self.overview_heavy_state.offset() + (row - r.y) as usize;
                    let blk_idx_opt = self.overview_blocks().get(idx).map(|b| b.index);
                    if let Some(blk_idx) = blk_idx_opt {
                        let was_same = idx == self.overview_heavy_selected;
                        self.overview_heavy_selected = idx;
                        if is_double_click && was_same {
                            self.jump_to_block_in_inspector(blk_idx);
                        }
                    }
                    return;
                }
                if let Some(r) = self.hit_map.overview_cat_list
                    && rect_contains(r, col, row)
                {
                    self.overview_focus = OverviewFocus::Categories;
                    let idx = self.overview_cat_state.offset() + (row - r.y) as usize;
                    if let Some(budget) = self.current_budget()
                        && idx < budget.categories.len()
                    {
                        let was_same = idx == self.overview_cat_selected;
                        self.overview_cat_selected = idx;
                        if is_double_click && was_same {
                            let cat = budget.categories[idx].category;
                            self.jump_to_category_in_inspector(cat);
                        }
                    }
                    return;
                }
                if let Some(r) = self.hit_map.overview_health_list
                    && rect_contains(r, col, row)
                {
                    self.overview_focus = OverviewFocus::Health;
                    let idx = self.overview_health_state.offset() + (row - r.y) as usize;
                    if let Some(rep) = self.current_lint_report()
                        && idx < rep.findings.len()
                    {
                        let was_same = idx == self.overview_health_selected;
                        self.overview_health_selected = idx;
                        if is_double_click && was_same {
                            self.activate_selected();
                        }
                    }
                }
            }
            ActiveTab::Tree => {
                if let Some(r) = self.hit_map.tree_list
                    && rect_contains(r, col, row)
                {
                    let rows = self.current_tree_rows();
                    let idx = self.tree_state.offset() + (row - r.y) as usize;
                    if idx < rows.len() {
                        let was_same = idx == self.tree_selected;
                        self.tree_selected = idx;
                        let clicked_row = &rows[idx];
                        if clicked_row.has_children && (was_same || is_double_click) {
                            if self.tree_expanded.contains(&clicked_row.id) {
                                self.tree_expanded.remove(&clicked_row.id);
                            } else {
                                self.tree_expanded.insert(clicked_row.id.clone());
                            }
                        } else if clicked_row.block_index.is_some() && is_double_click && was_same {
                            self.activate_selected();
                        }
                    }
                }
            }
            ActiveTab::Timeline => {
                if let Some(r) = self.hit_map.timeline_list
                    && rect_contains(r, col, row)
                {
                    let idx = self.timeline_state.offset() + (row - r.y) as usize;
                    if idx < self.session.turns.len() {
                        let was_same = idx == self.timeline_selected;
                        self.set_turn(idx);
                        if is_double_click && was_same {
                            self.tab = ActiveTab::Overview;
                        }
                    }
                }
            }
            ActiveTab::Inspector => {
                if let Some(r) = self.hit_map.inspector_list
                    && rect_contains(r, col, row)
                {
                    let visual_row = self.inspector_state.offset() + (row - r.y) as usize;
                    if self.hit_map.inspector_boundary_visual_row == Some(visual_row) {
                        return;
                    }
                    let block_pos = match self.hit_map.inspector_boundary_visual_row {
                        Some(b_row) if visual_row > b_row => visual_row - 1,
                        _ => visual_row,
                    };
                    let len = self.filtered_inspector_blocks().len();
                    if block_pos < len {
                        self.inspector_selected = block_pos;
                        self.inspector_scroll = 0;
                    }
                }
            }
            ActiveTab::LintDiff => {
                if let Some(r) = self.hit_map.lint_list
                    && rect_contains(r, col, row)
                {
                    self.lint_diff_focus = LintDiffFocus::Lint;
                    // Each lint finding occupies 2 terminal rows
                    let idx = self.lint_state.offset() + ((row - r.y) as usize / 2);
                    let len = self
                        .current_lint_report()
                        .map(|rep| rep.findings.len())
                        .unwrap_or(0);
                    if idx < len {
                        let was_same = idx == self.lint_selected;
                        self.lint_selected = idx;
                        if is_double_click && was_same {
                            self.activate_selected();
                        }
                    }
                    return;
                }
                if let Some(r) = self.hit_map.diff_list
                    && rect_contains(r, col, row)
                {
                    self.lint_diff_focus = LintDiffFocus::Diff;
                    let idx = self.diff_state.offset() + (row - r.y) as usize;
                    let len = self.current_diff().map(|d| d.entries.len()).unwrap_or(0);
                    if idx < len {
                        let was_same = idx == self.diff_selected;
                        self.diff_selected = idx;
                        if is_double_click && was_same {
                            self.activate_selected();
                        }
                    }
                }
            }
        }
    }

    /// Pane-aware mouse wheel scrolling at terminal `(col, row)`.
    pub fn handle_mouse_scroll(&mut self, col: u16, row: u16, down: bool) {
        self.mouse_pos = Some((col, row));

        if self.show_session_picker {
            if down {
                self.move_down();
            } else {
                self.move_up();
            }
            return;
        }
        if self.show_help {
            return;
        }

        // Scroll whichever pane the cursor is over!
        if self.tab == ActiveTab::Inspector
            && let Some(r) = self.hit_map.inspector_preview
            && rect_contains(r, col, row)
        {
            if down {
                self.inspector_scroll = self.inspector_scroll.saturating_add(3);
            } else {
                self.inspector_scroll = self.inspector_scroll.saturating_sub(3);
            }
            return;
        }

        if self.tab == ActiveTab::Overview {
            if let Some(r) = self.hit_map.overview_heavy_list
                && rect_contains(r, col, row)
            {
                self.overview_focus = OverviewFocus::HeavyHitters;
            } else if let Some(r) = self.hit_map.overview_cat_list
                && rect_contains(r, col, row)
            {
                self.overview_focus = OverviewFocus::Categories;
            } else if let Some(r) = self.hit_map.overview_health_list
                && rect_contains(r, col, row)
            {
                self.overview_focus = OverviewFocus::Health;
            }
        }

        if self.tab == ActiveTab::LintDiff {
            if let Some(r) = self.hit_map.lint_list
                && rect_contains(r, col, row)
            {
                self.lint_diff_focus = LintDiffFocus::Lint;
            } else if let Some(r) = self.hit_map.diff_list
                && rect_contains(r, col, row)
            {
                self.lint_diff_focus = LintDiffFocus::Diff;
            }
        }

        if down {
            self.move_down();
        } else {
            self.move_up();
        }
    }
}

fn collect_all_parent_ids(node: &crate::analysis::TreeNode, out: &mut HashSet<String>) {
    if !node.children.is_empty() {
        out.insert(node.id.clone());
        for c in &node.children {
            collect_all_parent_ids(c, out);
        }
    }
}
