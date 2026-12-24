//! Opening sessions, and keeping the open one up to date with its source.

use crate::demo::build_demo_session;
use crate::parsers::InputFormat;
use crate::tui::app::{ActiveTab, App, InspectorFilter, Place, StatusKind};
use crate::tui::background::{
    FileFollow, FileStamp, LiveFeed, LoadJob, LoadRequest, LoadedSession,
};
use crate::tui::library::{LARGE_SESSION, opening_cost};
use crate::tui::text::clip_path;
use crate::usage::project::display_path;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Larger files are only reloaded on request: parsing them takes seconds.
pub const FOLLOW_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// Options from the command line that apply to background loads.
#[derive(Debug, Clone, Copy, Default)]
pub struct LoadOptions {
    /// Context window size to use instead of the detected one.
    pub limit: Option<usize>,
    /// 1-based turn to show first, for the session loaded at launch.
    pub turn: Option<usize>,
    /// Format of the file given on the command line.
    pub format: InputFormat,
}

/// The open session's file on disk.
pub struct SourceFile {
    path: PathBuf,
    format: InputFormat,
    /// Reports changes; only files opened from Home or Sessions are watched.
    watch: Option<FileFollow>,
    /// State of the file when the session on screen was read.
    shown: Option<FileStamp>,
    /// State of the file now, if it is newer than what is on screen.
    newer: Option<FileStamp>,
    /// Why the file can't be shown as it is now, so that the session on screen is all there is.
    trouble: Option<&'static str>,
    /// Followed because the user asked for it, whatever its size.
    watch_mode: bool,
    reload: Option<Reload>,
    last_reload_took: Duration,
}

struct Reload {
    job: LoadJob,
    /// Asked for by the user, so it may replace in-memory edits.
    requested: bool,
}

/// The proxy or `watch` session, set aside while another one is on screen.
pub struct ParkedLive {
    pub label: String,
    session: LoadedSession,
    /// The file `watch` follows.
    file: Option<SourceFile>,
}

impl App {
    // ── Opening ──────────────────────────────────────────────────────────────

    fn load_request(&self, path: PathBuf, label: String) -> LoadRequest {
        LoadRequest {
            path,
            label,
            format: InputFormat::Auto,
            limit: self.load_options.limit,
            delay: Duration::ZERO,
        }
    }

    /// Parse `path` on a worker thread behind a cancellable overlay, then switch to it.
    /// Replaces any load already in progress.
    pub fn start_loading(&mut self, path: PathBuf, label: impl Into<String>) {
        let request = self.load_request(path, label.into());
        self.loading = Some(LoadJob::spawn(request, self.waker.clone()));
        self.stop_preloading();
        self.mark_dirty();
    }

    /// Parse `path` in the background and leave the user where they are.
    pub fn preload(&mut self, path: PathBuf) {
        let label = path.display().to_string();
        let request = self.load_request(path, label);
        self.preload = Some(LoadJob::spawn(request, self.waker.clone()));
        self.mark_dirty();
    }

    /// The user picked a session, so the newest one of this directory is off the table.
    fn stop_preloading(&mut self) {
        self.preload = None;
        self.auto_open = false;
    }

    /// Whether this directory's newest session is about to be opened.
    pub fn awaits_session(&self) -> bool {
        self.preload.is_some() || self.auto_open
    }

    pub fn is_preloading(&self, path: &Path) -> bool {
        self.preload.as_ref().is_some_and(|job| job.path == path)
    }

    /// Title of the open session. The index knows titles that agents stored or users chose, and
    /// using them everywhere makes the session recognisable from the lists.
    pub fn session_title(&self) -> &str {
        let path = self.session.source_path.as_deref();
        path.and_then(|p| self.library.find(p))
            .map_or(&self.session.title, |s| &s.title)
    }

    /// Whether the session in memory is the one stored at `path`.
    pub fn is_open(&self, path: &Path) -> bool {
        self.has_session() && self.session.source_path.as_deref() == Some(path)
    }

