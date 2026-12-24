//! The two one-line bars: where you can go, and what you can do here.

use crate::tui::app::{ActiveTab, App, ClickAction, LintDiffFocus, Place};
use crate::tui::browser::BrowserRow;
use crate::tui::home::HomeFocus;
use crate::tui::text::clip;
use crate::tui::theme::{BG_BAR, BORDER_DIM, TEXT_DIM, TEXT_MAIN, TEXT_TITLE};
use crate::tui::widgets::bars::{self, Hints, Item, overlay_hints, own, place_items, total_width};
use crate::tui::widgets::{agent_name, spans_width};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};

pub(super) fn draw_top_bar(f: &mut Frame, app: &mut App, area: Rect) {
    f.render_widget(Block::default().style(Style::default().bg(BG_BAR)), area);

    let mut wordmark = Item::text(" cviz ");
    wordmark.active = true;
    let mut left = vec![wordmark];
    for (key, label, place, action) in [
        ("0", "home", Place::Home, ClickAction::GoHome),
        ("s", "sessions", Place::Sessions, ClickAction::GoSessions),
    ] {
        let mut item = Item::button(Some(key), label, action);
        item.active = app.place == place;
        left.push(item);
    }
    left.push(Item::text("│"));
    for tab in ActiveTab::ALL {
        let mut item = Item::button(
            Some(tab.key()),
            tab.short_label(),
            ClickAction::SwitchTab(tab),
        );
        item.active = app.place == Place::Session && app.tab == tab;
        item.dimmed = !app.has_session();
        left.push(item);
    }

    let mut right = Vec::new();
    if let Some(parked) = &app.parked_live {
        let label = format!("back to live {}", clip(&parked.label, 16));
        right.push(Item::button(Some("F"), label, ClickAction::ToggleFollow));
    }
    if app.place == Place::Session && !app.session.turns.is_empty() {
        right.push(Item::button(None, "‹", ClickAction::PrevTurn).ranked(2));
        right.push(
            Item::text(format!(
                "turn {}/{}",
                app.active_turn_idx + 1,
                app.session.turn_count()
            ))
            .ranked(5),
        );
        right.push(Item::button(None, "›", ClickAction::NextTurn).ranked(2));
    }
    if app.place == Place::Session && app.is_live() {
        // A file that is merely being watched may well be weeks old.
        let label = match (app.live_label.is_some(), app.auto_follow) {
            (true, true) => "● live",
            (true, false) => "○ paused",
            (false, true) if app.is_follow_held() => "○ follow held",
            (false, true) => "● follow",
            (false, false) => "○ follow",
        };
        right.push(Item::button(None, label, ClickAction::ToggleFollow).ranked(4));
    }
    let mut help = Item::button(Some("?"), "help", ClickAction::ToggleHelp).ranked(3);
    help.active = app.show_help;
    right.push(help);
    right.push(Item::button(Some("q"), "", ClickAction::Quit).ranked(1));

    // Too narrow: keep every key, and the name only of the place the user is in.
    let fits = |left: &[Item], right: &[Item]| total_width(left) + total_width(right) <= area.width;
    if !fits(&left, &right) {
        for item in left.iter_mut().skip(3).filter(|i| !i.active) {
            item.shorten();
        }
    }
    if !fits(&left, &right) {
        for item in left.iter_mut().chain(&mut right).filter(|i| !i.active) {
            item.shorten();
        }
    }

    while !fits(&left, &right)
        && let Some(least) = right.iter().map(|i| i.rank).filter(|r| *r > 0).min()
    {
        right.retain(|i| i.rank != least);
    }

    let left_w = total_width(&left);
    let right_x = (area.right())
        .saturating_sub(total_width(&right))
        .max(area.x + left_w);
    let mut spans = place_items(app, &left, area.x, area);
    spans[0].style = Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD);
    for span in spans.iter_mut().filter(|s| s.content == "│") {
        span.style = Style::default().fg(BORDER_DIM);
    }

    let gap = (right_x - area.x - left_w) as usize;
    let mut middle = Vec::new();
    if app.has_session() && gap >= 14 {
        let source = agent_name(app.session.source);
        let room = gap - source.len() - 4;
        middle = vec![
            Span::styled(format!("  {source} "), Style::default().fg(TEXT_DIM)),
            Span::styled(
                clip(app.session_title(), room),
                Style::default().fg(TEXT_MAIN),
            ),
        ];
    }
    let pad = gap.saturating_sub(spans_width(&middle) as usize);
    // The title belongs to the controls on its right.
    spans.push(Span::raw(" ".repeat(pad)));
    spans.extend(middle);
    spans.extend(place_items(app, &right, right_x, area));
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// Bottom row: what the keys do here on the left, what is going on on the right.
pub(super) fn draw_footer(f: &mut Frame, app: &mut App, area: Rect) {
    let hints = footer_hints(app);
    bars::draw_footer(f, app, area, hints);
}

