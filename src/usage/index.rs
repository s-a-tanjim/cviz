//! The session index: a disk cache plus a parallel, cancellable background scan.

use super::project::FolderDirs;
use super::roots::{SessionFile, SessionRoots, list_sessions};
use super::scan::scan_file;
use super::{ScanState, SessionSummary, project};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Bump whenever a [`SessionSummary`] field or a scanner's meaning changes, or when the prices
/// or context limits in `tokenizer` do. The app version is checked as well.
const SCHEMA_VERSION: u32 = 4;
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

const MAX_WORKERS: usize = 8;
/// A batch is sent when this much time has passed or it has this many sessions.
const BATCH_INTERVAL: Duration = Duration::from_millis(75);
const BATCH_SIZE: usize = 64;

/// Progress of a background index run, in order: one `Snapshot`, any number of `Batch`es, one
/// `Finished`.
#[derive(Debug, Clone)]
pub enum IndexEvent {
    /// Every session file known, newest first: cached summaries, and `ScanState::Pending`
    /// entries for the `total` files about to be scanned.
    Snapshot {
        sessions: Vec<SessionSummary>,
        total: usize,
    },
    /// Newly scanned sessions, replacing the entries with the same `path`.
    Batch {
        sessions: Vec<SessionSummary>,
        done: usize,
        total: usize,
    },
    Finished,
}

/// Apply an event to a session list, keeping it newest first by `last_seen` and projects whose
/// directory was renamed in one piece.
pub fn apply_event(sessions: &mut Vec<SessionSummary>, event: IndexEvent) {
    match event {
        IndexEvent::Snapshot { sessions: all, .. } => *sessions = all,
        IndexEvent::Batch { sessions: new, .. } => {
            let mut new: HashMap<PathBuf, SessionSummary> =
                new.into_iter().map(|s| (s.path.clone(), s)).collect();
            for s in sessions.iter_mut() {
                if let Some(scanned) = new.remove(&s.path) {
                    let (filed_as, launch_dir) = (s.filed_as.take(), s.launch_dir.take());
                    *s = scanned;
                    (s.filed_as, s.launch_dir) = (filed_as, launch_dir);
                }
            }
        }
        IndexEvent::Finished => return,
    }
    sessions.sort_by(|a, b| {
        let newest_first = b.last_seen().cmp(&a.last_seen());
        newest_first.then_with(|| a.path.cmp(&b.path))
    });
    project::unify_renamed_roots(sessions);
}

/// Start indexing on background threads. Poll the receiver with `try_recv`; dropping it stops
/// the scan. The cache is saved right after `Finished` (or after an early stop).
pub fn spawn_indexer(roots: SessionRoots, cache: Option<PathBuf>) -> Receiver<IndexEvent> {
    spawn(roots, cache).0
}

/// Build the whole index and save the cache before returning. `progress` gets `(done, total)`
/// for the files that needed scanning.
pub fn build_index(
    roots: &SessionRoots,
    cache: Option<PathBuf>,
    mut progress: impl FnMut(usize, usize),
) -> Vec<SessionSummary> {
    let (events, worker) = spawn(roots.clone(), cache);
    let mut sessions = Vec::new();
    for event in events {
        match &event {
            IndexEvent::Snapshot { total, .. } => progress(0, *total),
            IndexEvent::Batch { done, total, .. } => progress(*done, *total),
            IndexEvent::Finished => {}
        }
        apply_event(&mut sessions, event);
    }
    // A panic in the worker has been reported already; what arrived is still usable.
    let _ = worker.join();
    sessions
}

fn spawn(roots: SessionRoots, cache: Option<PathBuf>) -> (Receiver<IndexEvent>, JoinHandle<()>) {
    let (tx, rx) = mpsc::channel();
    let worker = std::thread::spawn(move || run(&roots, cache.as_deref(), tx));
    (rx, worker)
}

