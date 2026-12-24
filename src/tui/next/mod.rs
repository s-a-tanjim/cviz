//! The `next` layout: from the sessions into one session into one block. Enter goes in, Esc
//! goes back, and everything is shown in exactly one place.
//!
//! Only state, keys and drawing of this layout live here. Loading, following, the library,
//! derived data and the editor are those of [`App`].

mod bars;
mod context;
mod history_view;
mod home;
mod home_view;
mod issues_view;
pub mod keys;
pub mod mouse;
mod session_view;
pub mod strip;
#[cfg(test)]
mod tests;
mod turns_view;
mod usage_view;

use crate::tui::Ui;
use crate::tui::app::{App, Motion, Place};
use crate::tui::derived::{Memo, Rev};
use crate::tui::input::LineInput;
use crate::tui::text::clip;
use crate::tui::widgets::overlays::{begin_frame, draw_loading};
use crate::tui::widgets::{BorderControl, centered_rect, panel_with_controls, preview};
use context::Context;
use history_view::Lives;
use home::SessionList;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::widgets::{Block, ListState};
use strip::StripHit;
use turns_view::TurnRow;
use unicode_width::UnicodeWidthStr;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Home,
    Usage,
    Session,
}

/// The tabs of a session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Context,
    Turns,
    History,
    Issues,
}

impl Tab {
    pub const ALL: [Tab; 4] = [Self::Context, Self::Turns, Self::History, Self::Issues];

    fn label(self) -> &'static str {
        match self {
            Self::Context => "context",
            Self::Turns => "turns",
            Self::History => "history",
            Self::Issues => "issues",
        }
    }

    fn step(self, forward: bool) -> Self {
        let step = if forward { 1 } else { Self::ALL.len() - 1 };
        Self::ALL[(self as usize + step) % Self::ALL.len()]
    }
}

/// What a click on something of this layout does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Click {
    Home,
    Usage,
    Tab(Tab),
    Search,
    ClearSearch,
    Sort,
    Hidden,
    AnyModel,
    BackToUsage,
    Grouping,
    BlockSort,
    LifeSearch,
    ClearLifeSearch,
    LifeGrouping,
    LifeOrder,
    IssueScope,
    Copy,
}

/// Where things were drawn.
#[derive(Debug, Clone, Default)]
pub struct Areas {
    /// The list that j and k move through.
    pub list: Option<Rect>,
    pub projects: Option<Rect>,
    pub models: Option<Rect>,
    /// Issues differ in height, so each has its own area.
    pub issues: Vec<(Rect, usize)>,
    pub changes: Option<Rect>,
    pub strip: Option<StripHit>,
}

/// Where Enter led from one tab of a session to another.
struct Jump {
    tab: Tab,
    turn: usize,
    /// Whether that was the newest turn, which moves on while following.
    at_newest: bool,
    issue: usize,
    change: usize,
    /// Whether it led straight to a block's content, so that Esc leads straight back.
    into_block: bool,
}

#[derive(Default)]
pub struct Next {
    /// Whether Home gave way to the usage page.
    usage_open: bool,
    pub tab: Tab,
    pub home: SessionList,
    pub context: Context,
    /// Whether the usage page's cursor is on the models instead of the projects.
    on_models: bool,
    /// Whether the keys go to the changes of the selected turn instead of the turns.
    in_changes: bool,
    change: usize,
    change_state: ListState,
    turn_rows: Memo<Rev, Vec<TurnRow>>,
    pub lives: Lives,
    /// Whether Issues is about the selected turn instead of the whole session.
    turn_issues: bool,
    /// The selected issue of the whole session; `App::lint_selected` is the turn's.
    issue: usize,
    jumps: Vec<Jump>,
}

impl Next {
    /// What decides which screen is shown, besides `App::place`.
    pub fn view(&self) -> (bool, Tab) {
        (self.usage_open, self.tab)
    }

    pub fn leave_page(&mut self) {
        self.usage_open = false;
        self.home.typing = false;
    }

    /// The user entered a session.
    pub fn session_shown(&mut self) {
        self.tab = Tab::Context;
        self.in_changes = false;
        self.jumps.clear();
    }

    /// The session in memory is another one now.
    pub fn session_replaced(&mut self) {
        self.context = Context::default();
        self.lives = Lives::default();
        self.issue = 0;
        self.in_changes = false;
        self.jumps.clear();
    }
}

/// Switch a fresh app to this layout.
pub fn enable(app: &mut App) {
    app.ui = Ui::Next;
    app.inspector_grouped = true;
    app.inspector_sort_by_size = true;
}

