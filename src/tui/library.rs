//! Every agent session on this machine, as Home and the Sessions browser see it.

use crate::model::format_bytes;
use crate::tui::background::Waker;
use crate::tui::derived::Memo;
use crate::tui::text::{fold, sanitize};
use crate::usage::index::{IndexEvent, apply_event, cache_file, spawn_indexer};
use crate::usage::project::sessions_for_dir;
use crate::usage::roots::SessionRoots;
use crate::usage::stats::{DateRange, Scope, StatsFilter, UsageStats, aggregate};
use crate::usage::{ScanState, SessionSummary};
use chrono::NaiveDate;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

/// Bumped whenever the session list changes.
pub type LibraryRev = u64;

/// Where to look for sessions, and from where. Injectable so tests never see the real home.
#[derive(Debug, Clone)]
pub struct LibraryConfig {
    pub roots: SessionRoots,
    pub cache: Option<PathBuf>,
    pub cwd: PathBuf,
}

impl LibraryConfig {
    /// The user's own sessions; `None` without a home or current directory.
    pub fn detect() -> Option<Self> {
        Some(Self {
            roots: SessionRoots::detect()?,
            cache: cache_file(),
            cwd: std::env::current_dir().ok()?,
        })
    }
}

/// The current directory's sessions.
#[derive(Debug, Default)]
pub struct Here {
    /// The directory they belong to: the current one or its nearest ancestor with sessions.
    pub dir: PathBuf,
    /// Project they count towards; `None` if there are no sessions.
    pub project: Option<PathBuf>,
    /// Main sessions as indices into [`Library::sessions`], newest first.
    pub sessions: Vec<usize>,
    /// How many of its sessions have no requests. They are only in `sessions` on request.
    pub empty: usize,
}

#[derive(Default)]
pub struct Library {
    config: Option<LibraryConfig>,
    sessions: Vec<SessionSummary>,
    rev: LibraryRev,
    scan: Option<Receiver<IndexEvent>>,
    progress: (usize, usize),
    last_scan: Option<Instant>,
    /// Whether `Here` lists sessions without requests.
    pub show_empty: bool,
    /// Files that turned out to be no sessions when they were opened.
    unreadable: HashSet<PathBuf>,

    here: Memo<(LibraryRev, bool), Here>,
    haystacks: Memo<LibraryRev, Vec<String>>,
    pub stats: Memo<(LibraryRev, StatsFilter, NaiveDate), UsageStats>,
    all_stats: Memo<(LibraryRev, DateRange, NaiveDate), UsageStats>,
}

impl Library {
    pub fn new(config: Option<LibraryConfig>) -> Self {
        Self {
            config,
            ..Self::default()
        }
    }

    pub fn cwd(&self) -> &Path {
        self.config.as_ref().map_or(Path::new("."), |c| &c.cwd)
    }

    /// Position in [`Here::sessions`] of the newest session worth showing.
    pub fn newest_here(&self) -> Option<usize> {
        self.here().sessions.iter().position(|&i| {
            let s = &self.sessions[i];
            !s.is_empty() && !self.unreadable.contains(&s.path)
        })
    }

    /// The same as a session, once nothing still to be read can take its place.
    pub fn settled_newest_here(&self) -> Option<&SessionSummary> {
        let newest = &self.sessions[self.here().sessions[self.newest_here()?]];
        let pending = |s: &SessionSummary| s.scan_state == ScanState::Pending;
        // Files are read newest first, so this doesn't take the whole scan.
        let contested = self.is_scanning()
            && self
                .sessions
                .iter()
                .any(|s| pending(s) && s.modified >= newest.last_seen());
        (!contested).then_some(newest)
    }

    pub fn mark_unreadable(&mut self, path: PathBuf) {
        self.unreadable.insert(path);
    }

    // ── Indexing ─────────────────────────────────────────────────────────────

    /// Look for new and changed sessions in the background, unless that is already happening.
    pub fn refresh(&mut self, waker: &Waker) {
        let Some(config) = &self.config else {
            return;
        };
        if self.scan.is_some() {
            return;
        }
        let events = spawn_indexer(config.roots.clone(), config.cache.clone());
        let (tx, rx) = mpsc::channel();
        let waker = waker.clone();
        std::thread::spawn(move || {
            for event in events {
                // Ending the loop drops `events`, which stops the scan.
                if tx.send(event).is_err() {
                    return;
                }
                waker.wake();
            }
        });
        self.scan = Some(rx);
        self.progress = (0, 0);
        self.last_scan = Some(Instant::now());
    }

    /// Same, but not again right after the last time.
    pub fn refresh_if_stale(&mut self, waker: &Waker) {
        const FRESH: Duration = Duration::from_secs(5);
        if self.last_scan.is_none_or(|at| at.elapsed() > FRESH) {
            self.refresh(waker);
        }
    }

