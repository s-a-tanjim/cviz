pub mod app;
mod edit;
pub mod theme;
pub mod ui;

use crate::model::Session;
use crate::tui::app::{ActiveTab, App, LintDiffFocus};
use anyhow::Result;
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use std::io;
use std::time::Duration;
use tokio::sync::watch;

/// Launch the interactive Ratatui TUI, optionally receiving live `Session` updates
/// from either the file watcher or the live transparent HTTP proxy.
pub async fn run_tui(
    initial_session: Session,
    mut live_rx: Option<watch::Receiver<Session>>,
    live_label: Option<String>,
    initial_turn: Option<usize>,
    open_picker_on_start: bool,
    edits: Option<crate::proxy_edits::ProxyEdits>,
) -> Result<()> {
    // Restore terminal even on panic
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = restore_terminal();
        default_hook(info);
    }));

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste
    )?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let mut app = App::new(initial_session, live_label, initial_turn);
    app.proxy_edits = edits;
    if open_picker_on_start {
        app.open_session_picker();
    }

    let run_res = event_loop(&mut terminal, &mut app, &mut live_rx).await;

    let _ = restore_terminal();
    run_res
}

fn restore_terminal() -> Result<()> {
    disable_raw_mode()?;
    execute!(
        io::stdout(),
        LeaveAlternateScreen,
        DisableMouseCapture,
        DisableBracketedPaste
    )?;
    Ok(())
}

async fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
    live_rx: &mut Option<watch::Receiver<Session>>,
) -> Result<()> {
    loop {
        terminal.draw(|f| ui::draw(f, app))?;

        if app.should_quit {
            break;
        }

        // Check for live session updates (non-blocking)
        if let Some(rx) = live_rx.as_mut()
            && app.editor.is_none()
            && rx.has_changed().unwrap_or(false)
        {
            let latest = rx.borrow_and_update().clone();
            app.apply_live_update(latest);
        }

        // Poll terminal input cleanly (50ms tick keeps UI crisp & live updates immediate)
        if event::poll(Duration::from_millis(50))? {
            let mut processed = 0usize;
            loop {
                match event::read()? {
                    Event::Key(key) if key.kind == KeyEventKind::Press => {
                        handle_key(app, key);
                    }
                    Event::Paste(text) => {
                        if let Some(editor) = app.editor.as_mut() {
                            editor.insert(&text.replace("\r\n", "\n").replace('\r', "\n"));
                        } else if app.search_input_active {
                            app.inspector_search.push_str(&text);
                            app.inspector_selected = 0;
                        }
                    }
                    Event::Mouse(mouse) => {
                        handle_mouse(app, mouse);
                    }
                    Event::Resize(_, _) => {}
                    _ => {}
                }
                processed += 1;
                // Drain burst mouse-move/scroll events so hover & scrolling stay zero-lag
                if processed >= 24 || !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }
    }
    Ok(())
}

pub fn handle_mouse(app: &mut App, mouse: MouseEvent) {
    if app.editor.is_some() {
        return;
    }
    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            app.handle_mouse_click(mouse.column, mouse.row);
        }
        MouseEventKind::Down(MouseButton::Right) => {
            // Right-click closes modals or collapses current tree node
            if app.show_help || app.show_session_picker {
                app.show_help = false;
                app.show_session_picker = false;
            } else if app.tab == ActiveTab::Tree {
                app.tree_collapse_current();
            }
        }
        MouseEventKind::ScrollDown => {
            app.handle_mouse_scroll(mouse.column, mouse.row, true);
        }
        MouseEventKind::ScrollUp => {
            app.handle_mouse_scroll(mouse.column, mouse.row, false);
        }
        MouseEventKind::Moved => {
            app.mouse_pos = Some((mouse.column, mouse.row));
        }
        _ => {}
    }
}