pub fn draw(f: &mut Frame, app: &mut App) {
    if !begin_frame(f, app) {
        return;
    }
    let area = f.area();
    let [bar, content, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(area);
    match app.page() {
        Page::Home => home_view::draw_home(f, app, content),
        Page::Usage => usage_view::draw_usage(f, app, content),
        Page::Session => session_view::draw_session(f, app, content),
    }
    bars::draw_top_line(f, app, bar);
    bars::draw_footer(f, app, footer);

    if let Some(editor) = &app.editor {
        editor.draw(f, centered_rect(90, 85, area));
    } else if app.loading.is_some() {
        draw_loading(f, app, area);
    } else if app.show_help {
        bars::draw_help(f, app, area);
    } else if app.filter_picker.is_some() {
        preview::draw_filter_picker(f, app, area);
    }
}

impl App {
    pub(super) fn page(&self) -> Page {
        match self.place {
            Place::Session => Page::Session,
            _ if self.next.usage_open => Page::Usage,
            _ => Page::Home,
        }
    }

    fn open_usage(&mut self) {
        self.next.home.from_usage = None;
        self.next.home.picked = None;
        self.next.home.typing = false;
        self.next.usage_open = true;
    }

    fn close_usage(&mut self) {
        self.next.usage_open = false;
        self.home.day_cursor = None;
    }

    fn show_tab(&mut self, tab: Tab) {
        if tab != self.next.tab {
            self.next.tab = tab;
            self.next.context.zoomed = false;
            self.next.in_changes = false;
            self.next.lives.typing = false;
            self.search_input_active = false;
        }
        // Going somewhere on purpose makes "back" from an earlier jump meaningless.
        self.next.jumps.clear();
    }

    /// Follow a link to Context, to be undone by Esc.
    fn jump_to_context(&mut self) {
        self.next.jumps.push(Jump {
            tab: self.next.tab,
            turn: self.active_turn_idx,
            at_newest: self.active_turn_idx + 1 >= self.session.turns.len(),
            issue: self.lint_selected,
            change: self.next.change,
            into_block: false,
        });
        self.next.tab = Tab::Context;
        self.next.context.zoomed = false;
    }

    /// Show what a turn did, to be undone by Esc.
    fn jump_to_turn(&mut self, turn: usize) {
        self.jump_to_context();
        self.next.tab = Tab::Turns;
        self.next.in_changes = false;
        if turn != self.active_turn_idx {
            self.set_turn(turn);
        }
    }

    /// Show a block of any turn, to be undone by Esc.
    fn jump_to_block(&mut self, turn: usize, block: usize, into: bool) {
        self.jump_to_context();
        if turn != self.active_turn_idx {
            self.set_turn(turn);
        }
        self.reveal_block(block);
        self.next.context.zoomed = into;
        if let Some(jump) = self.next.jumps.last_mut() {
            jump.into_block = into;
        }
    }

    /// Mark what was searched for in the block that was found by it.
    fn search_in_block(&mut self, query: LineInput, block: usize) {
        self.inspector_search = query;
        self.select_inspector_block(Some(block));
    }

    fn jumped_into_block(&self) -> bool {
        self.next.jumps.last().is_some_and(|j| j.into_block)
    }

    /// Where Esc leads once nothing on screen is left to clear.
    fn next_back_target(&self) -> Option<&'static str> {
        match self.page() {
            Page::Home => self.next.home.from_usage.as_ref().map(|_| "usage"),
            Page::Usage => Some("home"),
            Page::Session if self.context_zoomed() && !self.jumped_into_block() => Some("blocks"),
            Page::Session if self.next.tab == Tab::Turns && self.next.in_changes => Some("turns"),
            Page::Session => Some(self.next.jumps.last().map_or("home", |j| j.tab.label())),
        }
    }

    /// One level up.
    fn next_go_back(&mut self) {
        match self.page() {
            Page::Home if self.next.home.from_usage.is_some() => self.open_usage(),
            Page::Home => {}
            Page::Usage if self.home.day_cursor.is_some() => self.home.day_cursor = None,
            Page::Usage => self.close_usage(),
            Page::Session if self.context_zoomed() && !self.jumped_into_block() => {
                self.next.context.zoomed = false;
            }
            Page::Session if self.next.tab == Tab::Turns && self.next.in_changes => {
                self.next.in_changes = false;
            }
            Page::Session => match self.next.jumps.pop() {
                Some(jump) => self.undo_jump(&jump),
                None => {
                    self.select_open_session();
                    self.go_home();
                }
            },
        }
    }

    fn undo_jump(&mut self, jump: &Jump) {
        self.next.tab = jump.tab;
        self.next.context.zoomed = false;
        if jump.into_block {
            self.inspector_search.clear();
        }
        // The block may be of another turn than the list that led to it.
        if jump.tab == Tab::Issues || jump.into_block {
            let newest = self.session.turns.len().saturating_sub(1);
            let follow = jump.at_newest && self.is_live() && self.auto_follow;
            let turn = if follow {
                newest
            } else {
                jump.turn.min(newest)
            };
            if turn != self.active_turn_idx {
                self.set_turn(turn);
            }
            self.next.change = jump.change;
            self.lint_selected = jump.issue;
        }
    }

    /// Hand the selected block's text to the terminal's clipboard.
    fn copy_block(&mut self) {
        let block = self
            .context_block()
            .and_then(|i| self.current_turn()?.blocks.get(i));
        match block.map(|b| b.content.to_string()) {
            Some(text) => {
                let size = text.chars().count() as u64;
                self.clipboard = Some(text);
                self.notify(format!(
                    "Copied {}",
                    crate::tui::widgets::count(size, "character")
                ));
            }
            None => self.notify("Select a single block first"),
        }
    }

    pub(super) fn next_click(&mut self, click: Click) {
        match click {
            Click::Home => {
                if self.page() == Page::Session {
                    self.select_open_session();
                }
                self.next.home.from_usage = None;
                self.next.home.picked = None;
                self.close_usage();
                self.go_home();
            }
            Click::Usage => self.open_usage(),
            Click::Tab(tab) => self.show_tab(tab),
            Click::Search => self.next.home.typing = true,
            Click::ClearSearch => self.clear_session_search(),
            Click::Sort => self.sort_sessions(),
            Click::Hidden => self.toggle_hidden_sessions(),
            Click::AnyModel => self.clear_picked(),
            Click::BackToUsage => self.open_usage(),
            Click::Grouping => self.toggle_block_grouping(),
            Click::BlockSort => self.toggle_block_sort(),
            Click::LifeSearch => self.next.lives.typing = true,
            Click::ClearLifeSearch => self.clear_life_search(),
            Click::LifeGrouping => self.toggle_life_grouping(),
            Click::LifeOrder => self.cycle_life_order(),
            Click::IssueScope => self.toggle_issue_scope(),
            Click::Copy => self.copy_block(),
        }
    }
}

