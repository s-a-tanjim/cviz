//! What cost the most over a whole session, and could have cost less.

use crate::analysis::{LintContext, Severity, is_reading_tool};
use crate::history::{BlockLife, History, LossCause};
use crate::model::{BlockCategory, Session, format_tokens};
use std::collections::{BTreeMap, HashSet};

/// Share of the session's cost below which something is not worth reading about.
const WORTH_IT: f64 = 0.005;
/// Output from this size on is worth shortening.
const LARGE: usize = 3_000;

#[derive(Debug, Clone, PartialEq)]
pub struct SessionIssue {
    pub severity: Severity,
    pub title: String,
    pub detail: String,
    pub advice: String,
    /// What it cost, estimated. Issues can overlap, so these don't add up.
    pub cost: f64,
    /// The turn to look at, counted from 0, and the block if there is one to blame.
    pub turn: usize,
    pub block: Option<usize>,
}

/// The issues of a session, most expensive first.
pub fn session_issues(
    session: &Session,
    history: &History,
    context: &LintContext,
) -> Vec<SessionIssue> {
    let mut issues = lost_caches(session, history);
    let (repeated, copies) = repeated_reads(history);
    issues.extend(repeated);
    let total: f64 = history.turns.iter().map(|t| t.cost).sum();
    issues.extend(large_outputs(history, &copies, total * WORTH_IT));
    issues.extend(unused_tools(history, context));

    issues.retain(|i| i.cost > 0.0 && i.cost >= total * WORTH_IT);
    for issue in &mut issues {
        issue.severity = match issue.cost / total {
            share if share >= 0.05 => Severity::Error,
            share if share >= 0.015 => Severity::Warning,
            _ => Severity::Info,
        };
    }
    issues.sort_by(|a, b| b.cost.total_cmp(&a.cost));
    issues
}

fn times(n: usize) -> String {
    match n {
        1 => "once".to_string(),
        2 => "twice".to_string(),
        n => format!("{n} times"),
    }
}

/// One issue per cause, about the turn where it cost the most.
fn lost_caches(session: &Session, history: &History) -> Vec<SessionIssue> {
    struct Losses {
        turns: usize,
        tokens: usize,
        cost: f64,
        worst: (f64, usize),
    }
    let mut causes: BTreeMap<(u8, String), Losses> = BTreeMap::new();
    for (at, facts) in history.turns.iter().enumerate() {
        let Some(loss) = &facts.loss else { continue };
        let key = match loss.cause {
            LossCause::Changed(block) => (0, session.turns[at].blocks[block].label.clone()),
            LossCause::ModelSwitch => (1, String::new()),
            LossCause::Idle(_) => (2, String::new()),
            LossCause::Unknown => (3, String::new()),
        };
        let all = causes.entry(key).or_insert(Losses {
            turns: 0,
            tokens: 0,
            cost: 0.0,
            worst: (-1.0, at),
        });
        all.turns += 1;
        all.tokens += loss.tokens;
        all.cost += loss.cost;
        if loss.cost > all.worst.0 {
            all.worst = (loss.cost, at);
        }
    }
    let issue = |((kind, label), all): ((u8, String), Losses)| {
        let (n, turn) = (times(all.turns), all.worst.1);
        let (title, why, advice) = match kind {
            0 => (
                format!("Cache lost {n} because a block changed: {label}"),
                "Everything after a changed block has to be processed again",
                "Keep what changes, like times and git status, at the end of the prompt.",
            ),
            1 => (
                format!("Cache lost {n} by switching the model"),
                "Each model has its own cache",
                "Switch right after a compaction, when there is little to process again.",
            ),
            2 => (
                format!("Cache lost {n} after a pause"),
                "Nothing was sent for longer than the cache lives",
                "Compact before a long break. A smaller window costs less to pick up again.",
            ),
            _ => (
                format!("Cache lost {n}, cause unknown"),
                "Nothing in the transcript explains it",
                "The system prompt or tools may have changed. `cviz proxy --tui` shows requests \
                 as they are sent.",
            ),
        };
        let where_ = match all.turns {
            1 => format!("in turn {}", turn + 1),
            _ => format!("most in turn {}", turn + 1),
        };
        SessionIssue {
            severity: Severity::Info,
            title,
            detail: format!(
                "{why}: {} tokens in all, {where_}.",
                format_tokens(all.tokens)
            ),
            advice: advice.to_string(),
            cost: all.cost,
            turn,
            block: match history.turns[turn].loss.as_ref().map(|l| &l.cause) {
                Some(LossCause::Changed(block)) => Some(*block),
                _ => None,
            },
        }
    };
    causes.into_iter().map(issue).collect()
}

fn about(life: &BlockLife) -> (usize, Option<usize>) {
    (life.last_turn(), Some(life.last_index))
}

fn costliest<'a>(lives: &[&'a BlockLife]) -> &'a BlockLife {
    let first = lives[0];
    (lives.iter()).fold(first, |a, b| if b.cost > a.cost { b } else { a })
}

