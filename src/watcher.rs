use crate::model::Session;
use crate::parsers::{InputFormat, parse_file};
use anyhow::{Context, Result};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// Watch a session/transcript file on disk and publish re-parsed `Session` snapshots on change.
pub fn spawn_file_watcher(
    path: PathBuf,
    format: InputFormat,
    context_limit_override: Option<usize>,
    initial: Session,
) -> Result<(watch::Receiver<Session>, RecommendedWatcher)> {
    let (tx, rx) = watch::channel(initial);
    let canonical = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
    let target_name = canonical.file_name().map(|n| n.to_os_string());
    let watch_dir = canonical
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));

    let (evt_tx, mut evt_rx) = tokio::sync::mpsc::unbounded_channel::<()>();

    let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
        if let Ok(event) = res {
            let matches_target = event.paths.iter().any(|p| {
                p == &canonical
                    || p.file_name().map(|n| n.to_os_string()) == target_name
            });
            if matches_target {
                let _ = evt_tx.send(());
            }
        }
    })
    .context("failed to create file watcher")?;

    watcher
        .watch(&watch_dir, RecursiveMode::NonRecursive)
        .with_context(|| format!("failed to watch directory {}", watch_dir.display()))?;

    let reload_path = path.clone();
    tokio::spawn(async move {
        let mut last_reload = Instant::now() - Duration::from_secs(1);
        while evt_rx.recv().await.is_some() {
            // Drain bursty write notifications (debounce 120ms)
            tokio::time::sleep(Duration::from_millis(120)).await;
            while evt_rx.try_recv().is_ok() {}

            if last_reload.elapsed() < Duration::from_millis(100) {
                continue;
            }
            last_reload = Instant::now();

            if let Ok(mut session) = parse_file(&reload_path, format) {
                if let Some(lim) = context_limit_override {
                    session.context_limit = lim;
                }
                let _ = tx.send(session);
            }
        }
    });

    Ok((rx, watcher))
}
