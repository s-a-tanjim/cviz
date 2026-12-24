//! Where you are on top, what you can do at the bottom, and the help popup.

use super::context::{Row as ContextRow, Shown};
use super::home::Row;
use super::{Click, Page, Tab, clip_words};
use crate::tui::app::{App, ClickAction, InspectorFilter};
use crate::tui::text::{clip, clip_path};
use crate::tui::theme::{BG_BAR, TEXT_DIM, TEXT_MAIN, TEXT_MUTED, TEXT_TITLE};
use crate::tui::widgets::bars::{self, Hints, Item, overlay_hints, own, place_items, total_width};
use crate::tui::widgets::{agent_name, overlays, spans_width};
use crate::usage::project::display_path;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Block;
use unicode_width::UnicodeWidthStr;

const SEPARATOR: &str = " › ";

/// One step of the way down to what is on screen.
struct Crumb {
    text: String,
    action: Option<ClickAction>,
}

fn crumbs(app: &App) -> Vec<Crumb> {
    let home = Some(ClickAction::Next(Click::Home));
    let crumb = |text: String, action| Crumb { text, action };
    let mut crumbs = vec![crumb("cviz".into(), home)];
    match app.page() {
        Page::Home => {
            let here = app.library.here();
            let dir = if here.project.is_none() {
                app.library.cwd()
            } else {
                &here.dir
            };
            if let Some(what) = &app.next.home.from_usage {
                let back = Some(ClickAction::Next(Click::BackToUsage));
                crumbs.push(crumb("usage".into(), back));
                crumbs.push(crumb(what.clone(), None));
            } else {
                crumbs.push(crumb(display_path(dir), None));
            }
        }
        Page::Usage => crumbs.push(crumb("usage".into(), None)),
        Page::Session => {
            let path = app.session.source_path.as_deref();
            let summary = path.and_then(|p| app.library.find(p));
            let place = match (
                &app.live_label,
                summary.and_then(|s| s.project_root.as_ref()),
            ) {
                (Some(label), _) if app.live_feed.is_some() => format!("proxy {label}"),
                (_, Some(root)) => display_path(root),
                _ => agent_name(app.session.source).to_string(),
            };
            crumbs.push(crumb(place, home));
            let title = match app.session_title() {
                "" => "waiting",
                title => title,
            };
            let zoomed = app.context_zoomed().then(|| app.context_block()).flatten();
            crumbs.push(crumb(title.to_string(), None));
            if let Some(block) = zoomed {
                crumbs.push(crumb(format!("block #{}", block + 1), None));
            }
        }
    }
    crumbs
}

fn crumbs_width(crumbs: &[Crumb]) -> usize {
    let text: usize = crumbs.iter().map(|c| c.text.width()).sum();
    1 + text + SEPARATOR.width() * crumbs.len().saturating_sub(1)
}

/// Shorten the way until it fits: paths first, then the title, then the project altogether.
fn fit_crumbs(mut crumbs: Vec<Crumb>, room: usize) -> Vec<Crumb> {
    const TITLE: usize = 16;
    if crumbs_width(&crumbs) <= room {
        return crumbs;
    }
    if crumbs.len() < 3 {
        let others = crumbs_width(&crumbs) - crumbs[1].text.width();
        crumbs[1].text = clip_path(&crumbs[1].text, room.saturating_sub(others));
        return crumbs;
    }
    let for_title = |crumbs: &[Crumb]| {
        let others = crumbs_width(crumbs) - crumbs[crumbs.len().min(3) - 1].text.width();
        room.saturating_sub(others)
    };
    let title = crumbs[2].text.width();
    if for_title(&crumbs) < title.min(TITLE) {
        let last = crumbs[1].text.rsplit(['/', '\\']).next();
        crumbs[1].text = last.unwrap_or_default().to_string();
    }
    if for_title(&crumbs) < title.min(TITLE) {
        crumbs.remove(1);
        let width = for_title_without_project(&crumbs, room);
        crumbs[1].text = clip_words(&crumbs[1].text, width);
        return crumbs;
    }
    let width = for_title(&crumbs);
    crumbs[2].text = clip_words(&crumbs[2].text, width);
    crumbs
}

fn for_title_without_project(crumbs: &[Crumb], room: usize) -> usize {
    room.saturating_sub(crumbs_width(crumbs) - crumbs[1].text.width())
}

