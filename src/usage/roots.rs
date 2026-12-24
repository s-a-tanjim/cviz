//! Stat-only enumeration of session files.

use super::project::FolderDirs;
use crate::model::SourceKind;
use crate::parsers::discovery::default_captures_dir;
use chrono::{DateTime, Utc};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// Where each agent keeps its transcripts. Injectable so tests can use a temp dir.
#[derive(Debug, Clone)]
pub struct SessionRoots {
    /// Never matched as an ancestor project (see `project::sessions_for_dir`).
    pub home: PathBuf,
    pub claude_projects: PathBuf,
    pub codex_sessions: PathBuf,
    pub gemini_tmp: PathBuf,
    pub antigravity_brain: PathBuf,
    pub opencode_sessions: PathBuf,
    pub proxy_captures: PathBuf,
}

impl SessionRoots {
    /// Real locations for the current user; `None` without a home directory.
    pub fn detect() -> Option<Self> {
        let mut roots = Self::from_home(&dirs::home_dir()?);
        if let Some(data) = dirs::data_local_dir() {
            roots.opencode_sessions = opencode_dir(&data);
        }
        roots.proxy_captures = default_captures_dir();
        Some(roots)
    }

    /// The default Linux layout below `home`.
    pub fn from_home(home: &Path) -> Self {
        let data = home.join(".local").join("share");
        let gemini = home.join(".gemini");
        Self {
            home: home.to_path_buf(),
            claude_projects: home.join(".claude").join("projects"),
            codex_sessions: home.join(".codex").join("sessions"),
            gemini_tmp: gemini.join("tmp"),
            antigravity_brain: gemini.join("antigravity").join("brain"),
            opencode_sessions: opencode_dir(&data),
            proxy_captures: data.join("cviz").join("captures"),
        }
    }
}

fn opencode_dir(data: &Path) -> PathBuf {
    data.join("opencode").join("storage").join("session")
}

/// A session file on disk, before any of it is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionFile {
    pub path: PathBuf,
    /// Where the copy is that decides about the project; `path` unless there are several.
    pub filed_as: PathBuf,
    pub source: SourceKind,
    pub size_bytes: u64,
    pub modified: DateTime<Utc>,
    pub is_subagent: bool,
}

impl SessionFile {
    /// `None` if it is empty or not a file.
    fn from_meta(
        path: &Path,
        source: SourceKind,
        is_subagent: bool,
        meta: &std::fs::Metadata,
    ) -> Option<Self> {
        (meta.is_file() && meta.len() > 0).then_some(())?;
        Some(Self {
            path: path.to_path_buf(),
            filed_as: path.to_path_buf(),
            source,
            size_bytes: meta.len(),
            modified: DateTime::<Utc>::from(meta.modified().ok()?),
            is_subagent,
        })
    }

    /// Session id as far as the path tells.
    pub fn session_id(&self) -> String {
        let stem = self
            .path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        match self.source {
            // rollout-<timestamp>-<uuid>.jsonl
            SourceKind::Codex => stem
                .len()
                .checked_sub(36)
                .and_then(|at| stem.get(at..))
                .map_or(stem.clone(), ToString::to_string),
            // <id>/.system_generated/logs/transcript.jsonl
            SourceKind::Antigravity => self
                .path
                .ancestors()
                .nth(3)
                .and_then(Path::file_name)
                .map_or(stem, |id| id.to_string_lossy().into_owned()),
            _ => stem,
        }
    }
}