/// The keys most useful right now, most useful first.
fn footer_hints(app: &App) -> Hints {
    if let Some(hints) = overlay_hints(app) {
        return hints;
    }
    let mut hints = match app.place {
        Place::Home => {
            let mut hints = match app.home_focus() {
                HomeFocus::Here => own(&[("Enter", "open"), ("s", "all sessions")]),
                HomeFocus::Usage => own(&[("←→", "day"), ("s", "all sessions")]),
                HomeFocus::Projects | HomeFocus::Models => {
                    own(&[("Enter", "its sessions"), ("s", "all sessions")])
                }
            };
            if app.hit_map.home_cramped {
                hints.push(match app.home_focus() {
                    HomeFocus::Projects | HomeFocus::Models => ("p", "usage".to_string()),
                    _ => ("p", "projects, models".to_string()),
                });
            }
            hints.extend(own(&[
                ("Tab", "panel"),
                ("a", "scope"),
                ("r", "range"),
                ("c", "tokens/cost"),
            ]));
            hints
        }
        Place::Sessions => {
            let searching = !app.browser_query().is_empty();
            let enter = match app.browser_row() {
                Some(BrowserRow::Session(_)) => Some("open"),
                // Everything stays unfolded while searching.
                Some(BrowserRow::Group(_)) if searching => None,
                Some(BrowserRow::Group(g)) if app.browser_view().groups[g].folded => Some("unfold"),
                Some(BrowserRow::Group(_)) => Some("fold"),
                None => None,
            };
            let mut hints = Vec::new();
            hints.extend(enter.map(|what| ("Enter", what.to_string())));
            if app.browser.search.is_empty() {
                hints.insert(0, ("/", "search".to_string()));
            } else {
                hints.extend(own(&[("Esc", "clear search"), ("/", "edit it")]));
            }
            if !searching && app.browser.listing.grouped {
                hints.extend(own(&[("h/l", "fold")]));
            }
            hints.extend(own(&[("t", "hidden")]));
            if app.browser.search.is_empty()
                && let Some(back) = app.back_target()
            {
                hints.push(("Esc", format!("back to {back}")));
            }
            hints
        }
        Place::Session if !app.has_session() => {
            own(&[("0", "home"), ("s", "sessions"), ("d", "demo")])
        }
        Place::Session if app.session.turns.is_empty() => {
            own(&[("0", "home"), ("s", "sessions"), ("q", "quit")])
        }
        Place::Session => {
            let mut hints = Vec::new();
            let searching = app.tab == ActiveTab::Inspector && !app.inspector_search.is_empty();
            if searching {
                hints.extend(own(&[("n/N", "match"), ("Esc", "clear search")]));
            }
            if let Some(back) = app.back_target() {
                let key = if searching { "Bksp" } else { "Esc" };
                hints.push((key, format!("back to {back}")));
            }
            hints.extend(own(match app.tab {
                ActiveTab::Overview => &[
                    ("j/k", "move"),
                    ("Enter", "open"),
                    ("p", "next panel"),
                    ("[/]", "turn"),
                ],
                ActiveTab::Tree => &[
                    ("j/k", "move"),
                    ("Enter", "open"),
                    ("h/l", "fold"),
                    ("[/]", "turn"),
                ],
                ActiveTab::Timeline => &[
                    ("j/k", "turn"),
                    ("Enter", "overview"),
                    ("d", "diff"),
                    ("g/G", "first/last"),
                ],
                ActiveTab::Inspector => &[
                    ("j/k", "block"),
                    ("Space/PgUp", "scroll"),
                    ("/", "search"),
                    ("f", "filter"),
                    ("[/]", "turn"),
                ],
                ActiveTab::LintDiff => match app.lint_diff_focus {
                    LintDiffFocus::Lint => &[
                        ("j/k", "move"),
                        ("Enter", "open"),
                        ("d", "to diff"),
                        ("[/]", "turn"),
                    ],
                    LintDiffFocus::Diff => &[
                        ("j/k", "move"),
                        ("Enter", "open"),
                        ("d", "to findings"),
                        ("</>", "baseline"),
                        ("[/]", "turn"),
                    ],
                },
            }));
            hints
        }
    };
    hints.push(("?", "help".to_string()));
    hints
}