    /// Take in what the indexer found. Returns whether anything on screen may have changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Some(scan) = &self.scan {
            let event = match scan.try_recv() {
                Ok(event) => event,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => IndexEvent::Finished,
            };
            match &event {
                IndexEvent::Snapshot { total, .. } => {
                    self.progress = (0, *total);
                }
                IndexEvent::Batch { done, total, .. } => self.progress = (*done, *total),
                IndexEvent::Finished => {
                    self.scan = None;
                }
            }
            if !matches!(event, IndexEvent::Finished) {
                apply_event(&mut self.sessions, event);
                self.rev += 1;
            }
            changed = true;
        }
        changed
    }

    pub fn is_scanning(&self) -> bool {
        self.scan.is_some()
    }

    /// `(done, total)` while files are being read.
    pub fn progress(&self) -> Option<(usize, usize)> {
        (self.scan.is_some() && self.progress.1 > 0).then_some(self.progress)
    }

    // ── Reading ──────────────────────────────────────────────────────────────

    pub fn rev(&self) -> LibraryRev {
        self.rev
    }

    pub fn sessions(&self) -> &[SessionSummary] {
        &self.sessions
    }

    pub fn main_session_count(&self) -> usize {
        let listed = |s: &&SessionSummary| !s.is_subagent && !s.is_empty();
        self.sessions.iter().filter(listed).count()
    }

    #[cfg(test)]
    pub fn pretend_size(&mut self, path: &Path, size_bytes: u64) {
        let found = self.sessions.iter_mut().find(|s| s.path == path);
        found.expect("a listed session").size_bytes = size_bytes;
        self.rev += 1;
    }

    pub fn find(&self, path: &Path) -> Option<&SessionSummary> {
        self.sessions.iter().find(|s| s.path == path)
    }

    pub fn here(&self) -> Arc<Here> {
        self.here.get((self.rev, self.show_empty), || {
            let Some(config) = &self.config else {
                return Here::default();
            };
            let home = &config.roots.home;
            let Some(found) = sessions_for_dir(&self.sessions, &config.cwd, home) else {
                return Here {
                    dir: config.cwd.clone(),
                    ..Here::default()
                };
            };
            let project = Some(found.project());
            let all = found.sessions.len();
            let listed: Vec<&SessionSummary> = (found.sessions.iter().copied())
                .filter(|s| !s.is_empty())
                .collect();
            let empty = all - listed.len();
            let listed = if self.show_empty {
                found.sessions
            } else {
                listed
            };
            let paths: Vec<&Path> = listed.iter().map(|s| s.path.as_path()).collect();
            let index_of = |path| self.sessions.iter().position(|s| s.path == path);
            Here {
                sessions: paths.into_iter().filter_map(index_of).collect(),
                project,
                empty,
                dir: found.dir,
            }
        })
    }

    /// Lower-cased searchable text of every session, one field per line.
    pub fn haystacks(&self) -> Arc<Vec<String>> {
        self.haystacks.get(self.rev, || {
            let field = |path: &Option<PathBuf>| {
                path.as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            };
            self.sessions
                .iter()
                .map(|s| {
                    let fields = [
                        &s.title,
                        s.first_prompt.as_deref().unwrap_or(""),
                        &field(&s.project_root),
                        &field(&s.cwd),
                        s.git_branch.as_deref().unwrap_or(""),
                        s.model.as_deref().unwrap_or(""),
                        s.source.display_name(),
                        &s.session_id,
                    ];
                    fold(&sanitize(&fields.join("\n")))
                })
                .collect()
        })
    }

    pub fn stats(&self, scope: Scope, range: DateRange) -> Arc<UsageStats> {
        let today = today();
        let filter = StatsFilter { scope, range };
        self.stats.get((self.rev, filter.clone(), today), || {
            aggregate(&self.sessions, &filter, today)
        })
    }

    /// Stats over all projects, kept apart from [`Self::stats`] so both can be on screen.
    pub fn all_stats(&self, range: DateRange) -> Arc<UsageStats> {
        let today = today();
        let filter = StatsFilter {
            scope: Scope::All,
            range,
        };
        self.all_stats.get((self.rev, range, today), || {
            aggregate(&self.sessions, &filter, today)
        })
    }
}

fn today() -> NaiveDate {
    chrono::Local::now().date_naive()
}

/// Sessions above this are only opened after a warning. Up to here, opening one takes about a
/// second and a few hundred megabytes of memory.
pub const LARGE_SESSION: u64 = 100 * 1024 * 1024;

/// What opening a session of this size may cost: parsed sessions take up to seven times the size
/// of their file.
pub fn opening_cost(size_bytes: u64) -> String {
    format!("may need {} of memory", format_bytes(size_bytes * 7))
}

/// Whether the numbers of a summary can be shown, possibly slightly out of date.
pub fn has_figures(s: &SessionSummary) -> bool {
    s.scan_state == ScanState::Full || s.api_calls > 0
}