fn handle_key(app: &mut App, key: KeyEvent) {
    // Ctrl-C always exits cleanly
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        app.should_quit = true;
        return;
    }

    if app.editor.is_some() {
        app.editor_key(key);
        return;
    }

    // Active search text input mode inside Inspector
    if app.search_input_active {
        match key.code {
            KeyCode::Esc => {
                app.search_input_active = false;
            }
            KeyCode::Enter => {
                app.search_input_active = false;
                app.inspector_selected = 0;
                app.inspector_scroll = 0;
            }
            KeyCode::Backspace => {
                app.inspector_search.pop();
                app.inspector_selected = 0;
            }
            KeyCode::Char(c) => {
                app.inspector_search.push(c);
                app.inspector_selected = 0;
            }
            _ => {}
        }
        return;
    }

    // Help modal intercepts Esc / ? / q
    if app.show_help {
        if matches!(
            key.code,
            KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q') | KeyCode::Enter
        ) {
            app.show_help = false;
        }
        return;
    }

    // Session switcher modal
    if app.show_session_picker {
        match key.code {
            KeyCode::Esc | KeyCode::Char('s') => app.show_session_picker = false,
            KeyCode::Char('q') => app.should_quit = true,
            KeyCode::Char('j') | KeyCode::Down => app.move_down(),
            KeyCode::Char('k') | KeyCode::Up => app.move_up(),
            KeyCode::Enter => app.activate_selected(),
            _ => {}
        }
        return;
    }

    app.status_message = None;

    match key.code {
        KeyCode::Char('q') => app.should_quit = true,
        KeyCode::Char('?') => app.show_help = true,
        KeyCode::Char('s') => app.open_session_picker(),
        KeyCode::Char('1') => app.tab = ActiveTab::Overview,
        KeyCode::Char('2') => app.tab = ActiveTab::Tree,
        KeyCode::Char('3') => app.tab = ActiveTab::Timeline,
        KeyCode::Char('4') => app.tab = ActiveTab::Inspector,
        KeyCode::Char('5') => app.tab = ActiveTab::LintDiff,
        KeyCode::Tab => app.tab = app.tab.next(),
        KeyCode::BackTab => app.tab = app.tab.prev(),

        KeyCode::Char('[') => app.prev_turn(),
        KeyCode::Char(']') => app.next_turn(),

        KeyCode::Char('j') | KeyCode::Down => app.move_down(),
        KeyCode::Char('k') | KeyCode::Up => app.move_up(),
        KeyCode::Enter | KeyCode::Char(' ') => app.activate_selected(),
        KeyCode::Char('l') | KeyCode::Right => app.tree_expand_current(),
        KeyCode::Char('h') | KeyCode::Left => app.tree_collapse_current(),

        // Overview panel controls
        KeyCode::Char('p') if app.tab == ActiveTab::Overview => {
            app.overview_focus = app.overview_focus.next();
        }
        KeyCode::Char('w') if app.tab == ActiveTab::Overview => {
            app.overview_show_waffle = !app.overview_show_waffle;
        }
        KeyCode::Char('o') if app.tab == ActiveTab::Overview => {
            app.overview_heavy_sort_size = !app.overview_heavy_sort_size;
            app.overview_heavy_selected = 0;
        }

        // Tree expand/collapse all shortcuts
        KeyCode::Char('+') if app.tab == ActiveTab::Tree => app.tree_expand_all(),
        KeyCode::Char('-') if app.tab == ActiveTab::Tree => app.tree_collapse_all(),

        // Inspector controls
        KeyCode::Char('e') if app.tab == ActiveTab::Inspector => app.open_editor(false),
        KeyCode::Char('x') if app.tab == ActiveTab::Inspector => app.open_editor(true),
        KeyCode::Char('/') if app.tab == ActiveTab::Inspector => {
            app.search_input_active = true;
        }
        KeyCode::Esc if app.tab == ActiveTab::Inspector && !app.inspector_search.is_empty() => {
            app.inspector_search.clear();
            app.inspector_selected = 0;
        }
        KeyCode::Char('f') if app.tab == ActiveTab::Inspector => {
            app.inspector_filter = app.inspector_filter.next();
            app.inspector_selected = 0;
            app.inspector_scroll = 0;
        }
        KeyCode::Char('o') if app.tab == ActiveTab::Inspector => {
            app.inspector_sort_by_size = !app.inspector_sort_by_size;
            app.inspector_selected = 0;
        }
        KeyCode::Char('J') | KeyCode::PageDown if app.tab == ActiveTab::Inspector => {
            app.inspector_scroll = app.inspector_scroll.saturating_add(6);
        }
        KeyCode::Char('K') | KeyCode::PageUp if app.tab == ActiveTab::Inspector => {
            app.inspector_scroll = app.inspector_scroll.saturating_sub(6);
        }

        // Lint & Diff controls
        KeyCode::Char('d') if app.tab == ActiveTab::LintDiff => {
            app.lint_diff_focus = match app.lint_diff_focus {
                LintDiffFocus::Lint => LintDiffFocus::Diff,
                LintDiffFocus::Diff => LintDiffFocus::Lint,
            };
        }
        KeyCode::Char('<') if app.tab == ActiveTab::LintDiff => {
            app.diff_from_turn_idx = app.diff_from_turn_idx.saturating_sub(1);
            app.diff_selected = 0;
        }
        KeyCode::Char('>') if app.tab == ActiveTab::LintDiff => {
            if app.diff_from_turn_idx + 1 < app.session.turns.len() {
                app.diff_from_turn_idx += 1;
                app.diff_selected = 0;
            }
        }

        // Live auto-follow toggle
        KeyCode::Char('F') => {
            app.auto_follow = !app.auto_follow;
            app.status_message = Some(if app.auto_follow {
                "Auto-follow enabled".to_string()
            } else {
                "Auto-follow paused".to_string()
            });
        }
        _ => {}
    }
}
