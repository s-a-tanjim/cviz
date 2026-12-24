//! Pure aggregation of session summaries into the figures shown on the Home page.

use super::{ScanState, SessionSummary, TokenTotals, project, scan};
use crate::model::SourceKind;
use chrono::{DateTime, Days, NaiveDate, Utc};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::Hash;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    All,
    /// Sessions whose `project_root` equals this path.
    Project(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DateRange {
    /// The last N calendar days including today.
    LastDays(u32),
    AllTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StatsFilter {
    pub scope: Scope,
    pub range: DateRange,
}

/// Counters shared by every grouping. `sessions` counts main sessions only, while tokens, cost
/// and requests include subagents.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Totals {
    pub sessions: u64,
    pub api_calls: u64,
    pub tokens: TokenTotals,
    pub cost_usd: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct OverallTotals {
    #[serde(flatten)]
    pub totals: Totals,
    pub user_prompts: u64,
    pub cache_hit_pct: f64,
}

impl std::ops::Deref for OverallTotals {
    type Target = Totals;
    fn deref(&self) -> &Totals {
        &self.totals
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DayStat {
    pub date: NaiveDate,
    #[serde(flatten)]
    pub totals: Totals,
}

impl std::ops::Deref for DayStat {
    type Target = Totals;
    fn deref(&self) -> &Totals {
        &self.totals
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProjectStat {
    /// `None` groups sessions whose agent does not record a directory.
    pub root: Option<PathBuf>,
    pub label: String,
    #[serde(flatten)]
    pub totals: Totals,
    /// Latest activity of the project's sessions, not limited to the range.
    pub last_active: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModelStat {
    pub model: String,
    #[serde(flatten)]
    pub totals: Totals,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SourceStat {
    pub source: SourceKind,
    #[serde(flatten)]
    pub totals: Totals,
}

/// A single main session worth pointing out.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SessionHighlight {
    pub path: PathBuf,
    pub title: String,
    pub project_root: Option<PathBuf>,
    /// Cost within the range, without the session's subagents.
    pub cost_usd: f64,
    /// Over the whole session, not limited to the range.
    pub peak_context_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UsageStats {
    pub filter: StatsFilter,
    /// First and last day of `daily`.
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub totals: OverallTotals,
    /// Days with at least one model request.
    pub active_days: usize,
    /// One entry per calendar day from `from` to `to`, oldest first, zero-filled.
    pub daily: Vec<DayStat>,
    /// Groupings are sorted by total tokens, largest first.
    pub projects: Vec<ProjectStat>,
    pub models: Vec<ModelStat>,
    pub sources: Vec<SourceStat>,
    pub busiest_day: Option<DayStat>,
    pub costliest_session: Option<SessionHighlight>,
    pub largest_context: Option<SessionHighlight>,
    /// Sessions in scope still waiting to be scanned; the figures will grow.
    pub pending_sessions: usize,
}

/// Aggregate `sessions` for `filter`. Activity dated after `today` is ignored.
pub fn aggregate(
    sessions: &[SessionSummary],
    filter: &StatsFilter,
    today: NaiveDate,
) -> UsageStats {
    let first_day = match filter.range {
        DateRange::LastDays(n) => today
            .checked_sub_days(Days::new(u64::from(n.max(1)) - 1))
            .unwrap_or(NaiveDate::MIN),
        DateRange::AllTime => NaiveDate::MIN,
    };
    let in_range = |day: NaiveDate| (first_day..=today).contains(&day);

    let mut totals = OverallTotals::default();
    let mut days: BTreeMap<NaiveDate, Totals> = BTreeMap::new();
    let mut projects: HashMap<Option<PathBuf>, (Totals, DateTime<Utc>)> = HashMap::new();
    let mut models: HashMap<String, Totals> = HashMap::new();
    let mut sources: HashMap<SourceKind, Totals> = HashMap::new();
    let mut costliest: Option<SessionHighlight> = None;
    let mut largest: Option<SessionHighlight> = None;
    let mut pending_sessions = 0;

    for s in sessions {
        if let Scope::Project(root) = &filter.scope
            && s.project_root.as_ref() != Some(root)
        {
            continue;
        }
        if s.is_empty() {
            continue;
        }
        pending_sessions += usize::from(s.scan_state == ScanState::Pending);

        let mut own = Totals::default();
        let mut active: BTreeSet<NaiveDate> = BTreeSet::new();
        let mut used_models: BTreeSet<&str> = BTreeSet::new();
        for b in s.buckets.iter().filter(|b| in_range(b.date)) {
            let usage = Totals {
                sessions: 0,
                api_calls: b.api_calls,
                tokens: b.tokens,
                cost_usd: b.cost_usd,
            };
            own.add(&usage);
            days.entry(b.date).or_default().add(&usage);
            entry(&mut models, &b.model).add(&usage);
            active.insert(b.date);
            used_models.insert(&b.model);
        }
        for (day, prompts) in s.prompts_by_day.iter().filter(|(d, _)| in_range(**d)) {
            totals.user_prompts += prompts;
            active.insert(*day);
        }
        // No dated activity at all: place the session on the day it was last seen.
        if s.buckets.is_empty() && s.prompts_by_day.is_empty() {
            active.extend(Some(scan::local_day(s.last_seen())).filter(|d| in_range(*d)));
        }
        if active.is_empty() {
            continue;
        }

        if !s.is_subagent {
            own.sessions = 1;
            for day in &active {
                days.entry(*day).or_default().sessions += 1;
            }
            for model in used_models {
                entry(&mut models, model).sessions += 1;
            }
            let highlight = || SessionHighlight {
                path: s.path.clone(),
                title: s.title.clone(),
                project_root: s.project_root.clone(),
                cost_usd: own.cost_usd,
                peak_context_tokens: s.peak_context_tokens,
            };
            if own.cost_usd > costliest.as_ref().map_or(0.0, |h| h.cost_usd) {
                costliest = Some(highlight());
            }
            if s.peak_context_tokens > largest.as_ref().map_or(0, |h| h.peak_context_tokens) {
                largest = Some(highlight());
            }
        }
        totals.totals.add(&own);
        sources.entry(s.source).or_default().add(&own);
        let (project, last_active) = projects
            .entry(s.project_root.clone())
            .or_insert_with(|| (Totals::default(), s.last_seen()));
        project.add(&own);
        *last_active = s.last_seen().max(*last_active);
    }

    totals.cache_hit_pct = totals.tokens.cache_hit_pct();
    let from = match filter.range {
        DateRange::LastDays(_) => first_day,
        DateRange::AllTime => days.keys().next().copied().unwrap_or(today),
    };
    let daily: Vec<DayStat> = from
        .iter_days()
        .take_while(|d| *d <= today)
        .map(|date| DayStat {
            date,
            totals: days.remove(&date).unwrap_or_default(),
        })
        .collect();

    UsageStats {
        filter: filter.clone(),
        from,
        to: today,
        totals,
        active_days: daily.iter().filter(|d| d.api_calls > 0).count(),
        busiest_day: daily
            .iter()
            .filter(|d| d.tokens.total() > 0)
            .max_by_key(|d| d.tokens.total())
            .cloned(),
        daily,
        projects: ranked(projects, |root, (totals, last_active)| ProjectStat {
            label: root
                .as_deref()
                .map_or_else(|| "(no directory)".to_string(), project::project_label),
            root,
            totals,
            last_active,
        }),
        models: ranked(models, |model, totals| ModelStat { model, totals }),
        sources: ranked(sources, |source, totals| SourceStat { source, totals }),
        costliest_session: costliest,
        largest_context: largest,
        pending_sessions,
    }
}

impl Totals {
    fn add(&mut self, o: &Self) {
        self.sessions += o.sessions;
        self.api_calls += o.api_calls;
        self.tokens += o.tokens;
        self.cost_usd += o.cost_usd;
    }
}

/// `map.entry(key)` without allocating a key that is already there.
fn entry<'m>(map: &'m mut HashMap<String, Totals>, key: &str) -> &'m mut Totals {
    if !map.contains_key(key) {
        map.insert(key.to_string(), Totals::default());
    }
    map.get_mut(key).expect("inserted above")
}

/// A grouping that can be ranked by tokens, with a name to break ties deterministically.
trait Group {
    fn rank(&self) -> (std::cmp::Reverse<u64>, &str);
}

impl Group for ProjectStat {
    fn rank(&self) -> (std::cmp::Reverse<u64>, &str) {
        (std::cmp::Reverse(self.totals.tokens.total()), &self.label)
    }
}

impl Group for ModelStat {
    fn rank(&self) -> (std::cmp::Reverse<u64>, &str) {
        (std::cmp::Reverse(self.totals.tokens.total()), &self.model)
    }
}

impl Group for SourceStat {
    fn rank(&self) -> (std::cmp::Reverse<u64>, &str) {
        (
            std::cmp::Reverse(self.totals.tokens.total()),
            self.source.short_label(),
        )
    }
}

fn ranked<K: Eq + Hash, V, G: Group>(groups: HashMap<K, V>, build: impl Fn(K, V) -> G) -> Vec<G> {
    let mut out: Vec<G> = groups.into_iter().map(|(k, v)| build(k, v)).collect();
    out.sort_by(|a, b| a.rank().cmp(&b.rank()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::UsageBucket;
    use crate::usage::roots::SessionFile;

    fn day(d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 5, d).unwrap()
    }

    /// A session with one single-request bucket per `(day, input tokens)`; cost = tokens.
    fn session(name: &str, root: Option<&str>, usage: &[(u32, u64)]) -> SessionSummary {
        let file = SessionFile {
            path: name.into(),
            filed_as: name.into(),
            source: SourceKind::ClaudeCode,
            size_bytes: 1,
            modified: day(1).and_hms_opt(12, 0, 0).unwrap().and_utc(),
            is_subagent: false,
        };
        let mut s = SessionSummary::stub(&file, ScanState::Full);
        s.project_root = root.map(PathBuf::from);
        for &(d, input) in usage {
            s.buckets.push(UsageBucket {
                date: day(d),
                model: "m".into(),
                tokens: TokenTotals {
                    input,
                    ..TokenTotals::default()
                },
                cost_usd: input as f64,
                api_calls: 1,
            });
            s.api_calls += 1;
            s.prompts_by_day.insert(day(d), 2);
            s.peak_context_tokens = s.peak_context_tokens.max(input);
        }
        s
    }

    fn run(sessions: &[SessionSummary], scope: Scope, range: DateRange) -> UsageStats {
        aggregate(sessions, &StatsFilter { scope, range }, day(20))
    }

    fn sample() -> Vec<SessionSummary> {
        let mut agent = session("agent", Some("/w/a"), &[(20, 50)]);
        agent.is_subagent = true;
        agent.prompts_by_day.clear();
        let mut other = session("other", None, &[(13, 7)]);
        other.source = SourceKind::Antigravity;
        other.buckets[0].model = "n".into();
        vec![
            session("one", Some("/w/a"), &[(1, 1000), (18, 10), (20, 20)]),
            agent,
            session("two", Some("/w/b"), &[(20, 40), (21, 9999)]),
            other,
        ]
    }

    #[test]
    fn range_is_zero_filled_and_inclusive() {
        let st = run(&sample(), Scope::All, DateRange::LastDays(7));
        assert_eq!((st.from, st.to, st.daily.len()), (day(14), day(20), 7));
        let tokens: Vec<_> = st.daily.iter().map(|d| d.tokens.total()).collect();
        assert_eq!(tokens, [0, 0, 0, 0, 10, 0, 110]);
        assert_eq!(st.active_days, 2);
        // The subagent adds tokens but is not a session of its own.
        assert_eq!((st.totals.sessions, st.totals.api_calls), (2, 4));
        assert_eq!(st.totals.user_prompts, 6);
        assert_eq!(st.daily[6].sessions, 2);
        assert_eq!(st.busiest_day.unwrap().date, day(20));
        assert_eq!(st.costliest_session.unwrap().title, "two");
        assert_eq!(
            run(&sample(), Scope::All, DateRange::LastDays(8))
                .totals
                .sessions,
            3
        );
    }

    #[test]
    fn all_time_starts_at_first_activity_and_ignores_the_future() {
        let st = run(&sample(), Scope::All, DateRange::AllTime);
        assert_eq!((st.from, st.daily.len()), (day(1), 20));
        assert_eq!(st.totals.tokens.total(), 1127);
        let sum: u64 = st.daily.iter().map(|d| d.tokens.total()).sum();
        assert_eq!(sum, 1127);
        let projects: Vec<_> = st
            .projects
            .iter()
            .map(|p| (p.label.as_str(), p.totals.tokens.total(), p.totals.sessions))
            .collect();
        assert_eq!(
            projects,
            [("w/a", 1080, 1), ("w/b", 40, 1), ("(no directory)", 7, 1)]
        );
        assert_eq!((st.models.len(), st.sources.len()), (2, 2));
        assert_eq!(st.models[0].totals.sessions, 2);
    }

    #[test]
    fn project_scope_and_empty_input() {
        let st = run(&sample(), Scope::Project("/w/b".into()), DateRange::AllTime);
        assert_eq!((st.totals.tokens.total(), st.projects.len()), (40, 1));

        for range in [DateRange::AllTime, DateRange::LastDays(30)] {
            let st = run(&[], Scope::All, range);
            assert_eq!((st.totals.sessions, st.active_days), (0, 0));
            assert!(!st.daily.is_empty() && st.busiest_day.is_none());
        }
    }

    #[test]
    fn sessions_without_usage_count_on_their_last_day() {
        let mut stub = session("stub", None, &[]);
        stub.scan_state = ScanState::Pending;
        let st = run(&[stub.clone()], Scope::All, DateRange::AllTime);
        assert_eq!((st.totals.sessions, st.pending_sessions), (1, 1));
        let st = run(&[stub], Scope::All, DateRange::LastDays(7));
        assert_eq!((st.totals.sessions, st.pending_sessions), (0, 1));
    }

    #[test]
    fn cache_hit_percentage() {
        let mut s = session("s", None, &[(20, 25)]);
        s.buckets[0].tokens.cache_read = 60;
        s.buckets[0].tokens.cache_write = 15;
        s.buckets[0].tokens.output = 500;
        let st = run(&[s], Scope::All, DateRange::LastDays(1));
        assert_eq!(st.totals.cache_hit_pct, 60.0);
    }
}
