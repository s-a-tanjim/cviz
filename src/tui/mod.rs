pub mod app;
mod background;
mod browser;
mod derived;
mod edit;
mod home;
mod input;
mod library;
mod listing;
mod loading;
mod next;
mod terminal;
#[cfg(test)]
mod tests;
mod text;
pub mod theme;
pub mod ui;
mod widgets;

pub use loading::LoadOptions;

use crate::model::Session;
use crate::proxy_edits::ProxyEdits;
use crate::tui::app::{ActiveTab, App, ClickAction, InspectorFilter, LintDiffFocus, Motion, Place};
use crate::tui::background::{LiveFeed, Signal, Waker};
use crate::tui::library::{Library, LibraryConfig};
use crate::tui::terminal::Screen;
use anyhow::Result;
use crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Instant;
use tokio::sync::watch;

/// Which of the two layouts to show. They share everything but drawing and keys.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Ui {
    /// Home, sessions and five views in one row of tabs
    Classic,
    /// Drill down from sessions to one session to one block
    #[default]
    Next,
}

/// What the TUI starts with.
#[derive(Default)]
pub struct Launch {
    pub ui: Ui,
    /// Session to show right away. Without one the TUI starts on Home and reads the current
    /// directory's newest session in the background.
    pub session: Option<Session>,
    /// Follow the file `session` was read from, whatever its size.
    pub watch: bool,
    /// Source of live updates to `session` (the proxy), and its name.
    pub live: Option<(watch::Receiver<Session>, String)>,
    pub options: LoadOptions,
    /// Edits applied to requests passing through the proxy.
    pub edits: Option<ProxyEdits>,
}

/// Run the interactive TUI until the user quits.
pub async fn run_tui(launch: Launch) -> Result<()> {
    let (signals, inbox) = mpsc::channel();
    let library = Library::new(LibraryConfig::detect());
    let mut app = start(launch, library, Waker::new(signals.clone()));
    forward_kill_signals(&signals)?;
    let mut screen = Screen::open()?;
    spawn_input_reader(signals);
    let result = event_loop(&mut screen, &inbox, &mut app);
    drop(screen);
    if let Ok(Some(signal)) = result {
        // As a shell reports a program that a signal ended.
        std::process::exit(128 + signal);
    }
    // Freeing a session of several gigabytes takes seconds; the process is about to end anyway.
    std::mem::forget(app);
    result.map(|_| ())
}

fn draw(f: &mut ratatui::Frame, app: &mut App) {
    match app.ui {
        Ui::Classic => ui::draw(f, app),
        Ui::Next => next::draw(f, app),
    }
}

/// Set up the app and start its background work.
fn start(launch: Launch, library: Library, waker: Waker) -> App {
    let mut app = match launch.session {
        Some(session) => {
            let file = session.source_path.as_ref().filter(|_| launch.watch);
            let file = file.and_then(|p| Some(p.file_name()?.to_string_lossy().into_owned()));
            let label = launch.live.as_ref().map(|(_, label)| label.clone());
            let label = label.or(file);
            App::new(session, label, launch.options.turn)
        }
        None => App::without_session(),
    };
    if launch.ui == Ui::Next {
        next::enable(&mut app);
    }
    app.proxy_edits = launch.edits;
    app.live_feed = launch
        .live
        .map(|(rx, _)| LiveFeed::spawn(rx, waker.clone()));
    app.library = library;
    app.waker = waker;
    app.load_options = launch.options;
    if app.has_session() {
        app.load_options.turn = None; // applied above
        app.adopt_source_file(launch.watch);
    } else {
        app.auto_open = true;
    }
    app.library.refresh(&app.waker);
    app
}

/// Forward terminal input to the event loop, so that it can wait for input and background work
/// at the same time.
fn spawn_input_reader(signals: Sender<Signal>) {
    std::thread::spawn(move || {
        loop {
            let signal = match event::read() {
                Ok(event) => Signal::Input(event),
                Err(e) => {
                    let _ = signals.send(Signal::InputLost(e));
                    return;
                }
            };
            if signals.send(signal).is_err() {
                return;
            }
        }
    });
}

