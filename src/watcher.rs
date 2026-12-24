use anyhow::{Context, Result};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::path::{Path, PathBuf};

/// Call `on_change` whenever `path` is written or replaced, until the returned watcher is
/// dropped. Watches the directory, so it survives editors that replace the file.
pub fn watch_file(
    path: &Path,
    on_change: impl Fn() + Send + 'static,
) -> Result<RecommendedWatcher> {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let watch_dir = canonical
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);

    let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
        // Reading the file reports `Access` events too; reacting to those would make every
        // reload trigger the next one.
        if let Ok(event) = res
            && !matches!(event.kind, EventKind::Access(_))
            && event
                .paths
                .iter()
                .any(|p| p == &canonical || p.file_name() == canonical.file_name())
        {
            on_change();
        }
    })
    .context("failed to create file watcher")?;

    watcher
        .watch(&watch_dir, RecursiveMode::NonRecursive)
        .with_context(|| format!("failed to watch directory {}", watch_dir.display()))?;
    Ok(watcher)
}