/// A panel whose border has as many of `controls` as fit with their labels. The footer and the
/// help name all of the keys anyway.
fn panel_with(
    app: &mut App,
    area: Rect,
    title: &str,
    focused: bool,
    controls: Vec<BorderControl>,
) -> Block<'static> {
    let title = clip_words(title, area.width.saturating_sub(6) as usize);
    // As much as `panel_with_controls` leaves.
    let mut room = area.width.saturating_sub(title.width() as u16 + 6);
    let fitting = controls.into_iter().filter(|c| {
        let fits = c.width() <= room;
        if fits {
            room -= c.width();
        }
        fits
    });
    let fitting = fitting.collect();
    panel_with_controls(app, area, &title, focused, fitting)
}

/// Move through a list whose rows can't all be selected.
fn step(
    motion: Motion,
    at: usize,
    page: usize,
    len: usize,
    selectable: impl Fn(usize) -> bool,
) -> Option<usize> {
    let target = motion.apply(at, page, len.checked_sub(1)?);
    let down = (target..len).find(|&i| selectable(i));
    let up = (0..=target).rev().find(|&i| selectable(i));
    if target >= at {
        down.or(up)
    } else {
        up.or(down)
    }
}

/// Clip to `width`, between words if that doesn't lose much.
pub(super) fn clip_words(text: &str, width: usize) -> String {
    let clipped = clip(text, width);
    let Some(body) = clipped.strip_suffix('…').filter(|_| clipped != text) else {
        return clipped;
    };
    let whole =
        text.starts_with(body) && (body.ends_with(' ') || text[body.len()..].starts_with(' '));
    let end = |part: &str| format!("{}…", part.trim_end_matches([' ', ',', ':', ';', '·']));
    match body.trim_end().rfind(' ') {
        _ if whole => end(body),
        Some(at) if at * 5 >= body.len() * 2 => end(&body[..at]),
        _ => clipped,
    }
}