/// The right end of the top line. Items with the lowest rank go first when there is no room.
fn controls(app: &App) -> Vec<Item> {
    let mut items = Vec::new();
    if let Some(parked) = &app.parked_live {
        let label = format!("back to live {}", clip(&parked.label, 16));
        items.push(Item::button(Some("F"), label, ClickAction::ToggleFollow).ranked(6));
    }
    if app.page() == Page::Session && !app.session.turns.is_empty() {
        if app.is_live() {
            // A file that is merely being watched may well be weeks old.
            let label = match (app.live_label.is_some(), app.auto_follow) {
                (_, true) if app.is_follow_held() => "○ follow held",
                (true, true) => "● live",
                (true, false) => "○ paused",
                (false, true) => "● follow",
                (false, false) => "○ follow",
            };
            items.push(Item::button(None, label, ClickAction::ToggleFollow).ranked(4));
        }
        let turns = app.session.turn_count();
        let turn = format!(" turn {} of {turns} ", app.active_turn_idx + 1);
        items.push(Item::text(turn).ranked(5));
        if turns > 1 {
            let mut previous = Item::button(Some("["), "", ClickAction::PrevTurn).ranked(2);
            previous.joined = true;
            items.push(previous);
            items.push(Item::button(Some("]"), "", ClickAction::NextTurn).ranked(2));
        }
    }
    let mut help = Item::button(Some("?"), "help", ClickAction::ToggleHelp).ranked(3);
    help.active = app.show_help;
    items.push(help);
    items.push(Item::button(Some("q"), "quit", ClickAction::Quit).ranked(1));
    items
}

pub fn draw_top_line(f: &mut Frame, app: &mut App, area: Rect) {
    f.render_widget(Block::default().style(Style::default().bg(BG_BAR)), area);
    let crumbs = crumbs(app);
    let mut items = controls(app);
    let room = |items: &[Item]| area.width.saturating_sub(total_width(items) + 1) as usize;
    let enough = crumbs_width(&crumbs).min(38);
    while room(&items) < enough
        && let Some(least) = items.iter().map(|i| i.rank).min()
    {
        items.retain(|i| i.rank != least);
    }

    let crumbs = fit_crumbs(crumbs, room(&items));
    let last = crumbs.len() - 1;
    let mut spans = vec![Span::raw(" ")];
    for (i, crumb) in crumbs.into_iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(SEPARATOR, Style::default().fg(TEXT_MUTED)));
        }
        let rect = Rect {
            x: area.x + spans_width(&spans),
            width: crumb.text.width() as u16,
            ..area
        }
        .intersection(area);
        let mut style = Style::default().fg(match i {
            _ if i == last => TEXT_TITLE,
            _ if app.is_hovered(rect) => TEXT_MAIN,
            _ => TEXT_DIM,
        });
        if i == last || i == 0 {
            style = style.add_modifier(Modifier::BOLD);
        }
        if let Some(action) = crumb.action {
            app.hit_map.push_button(rect, action);
        }
        spans.push(Span::styled(crumb.text, style));
    }
    f.render_widget(Line::from(spans), area);
    let width = total_width(&items).min(area.width);
    let right = Rect {
        x: area.right() - width,
        width,
        ..area
    };
    let spans = place_items(app, &items, right.x, area);
    f.render_widget(Line::from(spans), right);
}

pub fn draw_footer(f: &mut Frame, app: &mut App, area: Rect) {
    let hints = hints(app);
    bars::draw_footer(f, app, area, hints);
}

/// The keys most useful right now, most useful first.
fn hints(app: &App) -> Hints {
    let typing = app.next.home.typing || app.search_input_active || app.next.lives.typing;
    let on_top = app.editor.is_some() || app.loading.is_some() || app.show_help;
    if typing && !on_top {
        return own(&[
            ("↑↓", "select"),
            ("Enter", "keep the search"),
            ("Esc", "clear it"),
        ]);
    }
    if let Some(hints) = overlay_hints(app) {
        return hints;
    }
    let mut hints = match app.page() {
        Page::Home => home_hints(app),
        Page::Usage => own(&[
            ("Enter", "its sessions"),
            if app.home.day_cursor.is_some() {
                ("Esc", "all days")
            } else {
                ("Esc", "back to home")
            },
            ("Tab", "projects/models"),
            ("←→", "day"),
            ("a", "scope"),
            ("r", "range"),
            ("c", "tokens/cost"),
        ]),
        Page::Session => session_hints(app),
    };
    hints.push(("?", "help".to_string()));
    hints
}