/// Turn signals that would end the program into a normal exit, which restores the terminal.
#[cfg(unix)]
fn forward_kill_signals(signals: &Sender<Signal>) -> Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    for kind in [
        SignalKind::terminate(),
        SignalKind::hangup(),
        SignalKind::interrupt(),
    ] {
        let mut stream = signal(kind)?;
        let signals = signals.clone();
        tokio::spawn(async move {
            stream.recv().await;
            let _ = signals.send(Signal::Killed(kind.as_raw_value()));
        });
    }
    Ok(())
}

#[cfg(not(unix))]
fn forward_kill_signals(_: &Sender<Signal>) -> Result<()> {
    Ok(())
}

/// Returns the number of the signal that ended it, if one did.
/// Draws only when something visible changed, and otherwise sleeps until there is input, a
/// background result, or the next moment `App` asked to be woken.
fn event_loop(screen: &mut Screen, inbox: &Receiver<Signal>, app: &mut App) -> Result<Option<i32>> {
    while !app.should_quit {
        if app.take_dirty() {
            screen.draw(app)?;
        }
        let first = match app.next_wake(Instant::now()) {
            Some(timeout) => match inbox.recv_timeout(timeout) {
                Ok(signal) => Some(signal),
                Err(RecvTimeoutError::Timeout) => None,
                Err(e @ RecvTimeoutError::Disconnected) => return Err(e.into()),
            },
            None => Some(inbox.recv()?),
        };
        // Drain bursts (wheel, mouse motion, key repeat) into a single frame, but not so many
        // that a flood of input could starve drawing.
        for signal in first.into_iter().chain(inbox.try_iter().take(64)) {
            match signal {
                Signal::Input(event) => handle_event(app, event),
                Signal::Killed(signal) => return Ok(Some(signal)),
                Signal::InputLost(e) => return Err(e.into()),
                Signal::Background => {}
            }
            if app.should_quit {
                break;
            }
        }
        app.poll_background();
        app.tick(Instant::now());
    }
    Ok(None)
}

fn handle_event(app: &mut App, event: Event) {
    let view = |app: &App| (app.place, app.tab, app.next.view());
    let (before, said) = (view(app), app.status.as_ref().map(|s| s.until));
    dispatch_event(app, event);
    // A message is about the view it was shown in, unless it announces the new one.
    if view(app) != before && app.status.as_ref().map(|s| s.until) == said {
        app.status = None;
    }
}

fn dispatch_event(app: &mut App, event: Event) {
    match event {
        Event::Key(key) if key.kind == KeyEventKind::Press => handle_key(app, key),
        Event::Paste(text) => handle_paste(app, &text),
        Event::Mouse(mouse) => handle_mouse(app, mouse),
        Event::Resize(_, _) => app.mark_dirty(),
        _ => {}
    }
}

fn handle_paste(app: &mut App, text: &str) {
    if let Some(editor) = app.editor.as_mut() {
        editor.insert(&text.replace("\r\n", "\n").replace('\r', "\n"));
        app.mark_dirty();
    } else if app.search_input_active && app.loading.is_none() {
        app.inspector_search.insert(text);
        app.search_changed();
        app.mark_dirty();
    } else if app.next.home.typing && app.loading.is_none() {
        app.next.home.search.insert(text);
        app.session_search_changed();
        app.mark_dirty();
    } else if app.next.lives.typing && app.loading.is_none() {
        app.next.lives.search.insert(text);
        app.life_search_changed();
        app.mark_dirty();
    } else if app.browser.typing && app.loading.is_none() {
        app.browser.search.insert(text);
        app.browser_search_changed();
        app.mark_dirty();
    }
}

pub fn handle_mouse(app: &mut App, mouse: MouseEvent) {
    if app.editor.is_some() {
        return;
    }
    if app.ui == Ui::Next {
        next::mouse::handle(app, mouse);
        return;
    }
    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            app.handle_mouse_click(mouse.column, mouse.row);
        }
        MouseEventKind::Down(MouseButton::Right) => {
            // Right-click closes modals or collapses current tree node
            if app.show_help || app.filter_picker.is_some() || app.browser.agent_picker.is_some() {
                app.close_modal();
            } else if app.place == Place::Sessions {
                app.fold_group(true);
            } else {
                app.tree_collapse_current();
            }
            app.mark_dirty();
        }
        MouseEventKind::ScrollDown => {
            app.handle_mouse_scroll(mouse.column, mouse.row, true);
        }
        MouseEventKind::ScrollUp => {
            app.handle_mouse_scroll(mouse.column, mouse.row, false);
        }
        MouseEventKind::Moved => app.handle_mouse_move(mouse.column, mouse.row),
        _ => {}
    }
}