/// A session can be on disk twice, e.g. in the folders of a project's old and new path. Keep the
/// most complete file, which is the largest one as transcripts only grow, but file it under a
/// project that still exists if any copy is in such a folder.
fn drop_copies(files: &mut Vec<SessionFile>, dirs: &mut FolderDirs) {
    // Other agents' file names do not identify a session.
    let id = |f: &SessionFile| match f.source {
        // Unique within `<session>/subagents` only.
        SourceKind::ClaudeCode if f.is_subagent => {
            let session = parent_session(&f.path).unwrap_or(&f.path);
            Some((file_name(session).to_string(), f.session_id()))
        }
        SourceKind::ClaudeCode | SourceKind::Codex => Some((String::new(), f.session_id())),
        _ => None,
    };
    files.sort_by(|a, b| {
        let size = b.size_bytes.cmp(&a.size_bytes);
        size.then(b.modified.cmp(&a.modified))
            .then_with(|| a.path.cmp(&b.path))
    });
    let mut copies: HashMap<_, Vec<usize>> = HashMap::new();
    for (i, f) in files.iter().enumerate() {
        if let Some(id) = id(f) {
            copies.entry(id).or_default().push(i);
        }
    }
    let mut dropped = HashSet::new();
    // Where main sessions moved to, by their id.
    let mut moved: HashMap<String, PathBuf> = HashMap::new();
    for copies in copies.into_values().filter(|c| c.len() > 1) {
        let mut exists = |i: &&usize| dirs.dir_of(&files[**i].path, files[**i].source).is_some();
        let owner = *copies.iter().find(&mut exists).unwrap_or(&copies[0]);
        let kept = copies[0];
        if owner != kept {
            let path = files[owner].path.clone();
            if !files[kept].is_subagent {
                moved.insert(files[kept].session_id(), path.clone());
            }
            files[kept].filed_as = path;
        }
        dropped.extend(copies.into_iter().skip(1));
    }
    let mut index = 0..;
    files.retain(|_| index.next().is_some_and(|i| !dropped.contains(&i)));

    // Subagents go where their session goes, even if they were not copied along.
    for f in files.iter_mut().filter(|f| f.is_subagent) {
        let session = parent_session(&f.path).map(file_name);
        if let Some(main) = session.and_then(|id| moved.get(&*id))
            && let Some(name) = f.path.file_name()
        {
            f.filed_as = main.with_extension("").join("subagents").join(name);
        }
    }
}

/// `<folder>/<session>` of `<folder>/<session>/subagents/agent-<id>.jsonl`.
fn parent_session(subagent: &Path) -> Option<&Path> {
    let dir = subagent.parent()?;
    dir.ends_with("subagents").then(|| dir.parent())?
}

/// Every session file under `roots`, newest first, without reading any of them.
pub(super) fn list_sessions(roots: &SessionRoots, dirs: &mut FolderDirs) -> Vec<SessionFile> {
    let mut out = Vec::new();

    // Main sessions are `<project>/<uuid>.jsonl`; anything deeper is only a transcript when it
    // is a subagent's (`<project>/<uuid>/subagents/agent-*.jsonl`), e.g. not saved tool results.
    walk(&roots.claude_projects, usize::MAX, &mut out, |p, depth| {
        let agent = file_name(p).starts_with("agent-");
        (has_ext(p, "jsonl") && (agent || depth <= 2)).then_some((SourceKind::ClaudeCode, agent))
    });
    walk(&roots.codex_sessions, 5, &mut out, |p, _| {
        has_ext(p, "jsonl").then_some((SourceKind::Codex, false))
    });
    walk(&roots.gemini_tmp, 5, &mut out, |p, _| {
        (has_ext(p, "json") && p.components().any(|c| c.as_os_str() == "chats"))
            .then_some((SourceKind::GeminiCli, false))
    });
    walk(&roots.antigravity_brain, 4, &mut out, |p, _| {
        (file_name(p) == "transcript.jsonl").then_some((SourceKind::Antigravity, false))
    });
    walk(&roots.opencode_sessions, 4, &mut out, |p, _| {
        has_ext(p, "json").then_some((SourceKind::OpenCode, false))
    });
    walk(&roots.proxy_captures, 2, &mut out, |p, _| {
        has_ext(p, "jsonl").then_some((SourceKind::ProxyCapture, false))
    });

    drop_copies(&mut out, dirs);
    out.sort_by(|a, b| b.modified.cmp(&a.modified).then(a.path.cmp(&b.path)));
    out
}