fn run(roots: &SessionRoots, cache: Option<&Path>, events: Sender<IndexEvent>) {
    let mut cached: HashMap<PathBuf, SessionSummary> = cache
        .and_then(load_cache::<SessionSummary>)
        .unwrap_or_default()
        .into_iter()
        .map(|s| (s.path.clone(), s))
        .collect();

    let mut sessions = Vec::new();
    let mut stale: Vec<SessionFile> = Vec::new();
    let mut dirs = FolderDirs::default();
    for file in list_sessions(roots, &mut dirs) {
        let launch_dir = dirs.dir_of(&file.filed_as, file.source);
        match cached.remove(&file.path) {
            Some(mut s) if s.modified == file.modified && s.size_bytes == file.size_bytes => {
                s.launch_dir = launch_dir;
                s.filed_as = Some(file.filed_as);
                sessions.push(s);
            }
            // Keep showing the previous numbers of a session that has grown.
            old => {
                let mut s = old.unwrap_or_else(|| SessionSummary::stub(&file, ScanState::Pending));
                s.scan_state = ScanState::Pending;
                s.modified = file.modified;
                s.size_bytes = file.size_bytes;
                s.launch_dir = launch_dir;
                s.filed_as = Some(file.filed_as.clone());
                sessions.push(s);
                stale.push(file);
            }
        }
    }
    // What is left in `cached` no longer exists on disk.
    let cache_is_current = stale.is_empty() && cached.is_empty();
    let mut index: HashMap<PathBuf, SessionSummary> = sessions
        .iter()
        .filter(|s| s.scan_state != ScanState::Pending)
        .map(|s| (s.path.clone(), s.clone()))
        .collect();

    let snapshot = IndexEvent::Snapshot {
        sessions,
        total: stale.len(),
    };
    if events.send(snapshot).is_err() {
        return;
    }
    scan_all(&stale, |scanned, done| {
        index.extend(scanned.iter().map(|s| (s.path.clone(), s.clone())));
        let batch = IndexEvent::Batch {
            sessions: scanned,
            done,
            total: stale.len(),
        };
        events.send(batch).is_ok()
    });
    let _ = events.send(IndexEvent::Finished);

    if let Some(path) = cache
        && !cache_is_current
    {
        // The cache is an optimisation; failing to write it must not disturb the UI.
        let _ = save_cache(path, index.into_values());
    }
}

/// Scan `files` in order on several threads, handing over batches with the number of files done
/// so far, until everything is scanned or `emit` returns false.
fn scan_all(files: &[SessionFile], mut emit: impl FnMut(Vec<SessionSummary>, usize) -> bool) {
    let stop = AtomicBool::new(false);
    let next = AtomicUsize::new(0);
    let workers = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(MAX_WORKERS)
        .min(files.len());
    let (tx, rx) = mpsc::channel();

    std::thread::scope(|scope| {
        for _ in 0..workers {
            let tx = tx.clone();
            let (stop, next) = (&stop, &next);
            scope.spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let Some(file) = files.get(next.fetch_add(1, Ordering::Relaxed)) else {
                        break;
                    };
                    if tx.send(scan_file(file, stop)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);

        let mut done = 0;
        let mut open = true;
        while open {
            let deadline = Instant::now() + BATCH_INTERVAL;
            let mut batch = Vec::new();
            let done_before = done;
            while batch.len() < BATCH_SIZE {
                match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(scanned) => {
                        done += 1;
                        batch.extend(scanned);
                    }
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => {
                        open = false;
                        break;
                    }
                }
            }
            if done > done_before && !emit(batch, done) {
                stop.store(true, Ordering::Relaxed);
                break;
            }
        }
    });
}

// ---------------------------------------------------------------------------------------------
// Disk cache
// ---------------------------------------------------------------------------------------------