    /// Open a session from Home or the browser: at once if it is in memory already.
    pub fn open_summary(&mut self, path: &Path) {
        let found = self.library.find(path);
        let size = found.map_or(0, |s| s.size_bytes);
        let title = found.map(|s| s.title.clone());
        let ready = self.is_open(path) || self.is_preloading(path);
        let warned = self.warned_about.take();
        if size > LARGE_SESSION && !ready && warned.as_deref() != Some(path) {
            self.warned_about = Some(path.to_path_buf());
            self.notify(format!("Enter again to open: {}", opening_cost(size)));
            return;
        }
        let title = title.unwrap_or_else(|| path.display().to_string());
        if self.is_open(path) {
            self.show_session();
        } else if self.is_preloading(path)
            && let Some(mut job) = self.preload.take()
        {
            job.label = title;
            self.loading = Some(job);
            self.stop_preloading();
        } else {
            self.start_loading(path.to_path_buf(), title);
        }
    }

    pub fn open_demo(&mut self) {
        self.stop_preloading();
        self.install_session(build_demo_session().into());
        self.show_session();
        self.notify("Opened the built-in demo session");
    }

    /// Go to the Overview of the session in memory; Esc leads back here.
    pub(super) fn show_session(&mut self) {
        self.switch_tab(ActiveTab::Overview);
        self.next.session_shown();
    }

    pub fn cancel_loading(&mut self) {
        if self.loading.take().is_some() {
            self.notify("Loading cancelled");
        }
    }

    /// Show a different session from its last turn, with fresh filters and selections.
    pub fn install_session(&mut self, loaded: LoadedSession) {
        self.park_live();
        let stamp = loaded.stamp;
        self.replace_session(loaded);
        self.session_open = true;
        self.edited_turns.clear();
        self.forget_jumps();
        self.next.session_replaced();
        self.inspector_filter = InspectorFilter::All;
        self.inspector_search.clear();
        self.search_input_active = false;
        self.filter_picker = None;
        self.active_turn_idx = 0;
        self.timeline_selected = 0;
        self.set_turn(usize::MAX);

        self.auto_follow = stamp.is_none_or(|s| s.len <= FOLLOW_MAX_BYTES);
        self.source_file = self.session.source_path.clone().map(|path| SourceFile {
            watch: Some(FileFollow::spawn(path.clone(), stamp, self.waker.clone())),
            path,
            format: InputFormat::Auto,
            shown: stamp,
            newer: None,
            trouble: None,
            watch_mode: false,
            reload: None,
            last_reload_took: Duration::ZERO,
        });
    }

    /// Remember the file of a session that was parsed before the TUI started. It can be
    /// reloaded on request, but changes only show up by themselves in `watch_mode`.
    pub(super) fn adopt_source_file(&mut self, watch_mode: bool) {
        let path = self.session.source_path.clone();
        self.source_file = path
            .filter(|_| self.live_label.is_none() || watch_mode)
            .map(|path| SourceFile {
                // The file may have grown since it was read, so its state is unknown.
                watch: watch_mode
                    .then(|| FileFollow::spawn(path.clone(), None, self.waker.clone())),
                path,
                format: self.load_options.format,
                shown: None,
                newer: None,
                trouble: None,
                watch_mode,
                reload: None,
                last_reload_took: Duration::ZERO,
            });
    }

    // ── Background results ───────────────────────────────────────────────────

    /// Pick up finished background work: index updates, session loads, live updates.
    pub fn poll_background(&mut self) {
        if self.library.poll() {
            self.mark_dirty();
            self.preload_newest_here();
        }
        if let Some(outcome) = self.loading.as_ref().and_then(LoadJob::poll)
            && let Some(job) = self.loading.take()
        {
            self.finish_load(outcome, &job, true);
        }
        if let Some(outcome) = self.preload.as_ref().and_then(LoadJob::poll)
            && let Some(job) = self.preload.take()
        {
            self.finish_load(outcome, &job, false);
        }
        self.poll_live_feed();
        self.poll_source_file();
    }

