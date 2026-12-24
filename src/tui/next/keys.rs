//! Keys of the `next` layout. A key means the same wherever it works.

use super::{Page, Tab};
use crate::tui::app::{App, Motion};
use crate::tui::{motion_for, rescan};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// List movement. `g` groups blocks, so only `G`, Home and End go to the ends.
fn motion(key: KeyEvent) -> Option<Motion> {
    (key.code != KeyCode::Char('g')).then(|| motion_for(key))?
}

/// Movement of the text beside the list.
fn detail_motion(key: KeyEvent) -> Option<Motion> {
    match key.code {
        KeyCode::Char('J') => Some(Motion::By(6)),
        KeyCode::Char('K') => Some(Motion::By(-6)),
        KeyCode::Char(' ') | KeyCode::PageDown => Some(Motion::Page(1)),
        KeyCode::PageUp => Some(Motion::Page(-1)),
        _ => None,
    }
}

/// Apply a key press that no popup has taken. Returns whether anything was bound to it.
pub fn press(app: &mut App, key: KeyEvent) -> bool {
    if app.next.home.typing {
        return type_session_search(app, key);
    }
    if app.next.lives.typing {
        return type_life_search(app, key);
    }
    if app.search_input_active {
        return type_block_search(app, key);
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if !ctrl {
        match key.code {
            KeyCode::Char('q') => {
                app.should_quit = true;
                return true;
            }
            KeyCode::Char('?') => {
                app.toggle_help();
                return true;
            }
            KeyCode::Char('F') if app.parked_live.is_some() => {
                app.return_to_live();
                return true;
            }
            _ => {}
        }
    }
    match app.page() {
        Page::Home => home(app, key, ctrl),
        Page::Usage => usage(app, key, ctrl),
        Page::Session => session(app, key, ctrl),
    }
}

/// Movement while typing: letters belong to the field.
fn typing_motion(key: KeyEvent) -> Option<Motion> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Down => Some(Motion::By(1)),
        KeyCode::Up => Some(Motion::By(-1)),
        KeyCode::Char('n') if ctrl => Some(Motion::By(1)),
        KeyCode::Char('p') if ctrl => Some(Motion::By(-1)),
        KeyCode::PageDown => Some(Motion::Page(1)),
        KeyCode::PageUp => Some(Motion::Page(-1)),
        _ => None,
    }
}

fn type_session_search(app: &mut App, key: KeyEvent) -> bool {
    match key.code {
        KeyCode::Esc => app.clear_session_search(),
        KeyCode::Enter => app.next.home.typing = false,
        _ => match typing_motion(key) {
            Some(motion) => app.move_session(motion),
            None => {
                if app.next.home.search.handle_key(key) {
                    app.session_search_changed();
                }
            }
        },
    }
    true
}

fn type_life_search(app: &mut App, key: KeyEvent) -> bool {
    match key.code {
        KeyCode::Esc => app.clear_life_search(),
        KeyCode::Enter => app.next.lives.typing = false,
        _ => match typing_motion(key) {
            Some(motion) => app.move_life(motion),
            None => {
                if app.next.lives.search.handle_key(key) {
                    app.life_search_changed();
                }
            }
        },
    }
    true
}

fn type_block_search(app: &mut App, key: KeyEvent) -> bool {
    match key.code {
        KeyCode::Esc => app.clear_block_search(),
        KeyCode::Enter => app.search_input_active = false,
        _ => match typing_motion(key) {
            Some(motion) => app.move_block(motion),
            None => {
                if app.inspector_search.handle_key(key) {
                    app.block_search_changed();
                }
            }
        },
    }
    true
}

fn home(app: &mut App, key: KeyEvent, ctrl: bool) -> bool {
    if let Some(motion) = motion(key) {
        app.move_session(motion);
        return true;
    }
    if ctrl {
        return false;
    }
    match key.code {
        KeyCode::Enter => app.enter_session_row(),
        KeyCode::Right | KeyCode::Char('l') => app.fold_project(false),
        KeyCode::Left | KeyCode::Char('h') => app.fold_project(true),
        KeyCode::Char('/') => app.next.home.typing = true,
        KeyCode::Char('a') => app.set_usage_here(!app.usage_here()),
        KeyCode::Char('r') => app.set_usage_range(app.home.range + 1),
        KeyCode::Char('u') => app.open_usage(),
        KeyCode::Char('o') => app.sort_sessions(),
        KeyCode::Char('t') => app.toggle_hidden_sessions(),
        KeyCode::Char('d') => app.open_demo(),
        KeyCode::Char('R') => rescan(app),
        KeyCode::Esc | KeyCode::Backspace if !app.next.home.search.is_empty() => {
            app.clear_session_search();
        }
        KeyCode::Esc | KeyCode::Backspace if app.next.home.picked.is_some() => {
            app.clear_picked();
        }
        KeyCode::Esc | KeyCode::Backspace if app.next.home.from_usage.is_some() => {
            app.next_go_back();
        }
        _ => return false,
    }
    true
}

