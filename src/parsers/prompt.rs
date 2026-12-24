//! What the user typed, as opposed to what agents wrap around it. Titles and prompt previews
//! come from here, so a session is called the same wherever it shows up.

use crate::model::truncate_str;

pub const PROMPT_CHARS: usize = 400;
pub const TITLE_CHARS: usize = 100;

/// Elements the harness injects into user messages; dropped with their content.
const NOISE_TAGS: &[&str] = &[
    "command-name",
    "command-message",
    "command-args",
    "command-contents",
    "local-command-stdout",
    "local-command-stderr",
    "local-command-caveat",
    "bash-input",
    "bash-stdout",
    "bash-stderr",
    "system-reminder",
    "task-notification",
    "ide_opened_file",
    "ide_selection",
    "ide_diagnostics",
    "fork-boilerplate",
    "artifact-content-authored-by",
    "environment_context",
    "codex_internal_context",
    "user_instructions",
    "permissions",
    "turn_aborted",
    "skill",
    "image",
    "send_user_message_question_reply",
    "ADDITIONAL_METADATA",
    "USER_SETTINGS_CHANGE",
];

const NOISE_PREFIXES: &[&str] = &[
    "Caveat:",
    "[Request interrupted",
    "# AGENTS.md instructions",
];

/// If `s` starts with `<tag ...>`, the content after that opening tag.
fn after_open_tag<'a>(s: &'a str, tag: &str) -> Option<&'a str> {
    let rest = s.strip_prefix('<')?.strip_prefix(tag)?;
    // A longer tag name (`skills` for `skill`) is a different element. Attribute-like suffixes
    // (`artifact-content-authored-by-other`) are not worth telling apart.
    rest.starts_with(['>', ' ', '\n', '-']).then_some(())?;
    rest.split_once('>').map(|(_, body)| body)
}

/// The part of a user message the user typed, on one line; `None` if it is all wrapper noise.
pub fn clean_prompt(raw: &str) -> Option<String> {
    let mut s = raw.trim_start();
    loop {
        if NOISE_PREFIXES.iter().any(|p| s.starts_with(p)) {
            return None;
        }
        if let Some(body) = after_open_tag(s, "USER_REQUEST") {
            s = body.split("</USER_REQUEST>").next().unwrap_or(body);
        } else if let Some(body) = after_open_tag(s, "pasted_content") {
            s = body;
        } else if let Some((tag, body)) = NOISE_TAGS
            .iter()
            .find_map(|t| Some((t, after_open_tag(s, t)?)))
        {
            // Skip to the end of the element; unclosed means the rest is noise too.
            let (_, rest) = body.split_once(&format!("</{tag}"))?;
            s = rest.split_once('>')?.1;
        } else {
            break;
        }
        s = s.trim_start();
    }
    // Codex IDE extensions prepend open files and selections.
    if let Some((_, request)) = s.split_once("## My request for Codex:") {
        s = request;
    }
    let text = collapse(s, PROMPT_CHARS);
    (!text.is_empty()).then_some(text)
}

/// `/name arguments` of a slash command that was given arguments. Sessions driven by e.g.
/// `/goal <task>` have no other prompt.
pub fn command_line(raw: &str) -> Option<String> {
    let element = |tag: &str| {
        let (_, body) = raw.split_once(&format!("<{tag}>"))?;
        body.split_once(&format!("</{tag}>"))
            .map(|(text, _)| text.trim())
    };
    let (name, args) = (element("command-name")?, element("command-args")?);
    (!args.is_empty()).then(|| collapse(&format!("{name} {args}"), TITLE_CHARS))
}

/// Collapse whitespace and cut to `max` characters, reading no more of `s` than needed.
pub fn collapse(s: &str, max: usize) -> String {
    let mut out = String::new();
    for word in s.split_whitespace() {
        if out.len() > max * 4 {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    truncate_str(&out, max)
}