fn handle_key(app: &mut App, key: KeyEvent) {
    if dispatch_key(app, key) {
        app.mark_dirty();
    }
}

/// Keys that move through a list or text pane, shared by every view.
fn motion_for(key: KeyEvent) -> Option<Motion> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    Some(match key.code {
        KeyCode::Char('d') if ctrl => Motion::HalfPage(1),
        KeyCode::Char('u') if ctrl => Motion::HalfPage(-1),
        KeyCode::Char('f') if ctrl => Motion::Page(1),
        KeyCode::Char('b') if ctrl => Motion::Page(-1),
        KeyCode::Char(_) if ctrl => return None,
        KeyCode::Char('j') | KeyCode::Down => Motion::By(1),
        KeyCode::Char('k') | KeyCode::Up => Motion::By(-1),
        KeyCode::PageDown => Motion::Page(1),
        KeyCode::PageUp => Motion::Page(-1),
        KeyCode::Home | KeyCode::Char('g') => Motion::Top,
        KeyCode::End | KeyCode::Char('G') => Motion::Bottom,
        _ => return None,
    })
}

/// In the Inspector j/k, arrows, Home/End and Ctrl-f/Ctrl-b walk the block list; every
/// other motion scrolls the preview next to it.
fn preview_motion(key: KeyEvent) -> Option<Motion> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char('J') => Some(Motion::By(6)),
        KeyCode::Char('K') => Some(Motion::By(-6)),
        KeyCode::Char(' ') => Some(Motion::Page(1)),
        KeyCode::PageUp | KeyCode::PageDown | KeyCode::Char('g' | 'G') => motion_for(key),
        KeyCode::Char('d' | 'u') if ctrl => motion_for(key),
        _ => None,
    }
}

/// Apply a key press. Returns whether anything was bound to it.
fn dispatch_key(app: &mut App, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    // Ctrl-C always exits cleanly
    if ctrl && key.code == KeyCode::Char('c') {
        app.should_quit = true;
        return true;
    }

    if app.editor.is_some() {
        app.editor_key(key);
        return true;
    }

    if app.loading.is_some() {
        match key.code {
            KeyCode::Esc => app.cancel_loading(),
            KeyCode::Char('q') => app.should_quit = true,
            _ => return false,
        }
        return true;
    }

    if app.show_help {
        match key.code {
            KeyCode::Esc | KeyCode::Char('?' | 'q') | KeyCode::Enter => app.toggle_help(),
            // The draw pass clamps to the real end and page size is roughly a screen half.
            _ => match motion_for(key) {
                Some(motion) => app.help_scroll = motion.apply(app.help_scroll, 10, 100),
                None => return false,
            },
        }
        return true;
    }

    if app.filter_picker.is_some() {
        match key.code {
            KeyCode::Esc | KeyCode::Char('f' | 'q') if !ctrl => app.filter_picker = None,
            KeyCode::Enter | KeyCode::Char(' ') => app.activate_selected(),
            _ => {
                let shortcut = InspectorFilter::ALL
                    .into_iter()
                    .find(|f| !ctrl && key.code == KeyCode::Char(f.key()));
                if let Some(filter) = shortcut {
                    app.apply_filter(filter);
                } else if let Some(motion) = motion_for(key) {
                    app.navigate(motion);
                } else {
                    return false;
                }
            }
        }
        return true;
    }

    if app.ui == Ui::Next {
        return next::keys::press(app, key);
    }

    if app.browser.agent_picker.is_some() {
        match key.code {
            KeyCode::Esc | KeyCode::Char('f' | 'q') if !ctrl => app.browser.agent_picker = None,
            KeyCode::Enter | KeyCode::Char(' ') => app.activate_selected(),
            KeyCode::Char(c)
                if !ctrl
                    && let Some(choice) = app
                        .agent_choices()
                        .iter()
                        .position(|(agent, _)| browser::agent_key(*agent) == c) =>
            {
                app.apply_agent_choice(choice);
            }
            _ => match motion_for(key) {
                Some(motion) => app.navigate(motion),
                None => return false,
            },
        }
        return true;
    }

    if app.browser.typing {
        match key.code {
            KeyCode::Esc | KeyCode::Enter => app.browser.typing = false,
            KeyCode::Down => app.navigate(Motion::By(1)),
            KeyCode::Up => app.navigate(Motion::By(-1)),
            KeyCode::Char('n') if ctrl => app.navigate(Motion::By(1)),
            KeyCode::Char('p') if ctrl => app.navigate(Motion::By(-1)),
            KeyCode::PageDown => app.navigate(Motion::Page(1)),
            KeyCode::PageUp => app.navigate(Motion::Page(-1)),
            _ => {
                if app.browser.search.handle_key(key) {
                    app.browser_search_changed();
                }
            }
        }
        return true;
    }

    // Active search text input mode inside Inspector
    if app.search_input_active {
        match key.code {
            KeyCode::Esc | KeyCode::Enter => app.search_input_active = false,
            KeyCode::Down => app.navigate(Motion::By(1)),
            KeyCode::Up => app.navigate(Motion::By(-1)),
            KeyCode::Char('n') if ctrl => app.navigate(Motion::By(1)),
            KeyCode::Char('p') if ctrl => app.navigate(Motion::By(-1)),
            KeyCode::PageDown => app.scroll_preview(Motion::Page(1)),
            KeyCode::PageUp => app.scroll_preview(Motion::Page(-1)),
            _ => {
                if app.inspector_search.handle_key(key) {
                    app.search_changed();
                }
            }
        }
        return true;
    }

    // The same everywhere
    if !ctrl {
        match key.code {
            KeyCode::Char('q') => app.should_quit = true,
            KeyCode::Char('?') => app.toggle_help(),
            KeyCode::Char('0') => app.go_home(),
            KeyCode::Char('s') => app.go_sessions(),
            KeyCode::Char('F') if app.parked_live.is_some() => app.return_to_live(),
            KeyCode::Char(c @ '1'..='5') => {
                app.switch_tab(ActiveTab::ALL[c as usize - '1' as usize]);
            }
            _ => return dispatch_place_key(app, key),
        }
        return true;
    }
    dispatch_place_key(app, key)
}