/// `$CVIZ_CACHE_DIR/cviz/usage-index-v1.json`, or the same below the user's cache directory.
pub fn cache_file() -> Option<PathBuf> {
    let dir = std::env::var_os("CVIZ_CACHE_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(dirs::cache_dir)?;
    Some(dir.join("cviz").join("usage-index-v1.json"))
}

#[derive(Serialize, Deserialize)]
struct CacheFile<T> {
    schema: u32,
    app: String,
    sessions: Vec<T>,
}

/// Entries of a valid cache; `None` if it is missing, corrupt or from another version.
fn load_cache<T: DeserializeOwned>(path: &Path) -> Option<Vec<T>> {
    let bytes = std::fs::read(path).ok()?;
    let cache: CacheFile<T> = serde_json::from_slice(&bytes).ok()?;
    (cache.schema == SCHEMA_VERSION && cache.app == APP_VERSION).then_some(cache.sessions)
}

fn save_cache(path: &Path, sessions: impl Iterator<Item = SessionSummary>) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let cache = CacheFile {
        schema: SCHEMA_VERSION,
        app: APP_VERSION.to_string(),
        // JSON cannot hold paths that are not UTF-8; those sessions are rescanned each time.
        sessions: sessions
            .filter(|s| {
                [Some(&s.path), s.cwd.as_ref(), s.project_root.as_ref()]
                    .into_iter()
                    .flatten()
                    .all(|p| p.to_str().is_some())
            })
            .collect(),
    };
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let write = || {
        let mut file = BufWriter::new(std::fs::File::create(&tmp)?);
        serde_json::to_writer(&mut file, &cache)?;
        file.flush()?;
        drop(file);
        std::fs::rename(&tmp, path)
    };
    write().inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Fixture {
        tmp: tempfile::TempDir,
        roots: SessionRoots,
        cache: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            Self {
                roots: SessionRoots::from_home(tmp.path()),
                cache: tmp.path().join("cache").join("index.json"),
                tmp,
            }
        }

        fn write(&self, name: &str, prompt: &str) -> PathBuf {
            let dir = self.roots.codex_sessions.join("2026");
            fs::create_dir_all(&dir).unwrap();
            let path = dir.join(format!("{name}.jsonl"));
            let cwd = self.tmp.path().join("app");
            let meta = serde_json::json!({"timestamp": "2026-01-02T10:00:00Z",
                "type": "session_meta", "payload": {"id": name, "cwd": cwd}});
            let user = serde_json::json!({"timestamp": "2026-01-02T10:00:00Z",
                "type": "event_msg", "payload": {"type": "user_message", "message": prompt}});
            fs::write(&path, format!("{meta}\n{user}\n")).unwrap();
            path
        }

        /// Titles by session id order, and how many files had to be scanned.
        fn build(&self) -> (Vec<String>, usize) {
            let mut scanned = 0;
            let sessions = build_index(&self.roots, Some(self.cache.clone()), |_, total| {
                scanned = total;
            });
            assert!(sessions.iter().all(|s| s.scan_state == ScanState::Full));
            let mut titles: Vec<_> = sessions.into_iter().map(|s| s.title).collect();
            titles.sort();
            (titles, scanned)
        }
    }

    fn titles(t: &[&str]) -> Vec<String> {
        t.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn cache_hits_invalidation_and_removal() {
        let f = Fixture::new();
        let a = f.write("a", "alpha");
        let b = f.write("b", "beta");
        assert_eq!(f.build(), (titles(&["alpha", "beta"]), 2));
        assert_eq!(f.build(), (titles(&["alpha", "beta"]), 0));

        f.write("a", "alpha changed");
        assert_eq!(f.build(), (titles(&["alpha changed", "beta"]), 1));

        fs::remove_file(b).unwrap();
        assert_eq!(f.build(), (titles(&["alpha changed"]), 0));
        let kept: Vec<SessionSummary> = load_cache(&f.cache).unwrap();
        assert_eq!(kept.iter().map(|s| &s.path).collect::<Vec<_>>(), [&a]);
        let left: Vec<_> = fs::read_dir(f.cache.parent().unwrap()).unwrap().collect();
        assert_eq!(left.len(), 1, "temp file left behind");
    }

    #[test]
    fn unusable_caches_are_discarded() {
        let f = Fixture::new();
        f.write("a", "alpha");
        f.build();
        let good = fs::read_to_string(&f.cache).unwrap();

        fs::write(&f.cache, &good[..good.len() / 2]).unwrap();
        assert_eq!(f.build(), (titles(&["alpha"]), 1));

        let other = good.replacen(&format!("\"schema\":{SCHEMA_VERSION}"), "\"schema\":0", 1);
        assert_ne!(other, good);
        fs::write(&f.cache, other).unwrap();
        assert_eq!(f.build(), (titles(&["alpha"]), 1));
        assert_eq!(f.build().1, 0);
    }

    #[test]
    fn events_arrive_in_order_and_progress_completes() {
        let f = Fixture::new();
        for i in 0..150 {
            f.write(&format!("s{i}"), "hello");
        }
        let events: Vec<_> = spawn_indexer(f.roots.clone(), None).into_iter().collect();
        let IndexEvent::Snapshot { sessions, total } = &events[0] else {
            panic!("expected a snapshot first");
        };
        assert_eq!((sessions.len(), *total), (150, 150));
        assert!(sessions.iter().all(|s| s.scan_state == ScanState::Pending));
        assert!(matches!(events.last(), Some(IndexEvent::Finished)));
        let batches = &events[1..events.len() - 1];
        assert!((3..150).contains(&batches.len()), "{}", batches.len());
        assert!(matches!(
            batches.last(),
            Some(IndexEvent::Batch {
                done: 150,
                total: 150,
                ..
            })
        ));
    }

    #[test]
    fn dropping_the_receiver_stops_the_scan() {
        let f = Fixture::new();
        for i in 0..300 {
            f.write(&format!("s{i}"), "hello");
        }
        let (rx, worker) = spawn(f.roots.clone(), Some(f.cache.clone()));
        drop(rx);
        worker.join().unwrap();
    }
}