    fn finish_load(&mut self, outcome: Result<LoadedSession, String>, job: &LoadJob, show: bool) {
        match outcome {
            Ok(loaded) => {
                let turns = loaded.session.turns.len();
                self.install_session(loaded);
                // `--turn` names a turn of the session that was asked for at launch.
                if let Some(turn) = self.load_options.turn.take() {
                    self.set_turn(turn.saturating_sub(1));
                }
                if show {
                    self.show_session();
                    self.notify(format!(
                        "Loaded {turns} turn{}",
                        if turns == 1 { "" } else { "s" }
                    ));
                }
                self.mark_dirty();
            }
            Err(e) => {
                let e = format!("{e} · {}", clip_path(&display_path(&job.path), 36));
                self.library.mark_unreadable(job.path.clone());
                if show {
                    self.notify_error(e);
                } else {
                    // Only worth a message if there is no older session to show instead.
                    self.preload_error = Some(e);
                    self.preload_newest_here();
                }
                self.mark_dirty();
            }
        }
    }

    // ── Proxy and `watch` sessions ───────────────────────────────────────────

    fn poll_live_feed(&mut self) {
        // An open editor holds indices into the current session, so updates wait for it.
        if self.editor.is_some() {
            return;
        }
        let Some(update) = self.live_feed.as_ref().and_then(LiveFeed::take) else {
            return;
        };
        match &mut self.parked_live {
            Some(parked) => parked.session = update,
            None => self.apply_live_update(update),
        }
    }

    fn park_live(&mut self) {
        if let Some(label) = self.live_label.take() {
            self.parked_live = Some(ParkedLive {
                label,
                session: self.current_as_loaded(),
                file: self.source_file.take(),
            });
        }
    }

    /// Return from another session to the proxy or `watch` session.
    pub fn return_to_live(&mut self) {
        if let Some(ParkedLive {
            label,
            session,
            file,
        }) = self.parked_live.take()
        {
            self.install_session(session);
            self.source_file = file;
            self.live_label = Some(label);
            self.auto_follow = true;
            self.show_session();
        }
    }

    // ── Following the file on disk ───────────────────────────────────────────

    /// Whether new turns appear by themselves while follow is on.
    pub fn is_live(&self) -> bool {
        self.live_label.is_some() || self.source_file.as_ref().is_some_and(|f| f.watch.is_some())
    }

    /// Whether the file has content that is not on screen and won't be without a key press.
    pub fn has_unseen_changes(&self) -> bool {
        self.source_file
            .as_ref()
            .is_some_and(|f| f.newer.is_some() && f.reload.is_none())
    }

    pub fn is_reloading(&self) -> bool {
        self.source_file
            .as_ref()
            .and_then(|f| f.reload.as_ref())
            .is_some_and(|r| r.requested)
    }

