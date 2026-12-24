//! Mapping between working directories and sessions, plus path labels.

use super::SessionSummary;
use crate::model::SourceKind;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// `dir` as listing the disk shows it. Windows may name the temporary directory in its short form,
/// like `RUNNER~1`, which no transcript folder is named after.
#[cfg(test)]
pub(crate) fn listed_path(dir: &Path) -> PathBuf {
    let full = dir.canonicalize().unwrap();
    let plain = full.to_str().and_then(|p| p.strip_prefix(r"\\?\"));
    plain.map_or(full.clone(), PathBuf::from)
}

/// Claude Code's directory name for a project path: every character that is not ASCII
/// alphanumeric becomes `-` (applied per UTF-16 unit, as its JavaScript regex does).
pub fn encode_project_dir(dir: &Path) -> String {
    dir.to_string_lossy()
        .encode_utf16()
        .map(|u| match u8::try_from(u) {
            Ok(b) if b.is_ascii_alphanumeric() => b as char,
            _ => '-',
        })
        .collect()
}

/// Strip `/.claude/worktrees/<name>` and everything below it.
pub fn main_checkout(cwd: &Path) -> PathBuf {
    let parts: Vec<_> = cwd.components().collect();
    parts
        .windows(3)
        .position(|w| w[0].as_os_str() == ".claude" && w[1].as_os_str() == "worktrees")
        .map_or_else(|| cwd.to_path_buf(), |at| parts[..at].iter().collect())
}

/// Project a session rolls up to. Claude Code files its transcripts under the *launch*
/// directory, so when `claude_folder` names an ancestor of `cwd` that ancestor wins: agents
/// that start in a subfolder still count towards the project they were started from.
pub(super) fn project_root(cwd: &Path, claude_folder: Option<&str>) -> PathBuf {
    let launch = claude_folder
        .and_then(|folder| cwd.ancestors().find(|a| encode_project_dir(a) == folder))
        .unwrap_or(cwd);
    main_checkout(launch)
}

/// Claude Code cuts longer folder names here and appends a hash.
const MAX_FOLDER: usize = 200;
const WORKTREES: &str = "--claude-worktrees-";

/// Whether Claude Code keeps the transcripts of `dir`, or of a worktree of it, in `folder`.
fn is_folder_of(folder: &str, dir: &Path) -> bool {
    let encoded = encode_project_dir(dir);
    if encoded.len() > MAX_FOLDER {
        return folder.starts_with(&encoded[..MAX_FOLDER]);
    }
    folder
        .strip_prefix(&encoded)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(WORKTREES))
}

/// Folder below `.claude/projects` that a Claude Code session's transcript is in. Unlike the
/// recorded `cwd`, it follows the project when its directory is renamed.
fn transcript_folder(s: &SessionSummary) -> Option<&str> {
    folder_of_transcript(s.filed_as.as_ref().unwrap_or(&s.path), s.source)
}

fn folder_of_transcript(path: &Path, source: SourceKind) -> Option<&str> {
    if source != SourceKind::ClaudeCode {
        return None;
    }
    // `<folder>/<id>.jsonl` or `<folder>/<id>/subagents/agent-<id>.jsonl`
    let dir = path.parent()?;
    let folder = if dir.ends_with("subagents") {
        dir.parent()?.parent()?
    } else {
        dir
    };
    folder.file_name()?.to_str()
}

/// Finds the existing directories that transcript folders are named after, by looking on disk.
#[derive(Default)]
pub(super) struct FolderDirs(HashMap<String, Option<PathBuf>>);

impl FolderDirs {
    /// The project directory that a transcript was filed under, if it (still) exists.
    pub fn dir_of(&mut self, path: &Path, source: SourceKind) -> Option<PathBuf> {
        let folder = folder_of_transcript(path, source)?;
        let project = folder.split(WORKTREES).next().unwrap_or(folder);
        if let Some(known) = self.0.get(project) {
            return known.clone();
        }
        let root = match project.chars().next() {
            Some(drive) if cfg!(windows) => PathBuf::from(format!("{drive}:\\")),
            _ => PathBuf::from("/"),
        };
        let found = find_encoded(&root, project);
        self.0.insert(project.to_string(), found.clone());
        found
    }
}

/// The directory at or below `dir` whose encoded path is `folder`. As the encoding is lossy,
/// every directory that it could lead through has to be tried.
fn find_encoded(dir: &Path, folder: &str) -> Option<PathBuf> {
    let rest = folder.strip_prefix(&encode_project_dir(dir))?;
    if rest.is_empty() {
        return dir.is_dir().then(|| dir.to_path_buf());
    }
    if dir.parent().is_some() && !rest.starts_with('-') {
        return None;
    }
    let children = std::fs::read_dir(dir).ok()?.flatten();
    children
        .map(|entry| entry.path())
        .find_map(|child| find_encoded(&child, folder))
}

/// Give Claude Code sessions that share a transcript folder the same `project_root`, so a
/// project stays in one piece after its directory was renamed: the directory that
/// exists and that the folder is named after, or else the root of the most recent session.
///
/// `a/b` and `a-b` share a folder too. Sessions whose own root qualifies therefore keep it.
/// `sessions` must be newest first.
pub(super) fn unify_renamed_roots(sessions: &mut [SessionSummary]) {
    let mut folders: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, s) in sessions.iter().enumerate() {
        if s.project_root.is_some()
            && let Some(folder) = transcript_folder(s)
        {
            let project = folder.split(WORKTREES).next().unwrap_or(folder);
            folders.entry(project).or_default().push(i);
        }
    }
    let mut renames: Vec<(usize, PathBuf)> = Vec::new();
    for (folder, members) in folders {
        let mut roots: Vec<&Path> = Vec::new();
        for &i in &members {
            let root = sessions[i].project_root.as_deref().expect("checked above");
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
        let genuine: Vec<&Path> = roots
            .iter()
            .copied()
            .filter(|r| is_folder_of(folder, r) && r.is_dir())
            .collect();
        let launch_dir = members
            .iter()
            .find_map(|&i| sessions[i].launch_dir.as_deref());
        let target = (genuine.first().copied())
            .or(launch_dir)
            .unwrap_or(roots[0]);
        for i in members {
            let root = sessions[i].project_root.as_deref().expect("checked above");
            if root != target && !genuine.contains(&root) {
                renames.push((i, target.to_path_buf()));
            }
        }
    }
    for (i, root) in renames {
        sessions[i].project_root = Some(root);
    }
}

/// `dir`, then its ancestors, stopping before `$HOME` and the filesystem root: a session
/// started in either says nothing about the projects below it.
fn candidate_dirs<'a>(dir: &'a Path, home: &Path) -> impl Iterator<Item = &'a Path> {
    let ancestors = dir
        .ancestors()
        .skip(1)
        .take_while(move |a| a.parent().is_some() && !home.starts_with(a))
        .collect::<Vec<_>>();
    std::iter::once(dir).chain(ancestors)
}