fn home_hints(app: &App) -> Hints {
    let list = &app.next.home;
    let filtered = app.list_is_filtered();
    let enter = match app.selected_session_row() {
        Some(Row::Open | Row::Session(_)) => Some("open"),
        // Everything stays unfolded while searching.
        Some(Row::Project(_)) if filtered => None,
        Some(Row::Project(p)) if app.session_list().projects[p].folded => Some("unfold"),
        Some(Row::Project(_)) => Some("fold"),
        Some(Row::Older(..)) => Some("show them"),
        _ => None,
    };
    let mut hints = Hints::new();
    hints.extend(enter.map(|what| ("Enter", what.to_string())));
    if !list.search.is_empty() {
        hints.push(("Esc", "clear search".into()));
    } else if list.picked.is_some() {
        hints.push(("Esc", "all sessions".into()));
    } else if let Some(back) = app.next_back_target() {
        hints.push(("Esc", format!("back to {back}")));
    }
    hints.push(("/", "search".into()));
    hints.extend(own(&[
        ("a", "scope"),
        ("r", "range"),
        ("u", "usage"),
        ("o", "sort"),
    ]));
    // A figure from the usage page brings its subagents along.
    if list.picked.is_none() {
        hints.push(("t", "hidden".into()));
    }
    hints
}

fn session_hints(app: &App) -> Hints {
    let back = app.next_back_target().unwrap_or("home");
    if app.session.turns.is_empty() {
        return vec![("Esc", format!("back to {back}"))];
    }
    let mut hints = Hints::new();
    let mut back = ("Esc", format!("back to {back}"));
    match app.next.tab {
        Tab::Context => {
            let searching = !app.inspector_search.is_empty();
            if app.context_zoomed() {
                hints.extend(own(&[("Space", "scroll"), ("j/k", "next block")]));
            } else {
                let view = app.context_view();
                match view.rows.get(app.context_row()) {
                    Some(ContextRow::Block(_)) => hints.push(("Enter", "read it".into())),
                    Some(ContextRow::Group(_)) if searching => {}
                    Some(ContextRow::Group(g)) => {
                        let what = match view.groups[*g].shown {
                            Shown::Nothing => "unfold",
                            Shown::Largest => "show all",
                            Shown::All => "fold",
                        };
                        hints.push(("Enter", what.into()));
                    }
                    Some(ContextRow::More(_)) => hints.push(("Enter", "show all".into())),
                    _ => {}
                }
                if searching {
                    back.1 = "clear search".into();
                } else if app.block_filter().is_some() {
                    back.1 = "all blocks".into();
                }
            }
            if searching {
                hints.insert(0, ("n/N", "match".into()));
            }
            hints.push(back);
            hints.extend(own(&[
                ("/", "search"),
                ("[ ]", "turn"),
                ("Tab", "next tab"),
                (
                    "g",
                    if app.inspector_grouped {
                        "flat list"
                    } else {
                        "group"
                    },
                ),
                ("o", "sort"),
                ("f", "filter"),
            ]));
            if app.context_block().is_some() {
                hints.extend(own(&[("y", "copy"), ("e", "edit"), ("x", "remove")]));
            }
        }
        Tab::Turns => {
            let enter = if app.next.in_changes {
                "read the block"
            } else {
                "what changed"
            };
            hints.push(("Enter", enter.into()));
            hints.push(back);
            if app.has_events() {
                hints.push(("n/N", "compaction, lost cache".into()));
            }
            hints.extend(own(&[
                ("{ }", "message"),
                ("1", "its context"),
                ("Tab", "next tab"),
                ("< >", "compare with"),
            ]));
        }
        Tab::History => {
            let lives = &app.next.lives;
            let enter = if lives.by_source {
                "its blocks"
            } else {
                "read it"
            };
            hints.push(("Enter", enter.into()));
            if !lives.search.is_empty() {
                back.1 = "clear search".into();
            } else if lives.only.is_some() {
                back.1 = "all sources".into();
            }
            hints.push(back);
            let group = if lives.by_source {
                "single blocks"
            } else {
                "by file and tool"
            };
            hints.extend(own(&[
                ("/", "search the session"),
                ("g", group),
                ("o", "sort"),
                ("[ ]", "turn"),
                ("Tab", "next tab"),
            ]));
        }
        Tab::Issues => {
            let at = app.selected_issue();
            let enter = if app.whole_session_issues() {
                let issues = app.session_issues();
                issues.get(at).map(|i| match i.block {
                    Some(_) => "show the block",
                    None => "show the turn",
                })
            } else {
                let report = app.lint_report();
                let finding = report.as_ref().and_then(|r| r.findings.get(at));
                (finding.and_then(|f| f.block_index)).map(|_| "show the block")
            };
            if let Some(enter) = enter {
                hints.push(("Enter", enter.into()));
            }
            hints.push(back);
            if app.session.turns.len() > 1 {
                hints.push(("a", "scope".into()));
            }
            hints.extend(own(&[("[ ]", "turn"), ("Tab", "next tab")]));
        }
    }
    hints
}

