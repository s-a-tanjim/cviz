use crate::model::{DiscoveredSession, SourceKind};
use chrono::{DateTime, Utc};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// Default directory where `cviz proxy` stores JSONL captures.
pub fn default_captures_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("cviz")
        .join("captures")
}

/// Discover local agent session logs across Claude Code, Codex CLI, Gemini CLI,
/// Antigravity, OpenCode, and `cviz` proxy captures, sorted newest-first.
pub fn discover_local_sessions(max_results: usize) -> Vec<DiscoveredSession> {
    let mut found = Vec::new();
    let Some(home) = dirs::home_dir() else {
        return found;
    };

    // 1. Claude Code: ~/.claude/projects/**/*.jsonl
    scan_dir(
        &home.join(".claude").join("projects"),
        SourceKind::ClaudeCode,
        4,
        |p| has_ext(p, "jsonl") && !is_subagent_noise(p),
        &mut found,
    );

    // 2. Codex CLI: ~/.codex/sessions/**/*.jsonl
    scan_dir(
        &home.join(".codex").join("sessions"),
        SourceKind::Codex,
        5,
        |p| has_ext(p, "jsonl"),
        &mut found,
    );

    // 3. Gemini CLI: ~/.gemini/tmp/**/chats/*.json
    scan_dir(
        &home.join(".gemini").join("tmp"),
        SourceKind::GeminiCli,
        5,
        |p| has_ext(p, "json") && p.to_string_lossy().contains("chats"),
        &mut found,
    );

    // 4. Antigravity: ~/.gemini/antigravity/brain/*/.system_generated/logs/transcript.jsonl
    scan_dir(
        &home.join(".gemini").join("antigravity").join("brain"),
        SourceKind::Antigravity,
        4,
        |p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == "transcript.jsonl")
        },
        &mut found,
    );

    // 5. OpenCode: ~/.local/share/opencode/storage/session/**/*.json
    let opencode_root = dirs::data_local_dir()
        .unwrap_or_else(|| home.join(".local/share"))
        .join("opencode")
        .join("storage")
        .join("session");
    scan_dir(
        &opencode_root,
        SourceKind::OpenCode,
        4,
        |p| has_ext(p, "json"),
        &mut found,
    );

    // 6. cviz proxy captures
    scan_dir(
        &default_captures_dir(),
        SourceKind::ProxyCapture,
        2,
        |p| has_ext(p, "jsonl"),
        &mut found,
    );

    found.sort_by_key(|a| std::cmp::Reverse(a.modified));
    found.truncate(max_results);
    found
}

fn scan_dir<F>(
    root: &Path,
    source: SourceKind,
    max_depth: usize,
    predicate: F,
    out: &mut Vec<DiscoveredSession>,
) where
    F: Fn(&Path) -> bool,
{
    if !root.exists() {
        return;
    }

    for entry in WalkDir::new(root)
        .max_depth(max_depth)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        if !predicate(path) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.len() == 0 {
            continue;
        }
        let modified = meta.modified().ok().map(DateTime::<Utc>::from);
        let title = build_friendly_title(path, source);

        out.push(DiscoveredSession {
            source,
            path: path.to_path_buf(),
            title,
            modified,
            size_bytes: meta.len(),
        });
    }
}

fn has_ext(path: &Path, ext: &str) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

fn is_subagent_noise(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("agent-"))
}

fn build_friendly_title(path: &Path, source: SourceKind) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("session");
    let parent = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str());

    match source {
        SourceKind::ClaudeCode => {
            if let Some(proj) = parent {
                let short_id: String = stem.chars().take(8).collect();
                format!("{proj} / {short_id}")
            } else {
                stem.to_string()
            }
        }
        SourceKind::Antigravity => {
            // ~/.gemini/antigravity/brain/<conv-id>/.system_generated/logs/transcript.jsonl
            path.ancestors()
                .nth(3)
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str())
                .map(|id| format!("conv-{}", &id[..id.len().min(8)]))
                .unwrap_or_else(|| stem.to_string())
        }
        _ => {
            if let Some(p) = parent {
                format!("{p}/{stem}")
            } else {
                stem.to_string()
            }
        }
    }
}