/// Sessions belonging to a directory, see [`sessions_for_dir`].
#[derive(Debug, Clone)]
pub struct DirMatch<'a> {
    /// The queried directory, or the nearest ancestor that has sessions.
    pub dir: PathBuf,
    /// Main (non-subagent) sessions, newest first. Never empty.
    pub sessions: Vec<&'a SessionSummary>,
}

impl DirMatch<'_> {
    /// The project these sessions count towards.
    pub fn project(&self) -> PathBuf {
        let mut by_use = self.sessions.iter().filter(|s| !s.is_empty());
        by_use
            .find_map(|s| s.project_root.clone())
            .unwrap_or_else(|| main_checkout(&self.dir))
    }
}

/// Main sessions run in `dir` (their `cwd` or `project_root` equals it, or Claude Code filed
/// them under it), falling back to the nearest ancestor with sessions. `home` and the filesystem
/// root only match exactly. Directories where nothing but empty sessions were left count only if
/// there is no better one.
pub fn sessions_for_dir<'a>(
    sessions: &'a [SessionSummary],
    dir: &Path,
    home: &Path,
) -> Option<DirMatch<'a>> {
    let mut only_empty = None;
    for level in candidate_dirs(dir, home) {
        let mut hits: Vec<_> = sessions
            .iter()
            .filter(|s| !s.is_subagent)
            .filter(|s| {
                in_dir(s.cwd.as_deref(), s.project_root.as_deref(), level)
                    || transcript_folder(s).is_some_and(|folder| {
                        is_folder_of(folder, level)
                            && !belongs_elsewhere(s.project_root.as_deref(), folder, level)
                    })
            })
            .collect();
        if hits.is_empty() {
            continue;
        }
        hits.sort_by_key(|s| std::cmp::Reverse(s.last_seen()));
        let usable = hits.iter().any(|s| !s.is_empty());
        let found = DirMatch {
            dir: level.to_path_buf(),
            sessions: hits,
        };
        if usable {
            return Some(found);
        }
        only_empty.get_or_insert(found);
    }
    only_empty
}