fn usage(app: &mut App, key: KeyEvent, ctrl: bool) -> bool {
    if let Some(motion) = motion(key) {
        app.move_usage(motion);
        return true;
    }
    if ctrl {
        return false;
    }
    match key.code {
        KeyCode::Enter => app.enter_usage_row(),
        KeyCode::Right | KeyCode::Char('l') => app.move_day_cursor(true),
        KeyCode::Left | KeyCode::Char('h') => app.move_day_cursor(false),
        KeyCode::Tab | KeyCode::BackTab => app.next.on_models = !app.next.on_models,
        KeyCode::Char('a') => app.set_usage_here(!app.usage_here()),
        KeyCode::Char('r') => app.set_usage_range(app.home.range + 1),
        KeyCode::Char('c') => app.toggle_usage_metric(),
        KeyCode::Char('R') => rescan(app),
        KeyCode::Esc | KeyCode::Backspace => app.next_go_back(),
        KeyCode::Char('u') => app.close_usage(),
        _ => return false,
    }
    true
}

fn session(app: &mut App, key: KeyEvent, ctrl: bool) -> bool {
    if app.session.turns.is_empty() {
        // Nothing has arrived yet, so all there is to do is look elsewhere.
        let back = matches!(key.code, KeyCode::Esc | KeyCode::Backspace);
        if back {
            app.next_go_back();
        }
        return back;
    }
    let tab = app.next.tab;
    // Only a block's content scrolls; elsewhere these keys page the list.
    if let Some(motion) = detail_motion(key).filter(|_| tab == Tab::Context) {
        app.scroll_preview(motion);
        return true;
    }
    if let Some(motion) = motion(key) {
        match tab {
            Tab::Context => app.move_block(motion),
            Tab::Turns if app.next.in_changes => app.move_change(motion),
            Tab::Turns => app.move_turn(motion),
            Tab::History => app.move_life(motion),
            Tab::Issues => app.move_issue(motion),
        }
        return true;
    }
    if ctrl {
        return false;
    }
    match key.code {
        KeyCode::Tab => app.show_tab(tab.step(true)),
        KeyCode::BackTab => app.show_tab(tab.step(false)),
        KeyCode::Char(c @ '1'..='4') => app.show_tab(Tab::ALL[c as usize - '1' as usize]),
        KeyCode::Char('[') => app.prev_turn(),
        KeyCode::Char(']') => app.next_turn(),
        KeyCode::Char('{') => app.step_prompt(false),
        KeyCode::Char('}') => app.step_prompt(true),
        KeyCode::Char('F') => app.toggle_follow(),
        // `r` is what the shared messages about files say.
        KeyCode::Char('R' | 'r') => app.reload(),
        KeyCode::Enter => match tab {
            Tab::Context => app.enter_context_row(),
            Tab::Turns if app.next.in_changes => app.open_change(),
            Tab::Turns => app.enter_changes(),
            Tab::History => app.enter_life(),
            Tab::Issues => app.open_issue(),
        },
        KeyCode::Esc if tab == Tab::Context && !app.context_zoomed() => {
            if !app.inspector_search.is_empty() {
                app.clear_block_search();
            } else if app.block_filter().is_some() {
                app.clear_block_filter();
            } else {
                app.next_go_back();
            }
        }
        KeyCode::Esc | KeyCode::Backspace if tab == Tab::History => {
            if !app.next.lives.search.is_empty() {
                app.clear_life_search();
            } else if app.next.lives.only.is_some() {
                app.leave_source();
            } else {
                app.next_go_back();
            }
        }
        KeyCode::Esc | KeyCode::Backspace => app.next_go_back(),
        KeyCode::Char('<') if tab == Tab::Turns => app.shift_changes_base(false),
        KeyCode::Char('>') if tab == Tab::Turns => app.shift_changes_base(true),
        KeyCode::Char('n') if tab == Tab::Turns => app.step_event(true),
        KeyCode::Char('N') if tab == Tab::Turns => app.step_event(false),
        KeyCode::Right | KeyCode::Char('l') if tab == Tab::Turns => app.enter_changes(),
        KeyCode::Left | KeyCode::Char('h') if tab == Tab::Turns => app.next.in_changes = false,
        KeyCode::Char('a') if tab == Tab::Issues => app.toggle_issue_scope(),
        KeyCode::Char('/') if tab == Tab::History => app.next.lives.typing = true,
        KeyCode::Char('g') if tab == Tab::History => app.toggle_life_grouping(),
        KeyCode::Char('o') if tab == Tab::History => app.cycle_life_order(),
        _ if tab == Tab::Context => return context(app, key),
        _ => return false,
    }
    true
}

fn context(app: &mut App, key: KeyEvent) -> bool {
    match key.code {
        KeyCode::Right | KeyCode::Char('l') => app.fold_blocks(false),
        KeyCode::Left | KeyCode::Char('h') => app.fold_blocks(true),
        KeyCode::Char('/') => {
            app.next.context.zoomed = false;
            app.focus_search();
        }
        KeyCode::Char('n') => app.step_block_match(true),
        KeyCode::Char('N') => app.step_block_match(false),
        KeyCode::Char('g') => app.toggle_block_grouping(),
        KeyCode::Char('o') => app.toggle_block_sort(),
        KeyCode::Char('f') => app.open_filter_picker(),
        KeyCode::Char('e' | 'x') if app.context_block().is_none() => {
            app.notify("Select a single block first");
        }
        KeyCode::Char('y') => app.copy_block(),
        KeyCode::Char('e') => app.open_editor(false),
        KeyCode::Char('x') => app.open_editor(true),
        _ => return false,
    }
    true
}