impl App {
    /// The filter on Context, if there is one.
    pub(super) fn block_filter(&self) -> Option<InspectorFilter> {
        Some(self.inspector_filter).filter(|f| *f != InspectorFilter::All)
    }
}

const HELP: &overlays::Help = &[
    (
        "Everywhere",
        &[
            ("Enter", "Go in: open, unfold, show"),
            (
                "Esc  Backspace",
                "Go back, or first clear a search or filter",
            ),
            ("j k  ↑ ↓", "Move through the list"),
            ("Home  End G", "First / last entry"),
            ("Ctrl-d Ctrl-u", "Half a page down / up"),
            ("/", "Search; Enter keeps it, Esc clears it"),
            ("o", "Change the order"),
            ("?  q", "This help, quit"),
        ],
    ),
    (
        "Home: your sessions",
        &[
            ("h l  ← →", "Fold / unfold a project"),
            ("t", "Show subagents and empty sessions too"),
            (
                "a  r",
                "Count this project or everything; change the time range",
            ),
            ("u", "Usage page: per day, project and model"),
            ("R  d", "Look for new sessions; open the demo"),
        ],
    ),
    (
        "Usage page",
        &[
            ("← →", "Figures of one day"),
            ("Tab", "Projects or models; Enter lists their sessions"),
            (
                "a  r  c",
                "This project or everything; time range; tokens or cost",
            ),
        ],
    ),
    (
        "A session",
        &[
            ("Tab  1 2 3 4", "Context, turns, history, issues"),
            ("[  ]", "Previous / next turn, whatever is on screen"),
            ("{  }", "Previous / next message of yours"),
            ("F  R", "Follow new turns or stop; read the file again"),
        ],
    ),
    (
        "  Context: what is in the window",
        &[
            ("h l  ← →", "Fold / unfold a group"),
            ("g", "Grouped, or one list in conversation order"),
            ("Space PgDn PgUp  J K", "Scroll the text beside the list"),
            ("f", "Show only some kinds of blocks"),
            ("n N", "Next / previous search match"),
            ("y", "Copy the block to the clipboard"),
            ("e  x", "Edit / remove the block; the file stays as it is"),
        ],
    ),
    (
        "  Turns: every request, its cost and what it changed",
        &[
            (
                "Enter  h l",
                "Into the changes and back; Enter there reads the block",
            ),
            ("n N", "Next / previous compaction or lost cache"),
            ("<  >", "Compare with an earlier / later turn"),
        ],
    ),
    (
        "  History: every block, how long it stayed, what it cost",
        &[
            ("/", "Search the whole session, not just this turn"),
            ("g", "Single blocks, or added up by file and tool"),
            ("o", "Most expensive, largest, or oldest first"),
        ],
    ),
    (
        "  Issues: what costs more than it should",
        &[("a", "The whole session, or the selected turn")],
    ),
    (
        "The strip on top: the window at every turn",
        &[
            ("▲", "The turn that everything below is about"),
            ("·  !  ↓", "Your message, lost cache, compaction"),
        ],
    ),
    (
        "Mouse",
        &[
            ("Click, double-click", "Select, go in"),
            ("Click, drag the strip", "Move through the turns"),
            ("Wheel", "Scroll what is under the pointer"),
        ],
    ),
];

pub fn draw_help(f: &mut Frame, app: &mut App, area: Rect) {
    overlays::draw_help(f, app, area, HELP);
}