fn in_dir(cwd: Option<&Path>, root: Option<&Path>, dir: &Path) -> bool {
    cwd == Some(dir) || root == Some(dir)
}

/// The folder encoding is lossy: `a/b` and `a-b` share one. Whether a session whose recorded
/// directory is `recorded` was run in such a twin of `dir` rather than in `dir` itself, before
/// or after a rename.
fn belongs_elsewhere(recorded: Option<&Path>, folder: &str, dir: &Path) -> bool {
    recorded.is_some_and(|cwd| {
        !cwd.starts_with(dir)
            && cwd
                .ancestors()
                .any(|a| is_folder_of(folder, a) && a.is_dir())
    })
}

/// The project root to scope stats to for `dir`; `dir`'s own checkout if it has no sessions.
pub fn project_for_dir(sessions: &[SessionSummary], dir: &Path, home: &Path) -> PathBuf {
    sessions_for_dir(sessions, dir, home).map_or_else(|| main_checkout(dir), |m| m.project())
}

/// Path with the home directory abbreviated to `~`.
pub fn display_path(path: &Path) -> String {
    display_path_from(path, dirs::home_dir().as_deref())
}

fn display_path_from(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Some(rest) => Path::new("~").join(rest).display().to_string(),
        None => path.display().to_string(),
    }
}

/// Short project name: the last two path components, relative to home where possible.
pub fn project_label(root: &Path) -> String {
    project_label_from(root, dirs::home_dir().as_deref())
}