/// Keys whose meaning depends on where the user is.
fn dispatch_place_key(app: &mut App, key: KeyEvent) -> bool {
    match app.place {
        Place::Home => home_key(app, key),
        Place::Sessions => browser_key(app, key),
        Place::Session if app.session.turns.is_empty() => match key.code {
            KeyCode::Char('d') if !app.has_session() => {
                app.open_demo();
                true
            }
            KeyCode::Esc | KeyCode::Backspace => app.go_back(),
            _ => false,
        },
        Place::Session => session_key(app, key),
    }
}

fn home_key(app: &mut App, key: KeyEvent) -> bool {
    if let Some(motion) = motion_for(key) {
        app.navigate(motion);
        return true;
    }
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return false;
    }
    match key.code {
        KeyCode::Enter | KeyCode::Char(' ') => app.activate_selected(),
        KeyCode::Tab => app.cycle_home_focus(true),
        KeyCode::BackTab => app.cycle_home_focus(false),
        KeyCode::Left | KeyCode::Char('h') => app.move_day_cursor(false),
        KeyCode::Right | KeyCode::Char('l') => app.move_day_cursor(true),
        KeyCode::Char('a') => app.set_usage_here(!app.usage_here()),
        KeyCode::Char('r') => app.set_usage_range(app.home.range + 1),
        KeyCode::Char('c') => app.toggle_usage_metric(),
        KeyCode::Char('p') => app.toggle_home_lists(),
        KeyCode::Char('t') => app.toggle_empty_here(),
        KeyCode::Char('d') => app.open_demo(),
        KeyCode::Char('R') => rescan(app),
        KeyCode::Esc if app.home.day_cursor.is_some() => app.home.day_cursor = None,
        _ => return false,
    }
    true
}

