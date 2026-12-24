pub mod app;
mod background;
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
mod widgets;

pub use loading::LoadOptions;

use crate::model::Session;
use crate::proxy_edits::ProxyEdits;
use crate::tui::app::{App, InspectorFilter, Motion};
use crate::tui::background::{LiveFeed, Signal, Waker};
use crate::tui::library::{Library, LibraryConfig};
use crate::tui::terminal::Screen;
use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Instant;
use tokio::sync::watch;

/// What the TUI starts with.
#[derive(Default)]
pub struct Launch {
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
    let view = |app: &App| (app.place, app.next.view());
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
        app.block_search_changed();
        app.mark_dirty();
    } else if app.next.home.typing && app.loading.is_none() {
        app.next.home.search.insert(text);
        app.session_search_changed();
        app.mark_dirty();
    } else if app.next.lives.typing && app.loading.is_none() {
        app.next.lives.search.insert(text);
        app.life_search_changed();
        app.mark_dirty();
    }
}

pub fn handle_mouse(app: &mut App, mouse: MouseEvent) {
    if app.editor.is_some() {
        return;
    }
    next::mouse::handle(app, mouse);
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
            KeyCode::Enter | KeyCode::Char(' ') => app.apply_picked_filter(),
            _ => {
                let shortcut = InspectorFilter::ALL
                    .into_iter()
                    .find(|f| !ctrl && key.code == KeyCode::Char(f.key()));
                if let Some(filter) = shortcut {
                    app.apply_filter(filter);
                } else if let Some(motion) = motion_for(key) {
                    app.move_filter(motion);
                } else {
                    return false;
                }
            }
        }
        return true;
    }

    next::keys::press(app, key)
}

fn rescan(app: &mut App) {
    app.library.refresh(&app.waker);
    app.notify("Looking for new sessions");
}