fn project_label_from(root: &Path, home: Option<&Path>) -> String {
    let rel = home.and_then(|h| root.strip_prefix(h).ok()).unwrap_or(root);
    let names: Vec<_> = rel
        .components()
        .filter(|c| matches!(c, std::path::Component::Normal(_)))
        .map(|c| c.as_os_str().to_string_lossy())
        .collect();
    match names.len() {
        0 => display_path_from(root, home),
        n => names[n.saturating_sub(2)..].join("/"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::ScanState;
    use crate::usage::roots::SessionFile;
    use chrono::{TimeDelta, Utc};
    use std::fs;

    #[test]
    fn encodes_like_claude_code() {
        let enc = |s: &str| encode_project_dir(Path::new(s));
        assert_eq!(enc("/home/u/.dotfiles"), "-home-u--dotfiles");
        assert_eq!(enc("/home/u/my_app v2"), "-home-u-my-app-v2");
        assert_eq!(enc("/home/u/é"), "-home-u--");
    }

    #[test]
    fn worktrees_and_subfolders_roll_up() {
        let root = |cwd: &str, folder| project_root(Path::new(cwd), folder);
        let app = PathBuf::from("/h/u/app");
        assert_eq!(root("/h/u/app/.claude/worktrees/x/src", None), app);
        assert_eq!(root("/h/u/app/src", Some("-h-u-app")), app);
        assert_eq!(
            root(
                "/h/u/app/.claude/worktrees/x",
                Some("-h-u-app--claude-worktrees-x")
            ),
            app
        );
        // The folder is unrelated to cwd: trust cwd.
        assert_eq!(root("/h/u/app", Some("-other")), app);
        // `.claude` alone is a normal directory.
        assert_eq!(root("/h/u/.claude", None), PathBuf::from("/h/u/.claude"));
    }

    fn summary(path: &str, cwd: &str, age_min: i64) -> SessionSummary {
        let file = SessionFile {
            path: path.into(),
            filed_as: path.into(),
            source: SourceKind::ClaudeCode,
            size_bytes: 1,
            modified: Utc::now() - TimeDelta::minutes(age_min),
            is_subagent: false,
        };
        let mut s = SessionSummary::stub(&file, ScanState::Full);
        s.api_calls = 1;
        s.cwd = Some(cwd.into());
        s.project_root = Some(main_checkout(Path::new(cwd)));
        s
    }

    #[test]
    fn matches_exact_then_ancestor_but_never_home() {
        let home = Path::new("/h/u");
        let mut agent = summary("agent", "/h/u/app/sub", 0);
        agent.is_subagent = true;
        let all = vec![
            summary("home", "/h/u", 1),
            summary("old", "/h/u/app", 9),
            summary("wt", "/h/u/app/.claude/worktrees/x", 5),
            summary("above-home", "/h", 1),
            agent,
        ];
        let find = |dir: &str| {
            sessions_for_dir(&all, Path::new(dir), home).map(|m| {
                let ids: Vec<_> = m.sessions.iter().map(|s| s.session_id.clone()).collect();
                (m.dir.display().to_string(), ids.join(","))
            })
        };
        let hit = |dir: &str, ids: &str| Some((dir.to_string(), ids.to_string()));
        assert_eq!(find("/h/u/app"), hit("/h/u/app", "wt,old"));
        assert_eq!(find("/h/u/app/sub/deep"), hit("/h/u/app", "wt,old"));
        assert_eq!(
            find("/h/u/app/.claude/worktrees/x"),
            hit("/h/u/app/.claude/worktrees/x", "wt")
        );
        assert_eq!(find("/h/u"), hit("/h/u", "home"));
        assert_eq!(find("/h/u/other"), None);
        assert_eq!(find("/elsewhere"), None);
        assert_eq!(
            project_for_dir(&all, Path::new("/h/u/app/.claude/worktrees/x"), home),
            PathBuf::from("/h/u/app")
        );
    }

    #[test]
    fn empty_sessions_decide_neither_the_directory_nor_the_project() {
        let home = Path::new("/h/u");
        let mut garbage = summary("garbage", "/h/u/proj", 0);
        (garbage.api_calls, garbage.project_root) = (0, None);
        let mut deeper = summary("quit", "/h/u/proj/sub", 1);
        deeper.api_calls = 0;
        let mut all = vec![garbage, deeper, summary("real", "/h/u/proj", 9)];
        let sub = Path::new("/h/u/proj/sub/deeper");
        let found = sessions_for_dir(&all, sub, home).unwrap();
        assert_eq!(found.dir, Path::new("/h/u/proj"));
        assert_eq!(project_for_dir(&all, sub, home), Path::new("/h/u/proj"));
        all.pop();
        let found = sessions_for_dir(&all, sub, home).unwrap();
        assert_eq!(found.dir, Path::new("/h/u/proj/sub"));
    }

    #[test]
    fn a_renamed_directory_keeps_its_claude_sessions() {
        let tmp = tempfile::tempdir().unwrap();
        let home = &listed_path(tmp.path());
        let new = home.join("cviz");
        fs::create_dir(&new).unwrap();
        let folder = home.join(".claude/projects").join(encode_project_dir(&new));
        let session = |name: &str, cwd: &Path, age| {
            let path = folder.join(name);
            summary(path.to_str().unwrap(), cwd.to_str().unwrap(), age)
        };
        let old = home.join("context-viz");
        let roots = |all: &[SessionSummary]| -> Vec<PathBuf> {
            all.iter()
                .map(|s| s.project_root.clone().unwrap())
                .collect()
        };
        let count = |all: &[SessionSummary], dir: &Path| {
            sessions_for_dir(all, dir, home).map_or(0, |m| m.sessions.len())
        };

        // Only old sessions: found from the new directory, and grouped under the old name as
        // long as nobody looked for a directory that the folder is named after.
        let mut agent = session("b/subagents/agent-1.jsonl", &old.join("src"), 3);
        agent.is_subagent = true;
        let mut all = vec![
            session("a.jsonl", &old, 1),
            session("b.jsonl", &old, 2),
            agent,
        ];
        unify_renamed_roots(&mut all);
        assert_eq!(roots(&all), vec![old.clone(); 3]);
        assert_eq!(count(&all, &new), 2);
        assert_eq!(project_for_dir(&all, &new, home), old);
        let mut dirs = FolderDirs::default();
        let mut probed = all.clone();
        for s in &mut probed {
            s.launch_dir = dirs.dir_of(&s.path, s.source);
        }
        unify_renamed_roots(&mut probed);
        assert_eq!(roots(&probed), vec![new.clone(); 3]);
        assert_eq!(project_for_dir(&probed, &new, home), new);

        // One session under the new name, even an older one, moves the whole project there.
        all.push(session("c.jsonl", &new, 9));
        unify_renamed_roots(&mut all);
        assert_eq!(roots(&all), vec![new.clone(); 4]);
        assert_eq!((count(&all, &new), count(&all, &old)), (3, 2));

        // A directory that merely shares the folder name keeps its own sessions.
        let (nested, dashed) = (home.join("a").join("b"), home.join("a-b"));
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir(&dashed).unwrap();
        let twins = home
            .join(".claude/projects")
            .join(encode_project_dir(&dashed));
        let twin = |name: &str, cwd: &Path| {
            let path = twins.join(name);
            summary(path.to_str().unwrap(), cwd.to_str().unwrap(), 1)
        };
        let mut all = vec![twin("x.jsonl", &nested), twin("y.jsonl", &dashed)];
        unify_renamed_roots(&mut all);
        assert_eq!(roots(&all), [nested.clone(), dashed.clone()]);
        assert_eq!((count(&all, &nested), count(&all, &dashed)), (1, 1));
    }

    #[test]
    fn finds_the_directory_a_folder_is_named_after() {
        let tmp = tempfile::tempdir().unwrap();
        let home = listed_path(tmp.path());
        // `my` leads nowhere, `my.app v2` does.
        fs::create_dir_all(home.join("my").join("other")).unwrap();
        fs::create_dir_all(home.join("my.app v2").join("web")).unwrap();
        let mut dirs = FolderDirs::default();
        let mut find = |dir: &Path, suffix: &str| {
            let folder = encode_project_dir(dir) + suffix;
            let file = home.join(folder).join("s.jsonl");
            dirs.dir_of(&file, SourceKind::ClaudeCode)
        };
        let web = home.join("my.app v2").join("web");
        assert_eq!(find(&web, ""), Some(web.clone()));
        assert_eq!(find(&web, "--claude-worktrees-fix"), Some(web.clone()));
        assert_eq!(find(&home.join("my").join("web"), ""), None);
        assert_eq!(find(&web, "2"), None);
    }

    #[test]
    fn labels() {
        let home = Some(Path::new("/h/u"));
        assert_eq!(project_label_from(Path::new("/h/u/x/y/z"), home), "y/z");
        assert_eq!(project_label_from(Path::new("/h/u/x"), home), "x");
        assert_eq!(project_label_from(Path::new("/h/u"), home), "~");
        assert_eq!(project_label_from(Path::new("/"), home), "/");
        assert_eq!(display_path_from(Path::new("/opt/x"), home), "/opt/x");
        assert_eq!(
            display_path_from(Path::new("/h/u/x"), home),
            Path::new("~").join("x").display().to_string()
        );
    }
}
