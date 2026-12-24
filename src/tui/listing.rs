//! Ordering and grouping sessions for lists.

use crate::usage::SessionSummary;
use chrono::{DateTime, Utc};
use std::cmp::Reverse;
use std::collections::HashMap;
use std::path::PathBuf;

/// A project's root; `None` stands for sessions without a recorded directory.
pub type ProjectRoot = Option<PathBuf>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionSort {
    Recent,
    Tokens,
    Cost,
    PeakContext,
}

impl SessionSort {
    pub fn label(self) -> &'static str {
        match self {
            Self::Recent => "recent",
            Self::Tokens => "tokens",
            Self::Cost => "cost",
            Self::PeakContext => "peak context",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Recent => Self::Tokens,
            Self::Tokens => Self::Cost,
            Self::Cost => Self::PeakContext,
            Self::PeakContext => Self::Recent,
        }
    }

    /// Sort indices into `sessions`, largest or newest first.
    pub fn order(self, sessions: &[SessionSummary], order: &mut [usize]) {
        match self {
            Self::Recent => order.sort_by_key(|&i| Reverse(sessions[i].last_seen())),
            Self::Tokens => order.sort_by_key(|&i| Reverse(sessions[i].tokens.total())),
            Self::Cost => {
                order.sort_by(|&a, &b| sessions[b].cost_usd.total_cmp(&sessions[a].cost_usd));
            }
            Self::PeakContext => {
                let fill = |i: usize| peak_fill(&sessions[i]);
                order.sort_by(|&a, &b| fill(b).total_cmp(&fill(a)));
            }
        }
    }
}

/// A project header. Tokens and cost include subagents even while those are not listed.
#[derive(Debug, Clone)]
pub struct SessionGroup {
    pub root: ProjectRoot,
    pub sessions: usize,
    pub tokens: u64,
    pub cost_usd: f64,
    /// Fullest any of its sessions got, as a share of the window.
    pub peak_fill: f64,
    pub last_seen: DateTime<Utc>,
    pub folded: bool,
}

/// Windows differ between models, so sessions compare by share, as their gauges show it.
fn peak_fill(s: &SessionSummary) -> f64 {
    s.peak_context_tokens as f64 / s.context_limit.max(1) as f64
}

/// Group the sessions in `order` by project, keeping their order. `matching` also has those
/// that are not listed, whose usage still counts.
pub fn group_sessions(
    sessions: &[SessionSummary],
    order: &[usize],
    matching: &[usize],
    sort: SessionSort,
    folded: impl Fn(&ProjectRoot) -> bool,
) -> Vec<(SessionGroup, Vec<usize>)> {
    let mut by_root: HashMap<&ProjectRoot, (SessionGroup, Vec<usize>)> = HashMap::new();
    for &i in order {
        let s = &sessions[i];
        let (group, members) = by_root.entry(&s.project_root).or_insert_with(|| {
            let group = SessionGroup {
                root: s.project_root.clone(),
                sessions: 0,
                tokens: 0,
                cost_usd: 0.0,
                peak_fill: 0.0,
                last_seen: s.last_seen(),
                folded: folded(&s.project_root),
            };
            (group, Vec::new())
        });
        group.sessions += 1;
        group.peak_fill = group.peak_fill.max(peak_fill(s));
        group.last_seen = group.last_seen.max(s.last_seen());
        members.push(i);
    }
    for &i in matching {
        let s = &sessions[i];
        if let Some((group, _)) = by_root.get_mut(&s.project_root) {
            group.tokens += s.tokens.total();
            group.cost_usd += s.cost_usd;
            if !s.is_empty() {
                group.last_seen = group.last_seen.max(s.last_seen());
            }
        }
    }
    let mut groups: Vec<(SessionGroup, Vec<usize>)> = by_root.into_values().collect();
    groups.sort_by(|(a, _), (b, _)| {
        match sort {
            SessionSort::Recent => b.last_seen.cmp(&a.last_seen),
            SessionSort::Tokens => b.tokens.cmp(&a.tokens),
            SessionSort::Cost => b.cost_usd.total_cmp(&a.cost_usd),
            SessionSort::PeakContext => b.peak_fill.total_cmp(&a.peak_fill),
        }
        .then_with(|| a.root.cmp(&b.root))
    });
    groups
}