fn browser_key(app: &mut App, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    // `g` groups here; Home still goes to the top.
    if !(key.code == KeyCode::Char('g') && !ctrl)
        && let Some(motion) = motion_for(key)
    {
        app.navigate(motion);
        return true;
    }
    if ctrl {
        return false;
    }
    match key.code {
        KeyCode::Enter | KeyCode::Char(' ') => app.activate_selected(),
        KeyCode::Char('/') => app.browser.typing = true,
        KeyCode::Char('a') => app.cycle_browser_scope(),
        KeyCode::Char('o') => app.cycle_browser_sort(),
        KeyCode::Char('g') => app.toggle_browser_grouping(),
        KeyCode::Char('f') => app.open_agent_picker(),
        KeyCode::Char('t') => app.toggle_browser_hidden(),
        KeyCode::Left | KeyCode::Char('h') => app.fold_group(true),
        KeyCode::Right | KeyCode::Char('l') => app.fold_group(false),
        KeyCode::Char('-') => app.fold_all_groups(true),
        KeyCode::Char('+') => app.fold_all_groups(false),
        KeyCode::Char('R') => rescan(app),
        KeyCode::Esc if !app.browser.search.is_empty() => app.clear_browser_search(),
        KeyCode::Esc | KeyCode::Backspace => return app.go_back(),
        _ => return false,
    }
    true
}

fn rescan(app: &mut App) {
    app.library.refresh(&app.waker);
    app.notify("Looking for new sessions");
}

/// Keys of the five views.
fn session_key(app: &mut App, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if app.tab == ActiveTab::Inspector
        && let Some(motion) = preview_motion(key)
    {
        app.scroll_preview(motion);
        return true;
    }
    if let Some(motion) = motion_for(key) {
        app.navigate(motion);
        return true;
    }
    if ctrl {
        return false;
    }

    match key.code {
        KeyCode::Tab => app.switch_tab(app.tab.next()),
        KeyCode::BackTab => app.switch_tab(app.tab.prev()),

        KeyCode::Char('[') => app.prev_turn(),
        KeyCode::Char(']') => app.next_turn(),

        KeyCode::Enter | KeyCode::Char(' ') => app.activate_selected(),
        KeyCode::Char('l') | KeyCode::Right => app.tree_expand_current(),
        KeyCode::Char('h') | KeyCode::Left => app.tree_collapse_current(),

        // Overview panel controls
        KeyCode::Char('p') if app.tab == ActiveTab::Overview => {
            app.overview_focus = app.overview_focus.next();
        }
        KeyCode::Char('w') if app.tab == ActiveTab::Overview => {
            app.perform_click_action(ClickAction::OverviewToggleWaffle);
        }
        KeyCode::Char('o') if app.tab == ActiveTab::Overview => {
            app.perform_click_action(ClickAction::OverviewToggleSort);
        }

        // Tree expand/collapse all shortcuts
        KeyCode::Char('+') if app.tab == ActiveTab::Tree => app.tree_expand_all(),
        KeyCode::Char('-') if app.tab == ActiveTab::Tree => app.tree_collapse_all(),

        KeyCode::Char('d') if app.tab == ActiveTab::Timeline => {
            app.open_turn_in(ActiveTab::LintDiff);
        }

        // Inspector controls
        KeyCode::Char('e') if app.tab == ActiveTab::Inspector => app.open_editor(false),
        KeyCode::Char('x') if app.tab == ActiveTab::Inspector => app.open_editor(true),
        KeyCode::Char('/') if app.tab == ActiveTab::Inspector => app.focus_search(),
        KeyCode::Char('n') if app.tab == ActiveTab::Inspector => app.step_match(true),
        KeyCode::Char('N') if app.tab == ActiveTab::Inspector => app.step_match(false),
        KeyCode::Char('f') if app.tab == ActiveTab::Inspector => app.open_filter_picker(),
        KeyCode::Char('o') if app.tab == ActiveTab::Inspector => app.toggle_inspector_sort(),
        KeyCode::Esc if app.tab == ActiveTab::Inspector && !app.inspector_search.is_empty() => {
            app.clear_search();
        }
        KeyCode::Esc | KeyCode::Backspace => return app.go_back(),

        // Lint & Diff controls
        KeyCode::Char('d') if app.tab == ActiveTab::LintDiff => {
            app.lint_diff_focus = match app.lint_diff_focus {
                LintDiffFocus::Lint => LintDiffFocus::Diff,
                LintDiffFocus::Diff => LintDiffFocus::Lint,
            };
        }
        KeyCode::Char('<') if app.tab == ActiveTab::LintDiff => app.shift_diff_base(false),
        KeyCode::Char('>') if app.tab == ActiveTab::LintDiff => app.shift_diff_base(true),

        KeyCode::Char('r') => app.reload(),
        KeyCode::Char('F') => app.toggle_follow(),
        _ => return false,
    }
    true
}