    /// What is wrong with the file on disk, if it can't be shown.
    pub fn file_trouble(&self) -> Option<&'static str> {
        self.source_file.as_ref()?.trouble
    }

    /// Whether follow is on but waits, because updates would undo the user's edits.
    pub fn is_follow_held(&self) -> bool {
        self.auto_follow && self.source_file.is_some() && !self.edited_turns.is_empty()
    }

    /// Follow applies to files that parse quickly and have no in-memory edits to lose.
    fn may_follow(&self, stamp: FileStamp) -> bool {
        self.auto_follow && !self.is_too_large(stamp) && self.edited_turns.is_empty()
    }

    fn is_too_large(&self, stamp: FileStamp) -> bool {
        let watch_mode = self.source_file.as_ref().is_some_and(|f| f.watch_mode);
        stamp.len > FOLLOW_MAX_BYTES && !watch_mode
    }

    fn poll_source_file(&mut self) {
        let Some(file) = &mut self.source_file else {
            return;
        };
        if let Some(stamp) = file.watch.as_ref().and_then(FileFollow::take_change) {
            file.newer = stamp.filter(|_| file.shown != stamp);
            file.trouble = stamp.is_none().then_some("file was removed");
            self.mark_dirty();
        }
        // An open editor holds indices into the current session, so updates wait for it.
        if self.editor.is_none() {
            self.finish_reload();
        }
        self.follow_file();
    }

    /// Start a reload if the file changed and follow allows it.
    pub(super) fn follow_file(&mut self) {
        let Some(file) = &self.source_file else {
            return;
        };
        if file.reload.is_none()
            && let Some(newer) = file.newer
            && self.may_follow(newer)
        {
            // Spend at most a third of the time parsing a file that never rests.
            let delay = file.last_reload_took * 2;
            self.spawn_reload(false, delay);
        }
    }

    /// Read the open session's file again because the user said so.
    pub fn reload(&mut self) {
        if self.source_file.is_some() {
            self.spawn_reload(true, Duration::ZERO);
        } else if self.live_label.is_some() {
            self.notify("This session updates by itself");
        } else {
            self.notify("This session has no file to reload");
        }
    }

    fn spawn_reload(&mut self, requested: bool, delay: Duration) {
        let limit = self.load_options.limit;
        let waker = self.waker.clone();
        if let Some(file) = &mut self.source_file {
            let request = LoadRequest {
                path: file.path.clone(),
                label: String::new(),
                format: file.format,
                limit,
                delay,
            };
            let job = LoadJob::spawn(request, waker);
            file.reload = Some(Reload { job, requested });
            self.mark_dirty();
        }
    }

    fn finish_reload(&mut self) {
        let Some(file) = &mut self.source_file else {
            return;
        };
        let Some(outcome) = file.reload.as_ref().and_then(|r| r.job.poll()) else {
            return;
        };
        let reload = file.reload.take().expect("polled above");
        file.last_reload_took = reload
            .job
            .elapsed()
            .saturating_sub(file.last_reload_took * 2);
        match outcome {
            // Edits made while the file was being read win over it.
            Ok(_) if !reload.requested && !self.edited_turns.is_empty() => {}
            Ok(loaded) => {
                file.shown = loaded.stamp;
                file.trouble = None;
                // Whatever was wrong with the file is over.
                self.status = self.status.take().filter(|s| s.kind != StatusKind::Error);
                if file.newer == loaded.stamp || file.watch.is_none() {
                    file.newer = None;
                }
                let before = self.session.turns.len();
                self.edited_turns.clear();
                self.apply_live_update(loaded);
                if reload.requested && self.session.turns.len() <= before {
                    self.notify("Reloaded from disk");
                }
                if self.place != Place::Session {
                    self.library.refresh_if_stale(&self.waker);
                }
            }
            Err(e) if reload.requested => self.notify_error(e),
            // Perhaps caught halfway through a write; the next change tries again.
            Err(_) => {
                let emptied = file.newer.take().is_some_and(|stamp| stamp.len == 0);
                file.trouble.get_or_insert(if emptied {
                    "file was emptied"
                } else {
                    "file is unreadable"
                });
            }
        }
        self.mark_dirty();
    }

    pub fn toggle_follow(&mut self) {
        if self.parked_live.is_some() {
            self.return_to_live();
            return;
        }
        if !self.is_live() {
            self.notify("Nothing to follow: this session is not changing");
            return;
        }
        let too_large = self
            .source_file
            .as_ref()
            .and_then(|f| f.newer.or(f.shown))
            .is_some_and(|s| self.is_too_large(s));
        if too_large {
            self.notify("Too large to follow; r reloads it");
            return;
        }
        if self.is_follow_held() {
            self.notify("Held back to keep your edits; r reloads");
            return;
        }
        self.auto_follow = !self.auto_follow;
        self.notify(if self.auto_follow {
            "Following new turns"
        } else {
            "Stopped following"
        });
        self.follow_file();
    }
}
