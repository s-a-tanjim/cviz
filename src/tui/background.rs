//! Work done off the UI thread: loading session files, watching them, preparing live updates.
//!
//! The UI thread sleeps until something is sent to it. Background work therefore announces
//! its results through a [`Waker`]; nothing here is polled on a timer.

use crate::model::Session;
use crate::parsers::{InputFormat, parse_file};
use crate::tui::derived::SessionFacts;
use crate::watcher::watch_file;
use crossterm::event::Event;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::watch;

pub const SPINNER_TICK: Duration = Duration::from_millis(100);
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// What ends the event loop's sleep.
pub enum Signal {
    Input(Event),
    /// Reading terminal input failed for good.
    InputLost(std::io::Error),
    /// The process was told to end by the signal with this number.
    #[cfg_attr(not(unix), allow(dead_code))]
    Killed(i32),
    /// Background work has a result; `App::poll_background` picks it up.
    Background,
}

/// Wakes the event loop. The default one does nothing, for tests that poll by hand.
#[derive(Clone, Default)]
pub struct Waker(Option<Sender<Signal>>);

impl Waker {
    pub fn new(signals: Sender<Signal>) -> Self {
        Self(Some(signals))
    }

    pub fn wake(&self) {
        if let Some(signals) = &self.0 {
            let _ = signals.send(Signal::Background);
        }
    }
}

/// Size and modification time: differs whenever a file was written in between.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    pub len: u64,
    modified: Option<SystemTime>,
}

impl FileStamp {
    pub fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        Some(Self {
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }
}

/// A session plus the expensive facts about it, computed together on a worker thread.
pub struct LoadedSession {
    pub session: Arc<Session>,
    pub facts: SessionFacts,
    /// State of the file just before it was read.
    pub stamp: Option<FileStamp>,
}

impl From<Session> for LoadedSession {
    fn from(session: Session) -> Self {
        Self {
            facts: SessionFacts::compute(&session),
            session: Arc::new(session),
            stamp: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LoadRequest {
    pub path: PathBuf,
    /// How to call the session in messages.
    pub label: String,
    pub format: InputFormat,
    /// Replaces the context window size found by the parser.
    pub limit: Option<usize>,
    /// Pause before reading, to space out reloads of a file that keeps changing.
    pub delay: Duration,
}

/// A session file being parsed. Dropping the job cancels it: a worker that already started
/// parsing finishes, finds nobody listening, and discards its result.
pub struct LoadJob {
    pub path: PathBuf,
    pub label: String,
    started: Instant,
    cancelled: Arc<AtomicBool>,
    rx: Receiver<Result<LoadedSession, String>>,
}

impl LoadJob {
    pub fn spawn(request: LoadRequest, waker: Waker) -> Self {
        let (tx, rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let job = Self {
            path: request.path.clone(),
            label: request.label.clone(),
            started: Instant::now(),
            cancelled: Arc::clone(&cancelled),
            rx,
        };
        std::thread::spawn(move || {
            std::thread::sleep(request.delay);
            if cancelled.load(Ordering::Relaxed) {
                return;
            }
            let loaded = catch_unwind(AssertUnwindSafe(|| load(&request)))
                .unwrap_or_else(|_| Err("the parser crashed on this file".to_string()));
            let _ = tx.send(loaded);
            waker.wake();
        });
        job
    }

    /// The outcome, once there is one.
    pub fn poll(&self) -> Option<Result<LoadedSession, String>> {
        match self.rx.try_recv() {
            Ok(outcome) => Some(outcome),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("the loader stopped early".to_string())),
        }
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// Animation step; the overlay only needs repainting when this changes.
    pub fn frame(&self) -> u128 {
        self.elapsed().as_millis() / SPINNER_TICK.as_millis()
    }

    pub fn spinner(&self) -> &'static str {
        SPINNER[(self.frame() % SPINNER.len() as u128) as usize]
    }
}

impl Drop for LoadJob {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

fn load(request: &LoadRequest) -> Result<LoadedSession, String> {
    let stamp = FileStamp::of(&request.path);
    let mut session = parse_file(&request.path, request.format).map_err(|e| {
        // Without the path, which the caller knows.
        match e.downcast_ref::<std::io::Error>() {
            Some(io) => format!("cannot be read: {io}"),
            None => format!("{e:#}"),
        }
    })?;
    if session.turns.is_empty() {
        return Err("the file contains no turns".to_string());
    }
    if let Some(limit) = request.limit {
        session.context_limit = limit;
    }
    Ok(LoadedSession {
        stamp,
        ..LoadedSession::from(session)
    })
}

/// Reports changes to a session file that is on screen.
pub struct FileFollow {
    changes: Receiver<Option<FileStamp>>,
    control: Sender<FollowMsg>,
}

enum FollowMsg {
    Changed,
    Stop,
}

impl FileFollow {
    /// Agents write several records in a row; wait for the rest of a burst.
    const DEBOUNCE: Duration = Duration::from_millis(200);

    /// `seen` is the state of the file that is already on screen.
    pub fn spawn(path: PathBuf, mut seen: Option<FileStamp>, waker: Waker) -> Self {
        let (control, messages) = mpsc::channel();
        let (tx, changes) = mpsc::channel();
        let on_change = control.clone();
        // Setting up the watcher can block for a moment on some platforms.
        std::thread::spawn(move || {
            let watcher = watch_file(&path, move || {
                let _ = on_change.send(FollowMsg::Changed);
            });
            if watcher.is_err() {
                return;
            }
            loop {
                // Checked before the first wait too: the file may have grown while it was parsed.
                let now = FileStamp::of(&path);
                if now != seen {
                    seen = now;
                    if tx.send(now).is_err() {
                        return;
                    }
                    waker.wake();
                }
                match messages.recv() {
                    Ok(FollowMsg::Changed) => std::thread::sleep(Self::DEBOUNCE),
                    Ok(FollowMsg::Stop) | Err(_) => return,
                }
                if messages.try_iter().any(|m| matches!(m, FollowMsg::Stop)) {
                    return;
                }
            }
        });
        Self { changes, control }
    }

    /// Newest state of the file since the last call, if it changed. `Some(None)`: it is gone.
    pub fn take_change(&self) -> Option<Option<FileStamp>> {
        self.changes.try_iter().last()
    }
}

impl Drop for FileFollow {
    fn drop(&mut self) {
        let _ = self.control.send(FollowMsg::Stop);
    }
}

/// Latest not-yet-shown session from the proxy.
///
/// Copying a big session out of the watch channel and analysing it takes far longer than a
/// frame, so a task does both and parks the result here.
pub struct LiveFeed(Arc<Mutex<Option<LoadedSession>>>);

impl LiveFeed {
    pub fn spawn(mut rx: watch::Receiver<Session>, waker: Waker) -> Self {
        let slot = Arc::new(Mutex::new(None));
        let shared = Arc::clone(&slot);
        tokio::spawn(async move {
            while rx.changed().await.is_ok() {
                let latest = rx.borrow_and_update().clone();
                let loaded = LoadedSession::from(latest);
                *shared.lock().unwrap_or_else(PoisonError::into_inner) = Some(loaded);
                waker.wake();
            }
        });
        Self(slot)
    }

    pub fn take(&self) -> Option<LoadedSession> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}