/// Files read again while an earlier read was in the window, and which blocks those reads are.
fn repeated_reads(history: &History) -> (Vec<SessionIssue>, HashSet<usize>) {
    let mut files: BTreeMap<&str, Vec<(usize, &BlockLife)>> = BTreeMap::new();
    for (i, life) in history.lives.iter().enumerate() {
        if life.category == BlockCategory::ToolResult
            && is_reading_tool(life.tool.as_deref())
            && let Some(path) = &life.path
        {
            files.entry(path).or_default().push((i, life));
        }
    }
    let mut copies = HashSet::new();
    let mut issues = Vec::new();
    for (path, reads) in files {
        let again: Vec<&BlockLife> = (1..reads.len())
            .filter(|&n| {
                let entered = reads[n].1.first_turn();
                reads[..n].iter().any(|(_, l)| l.is_in(entered))
            })
            .map(|n| {
                copies.insert(reads[n].0);
                reads[n].1
            })
            .collect();
        if again.is_empty() {
            continue;
        }
        let tokens: usize = again.iter().map(|l| l.tokens).sum();
        let (turn, block) = about(costliest(&again));
        issues.push(SessionIssue {
            severity: Severity::Info,
            title: format!("Read again {}: {path}", times(again.len())),
            detail: format!(
                "An earlier read was still in the window. The later ones added {} tokens.",
                format_tokens(tokens)
            ),
            advice: "Read only the lines that are needed, or compact once the file has changed."
                .to_string(),
            cost: again.iter().map(|l| l.cost).sum(),
            turn,
            block,
        });
    }
    (issues, copies)
}

/// Outputs that cost at least `alone` one by one, the others added up by tool.
fn large_outputs(history: &History, copies: &HashSet<usize>, alone: f64) -> Vec<SessionIssue> {
    const ADVICE: &str =
        "Filter or shorten such output, or let a subagent read it and report back.";
    let large = (history.lives.iter().enumerate())
        .filter(|(i, l)| {
            l.category == BlockCategory::ToolResult
                && l.tokens >= LARGE
                && l.turns() >= 3
                && !copies.contains(i)
        })
        .map(|(_, l)| l);
    let (single, small): (Vec<&BlockLife>, Vec<_>) = large.partition(|l| l.cost >= alone);
    let mut issues: Vec<SessionIssue> = (single.into_iter())
        .map(|life| {
            let (turn, block) = about(life);
            let title = format!(
                "Large output kept for {} turns: {}",
                life.turns(),
                life.label
            );
            SessionIssue {
                severity: Severity::Info,
                title,
                detail: format!(
                    "{} tokens, sent with every request from turn {} to {}.",
                    format_tokens(life.tokens),
                    life.first_turn() + 1,
                    life.last_turn() + 1
                ),
                advice: ADVICE.to_string(),
                cost: life.cost,
                turn,
                block,
            }
        })
        .collect();
    let mut tools: BTreeMap<&str, Vec<&BlockLife>> = BTreeMap::new();
    for life in small {
        let tool = life.tool.as_deref().unwrap_or("tools");
        tools.entry(tool).or_default().push(life);
    }
    issues.extend(tools.into_iter().map(|(tool, outputs)| {
        let (turn, block) = about(costliest(&outputs));
        let sum: usize = outputs.iter().map(|l| l.tokens).sum();
        let stays: usize = outputs.iter().map(|l| l.turns()).sum();
        SessionIssue {
            severity: Severity::Info,
            title: format!("Large outputs of `{tool}`, {} in all", outputs.len()),
            detail: format!(
                "Each has {} tokens or more, {} together, and stayed for {} turns on average.",
                format_tokens(LARGE),
                format_tokens(sum),
                stays / outputs.len()
            ),
            advice: ADVICE.to_string(),
            cost: outputs.iter().map(|l| l.cost).sum(),
            turn,
            block,
        }
    }));
    issues
}

fn unused_tools(history: &History, context: &LintContext) -> Vec<SessionIssue> {
    let mut servers: BTreeMap<&str, Vec<&BlockLife>> = BTreeMap::new();
    for life in &history.lives {
        let unused = (life.tool.as_deref()).is_some_and(|t| !context.was_called(t));
        if life.category == BlockCategory::ToolDefs && unused {
            let server = life.group.as_deref().unwrap_or("tools");
            servers.entry(server).or_default().push(life);
        }
    }
    let issue = |(server, unused): (&str, Vec<&BlockLife>)| {
        let (turn, block) = about(costliest(&unused));
        let tokens: usize = unused.iter().map(|l| l.tokens).sum();
        SessionIssue {
            severity: Severity::Info,
            title: format!("{} tools of `{server}` were never called", unused.len()),
            detail: format!(
                "Their definitions add {} tokens to every request.",
                format_tokens(tokens)
            ),
            advice: format!(
                "Turn off what you don't need from `{server}`, or load its tools on demand."
            ),
            cost: unused.iter().map(|l| l.cost).sum(),
            turn,
            block,
        }
    };
    (servers.into_iter())
        .filter(|(_, unused)| unused.len() >= 3)
        .map(issue)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::build_demo_session;

    #[test]
    fn the_demo_wastes_in_every_way() {
        let session = build_demo_session();
        let history = History::of(&session);
        let issues = session_issues(&session, &history, &LintContext::of(&session));
        assert!(issues.is_sorted_by(|a, b| a.cost >= b.cost));
        let find = |start: &str| {
            let found = issues.iter().find(|i| i.title.starts_with(start));
            found.unwrap_or_else(|| panic!("no {start}: {issues:#?}"))
        };
        let lost = find("Cache lost once because a block changed");
        assert_eq!((lost.turn, lost.block), (3, Some(2)));
        assert!((lost.cost - history.turns[3].loss.as_ref().unwrap().cost).abs() < 1e-9);
        assert!(find("Read again").title.contains("Cargo.lock"));
        assert!(find("Large output").title.contains("RUST_LOG=trace"));
        assert!(find("17 tools of `mcp:github`").cost > 0.0);
        for issue in &issues {
            let blocks = &session.turns[issue.turn].blocks;
            assert!(issue.block.is_none_or(|b| b < blocks.len()));
        }
    }
}