fn walk(
    root: &Path,
    max_depth: usize,
    out: &mut Vec<SessionFile>,
    classify: impl Fn(&Path, usize) -> Option<(SourceKind, bool)>,
) {
    for entry in WalkDir::new(root)
        .max_depth(max_depth)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
    {
        if let Some((source, is_subagent)) = classify(entry.path(), entry.depth())
            && let Ok(meta) = entry.metadata()
        {
            out.extend(SessionFile::from_meta(
                entry.path(),
                source,
                is_subagent,
                &meta,
            ));
        }
    }
}

fn file_name(path: &Path) -> std::borrow::Cow<'_, str> {
    path.file_name().unwrap_or_default().to_string_lossy()
}

fn has_ext(path: &Path, ext: &str) -> bool {
    path.extension()
        .is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case(ext))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::project::{encode_project_dir, listed_path};
    use std::fs;

    fn touch(path: PathBuf) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "{}\n").unwrap();
    }

    #[test]
    fn lists_every_source_and_flags_subagents() {
        let tmp = tempfile::tempdir().unwrap();
        let home = listed_path(tmp.path());
        let r = SessionRoots::from_home(&home);
        let proj = r.claude_projects.join("-p");
        touch(proj.join("main.jsonl"));
        touch(proj.join("main/subagents/agent-a1.jsonl"));
        touch(proj.join("main/subagents/agent-a1.meta.json"));
        touch(proj.join("main/tool-results/dump.jsonl"));
        touch(r.codex_sessions.join(
            "2026/01/02/rollout-2026-01-02T03-04-05-01234567-89ab-cdef-0123-456789abcdef.jsonl",
        ));
        touch(
            r.antigravity_brain
                .join("conv1/.system_generated/logs/transcript.jsonl"),
        );
        touch(r.gemini_tmp.join("hash/chats/session-1.json"));
        touch(r.gemini_tmp.join("hash/logs.json"));
        fs::write(proj.join("empty.jsonl"), "").unwrap();

        let files = list_sessions(&r, &mut FolderDirs::default());
        let mut got: Vec<_> = files
            .iter()
            .map(|f| (f.session_id(), f.source, f.is_subagent))
            .collect();
        got.sort_by(|a, b| a.0.cmp(&b.0));
        // A second copy of a session elsewhere: the more complete one counts.
        let copy = r.claude_projects.join("-p-old").join("main.jsonl");
        fs::create_dir_all(copy.parent().unwrap()).unwrap();
        fs::write(&copy, "{}\n{}\n{}\n").unwrap();
        let again = list_sessions(&r, &mut FolderDirs::default());
        assert_eq!(again.len(), files.len());
        assert!(again.iter().any(|f| f.path == copy));

        // It belongs to the project that exists, and so do its subagents.
        let agent = copy
            .with_extension("")
            .join("subagents/agent-only-here.jsonl");
        touch(agent.clone());
        let project = home.join("app");
        fs::create_dir(&project).unwrap();
        let folder = r.claude_projects.join(encode_project_dir(&project));
        touch(folder.join("main.jsonl"));
        let again = list_sessions(&r, &mut FolderDirs::default());
        assert_eq!(again.len(), files.len() + 1);
        for path in [&copy, &agent] {
            let file = again.iter().find(|f| f.path == *path).unwrap();
            assert!(file.filed_as.starts_with(&folder), "{file:?}");
        }

        assert_eq!(
            got,
            vec![
                (
                    "01234567-89ab-cdef-0123-456789abcdef".into(),
                    SourceKind::Codex,
                    false
                ),
                ("agent-a1".into(), SourceKind::ClaudeCode, true),
                ("conv1".into(), SourceKind::Antigravity, false),
                ("main".into(), SourceKind::ClaudeCode, false),
                ("session-1".into(), SourceKind::GeminiCli, false),
            ]
        );
    }
}
