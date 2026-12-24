//! Mouse input of the `next` layout.

use super::{Page, Tab};
use crate::tui::app::{App, Motion, rect_contains};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;

pub fn handle(app: &mut App, mouse: MouseEvent) {
    let at = (mouse.column, mouse.row);
    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => click(app, at),
        // Hold the button on the strip and move through the session.
        MouseEventKind::Drag(MouseButton::Left) if !app.modal_open() => {
            if !scrub(app, at) {
                return;
            }
        }
        MouseEventKind::ScrollDown => scroll(app, at, 1),
        MouseEventKind::ScrollUp => scroll(app, at, -1),
        MouseEventKind::Moved => {
            app.handle_mouse_move(at.0, at.1);
            return;
        }
        _ => return,
    }
    app.mark_dirty();
}

fn hit(area: Option<Rect>, (col, row): (u16, u16)) -> Option<Rect> {
    area.filter(|r| rect_contains(*r, col, row))
}

fn scrub(app: &mut App, at: (u16, u16)) -> bool {
    let strip = app.hit_map.next.strip;
    let Some(strip) = strip.filter(|s| hit(Some(s.area), at).is_some()) else {
        return false;
    };
    let turn = strip.turn_at(at.0);
    if turn != app.active_turn_idx {
        app.set_turn(turn);
    }
    true
}

fn click(app: &mut App, at: (u16, u16)) {
    let (col, row) = at;
    app.mouse_pos = Some(at);
    let double = app.register_click(col, row);
    if app.modal_open() {
        app.handle_modal_click(col, row);
        return;
    }
    app.next.home.typing = false;
    app.search_input_active = false;
    app.next.lives.typing = false;
    if let Some(action) = app.button_at(col, row, |_| true) {
        app.perform_click_action(action);
        return;
    }
    if scrub(app, at) {
        return;
    }
    if let Some(chart) = app.hit_map.usage_chart
        && rect_contains(chart.area, col, row)
    {
        let column = ((col - chart.area.x) / chart.column_width.max(1)) as usize;
        app.home.day_cursor = chart.columns.checked_sub(column + 1);
        return;
    }
    // Clicking what is selected already goes in, for projects and groups at once.
    match app.page() {
        Page::Home => {
            let Some(line) = line_at(app.hit_map.next.list, at, app.next.home.state.offset())
            else {
                return;
            };
            let view = app.session_list();
            let Some(clicked) = view.rows.get(line).filter(|r| r.is_selectable()) else {
                return;
            };
            let same = app.session_row() == line;
            app.select_session_row(line);
            if same && (double || matches!(clicked, super::home::Row::Project(_))) {
                app.enter_session_row();
            }
        }
        Page::Usage => {
            let areas = &app.hit_map.next;
            let projects = line_at(areas.projects, at, app.home.project_state.offset());
            let models = line_at(areas.models, at, app.home.model_state.offset());
            let Some((line, on_models)) =
                projects.map(|l| (l, false)).or(models.map(|l| (l, true)))
            else {
                return;
            };
            app.next.on_models = on_models;
            let (len, selected) = app.usage_list();
            if line < len {
                app.select_usage_row(line);
                if double && line == selected {
                    app.enter_usage_row();
                }
            }
        }
        Page::Session => click_session(app, at, double),
    }
}

fn click_session(app: &mut App, at: (u16, u16), double: bool) {
    let list = app.hit_map.next.list;
    match app.next.tab {
        Tab::Context => {
            let Some(line) = line_at(list, at, app.next.context.state.offset()) else {
                return;
            };
            let view = app.context_view();
            let same = app.context_row() == line;
            let on_group = matches!(view.rows.get(line), Some(super::context::Row::Group(_)));
            if !same {
                app.select_context_row(line);
            } else if double || on_group {
                app.enter_context_row();
            }
        }
        Tab::Turns => {
            if let Some(line) = line_at(list, at, app.timeline_state.offset()) {
                app.next.in_changes = false;
                app.select_turn_row(line);
                return;
            }
            let changes = app.hit_map.next.changes;
            if let Some(line) = line_at(changes, at, app.next.change_state.offset()) {
                let same = app.next.in_changes && app.next.change == line;
                app.next.in_changes = true;
                app.next.change = line;
                if same && double {
                    app.open_change();
                }
            }
        }
        Tab::History => {
            let line = line_at(list, at, app.next.lives.state.offset());
            let Some(line) = line.filter(|l| *l < app.life_rows().len()) else {
                return;
            };
            if line != app.next.lives.selected {
                app.next.lives.selected = line;
            } else if double {
                app.enter_life();
            }
        }
        Tab::Issues => {
            let areas = &app.hit_map.next.issues;
            let found = areas.iter().find(|(r, _)| rect_contains(*r, at.0, at.1));
            let Some(&(_, issue)) = found else {
                return;
            };
            if issue != app.selected_issue() {
                *app.issue_slot() = issue;
            } else if double {
                app.open_issue();
            }
        }
    }
}

/// Entry of a list with one line per entry, not checked against its length.
fn line_at(area: Option<Rect>, at: (u16, u16), offset: usize) -> Option<usize> {
    hit(area, at).map(|r| offset + (at.1 - r.y) as usize)
}

fn scroll(app: &mut App, at: (u16, u16), direction: isize) {
    app.mouse_pos = Some(at);
    if app.loading.is_some() {
        return;
    }
    if app.show_help {
        app.help_scroll = app.help_scroll.saturating_add_signed(direction * 3);
        return;
    }
    let one = Motion::By(direction);
    if app.filter_picker.is_some() {
        app.navigate(one);
        return;
    }
    match app.page() {
        Page::Home => app.move_session(one),
        Page::Usage => {
            if hit(app.hit_map.next.models, at).is_some() {
                app.next.on_models = true;
            } else if hit(app.hit_map.next.projects, at).is_some() {
                app.next.on_models = false;
            }
            app.move_usage(one);
        }
        Page::Session if app.session.turns.is_empty() => {}
        Page::Session => match app.next.tab {
            Tab::Context if hit(app.hit_map.inspector_preview, at).is_some() => {
                app.scroll_preview(Motion::By(direction * 3));
            }
            Tab::Context => app.move_block(one),
            Tab::Turns if hit(app.hit_map.next.changes, at).is_some() => app.move_change(one),
            Tab::Turns => app.move_turn(one),
            Tab::History => app.move_life(one),
            Tab::Issues => app.move_issue(one),
        },
    }
}
