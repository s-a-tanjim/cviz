//! State and behaviour of the Home screen.

use crate::tui::app::{App, Motion, Place};
use crate::tui::library::LARGE_SESSION;
use crate::usage::SessionSummary;
use crate::usage::stats::{DateRange, DayStat, Scope, UsageStats};
use chrono::NaiveDate;
use ratatui::widgets::ListState;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeFocus {
    Here,
    Usage,
    Projects,
    Models,
}

impl HomeFocus {
    const ALL: [HomeFocus; 4] = [Self::Here, Self::Usage, Self::Projects, Self::Models];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metric {
    Tokens,
    Cost,
}

/// Selectable time ranges with their labels.
pub const RANGES: [(&str, DateRange); 4] = [
    ("7d", DateRange::LastDays(7)),
    ("30d", DateRange::LastDays(30)),
    ("90d", DateRange::LastDays(90)),
    ("all", DateRange::AllTime),
];

pub struct Home {
    focus: HomeFocus,
    /// `None` until toggled: this project if there is one, else everything.
    this_project: Option<bool>,
    pub range: usize,
    pub metric: Metric,
    /// Selected column of the chart, counted from the most recent one.
    pub day_cursor: Option<usize>,

    /// Selected session of this directory; `None` is the newest.
    selected: Option<PathBuf>,
    pub here_state: ListState,
    pub project_selected: usize,
    pub project_state: ListState,
    pub model_selected: usize,
    pub model_state: ListState,
}

impl Default for Home {
    fn default() -> Self {
        Self {
            focus: HomeFocus::Here,
            this_project: None,
            range: 1,
            metric: Metric::Tokens,
            day_cursor: None,
            selected: None,
            here_state: ListState::default(),
            project_selected: 0,
            project_state: ListState::default(),
            model_selected: 0,
            model_state: ListState::default(),
        }
    }
}

/// One column of the usage chart: a day, or several when a range doesn't fit otherwise.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChartBucket {
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub tokens: u64,
    pub cost_usd: f64,
    pub api_calls: u64,
}

/// Sum `daily` into at most `columns` buckets of whole weeks if need be. Buckets are counted
/// back from the last day, so only the oldest one can be partial. Also returns the bucket size
/// in days.
pub fn chart_buckets(daily: &[DayStat], columns: usize) -> (Vec<ChartBucket>, usize) {
    if columns == 0 || daily.is_empty() {
        return (Vec::new(), 1);
    }
    let size = match daily.len() {
        n if n <= columns => 1,
        n => n.div_ceil(columns).next_multiple_of(7),
    };
    let mut buckets: Vec<ChartBucket> = daily
        .rchunks(size)
        .map(|days| ChartBucket {
            from: days[0].date,
            to: days[days.len() - 1].date,
            tokens: days.iter().map(|d| d.tokens.total()).sum(),
            cost_usd: days.iter().map(|d| d.cost_usd).sum(),
            api_calls: days.iter().map(|d| d.api_calls).sum(),
        })
        .collect();
    buckets.reverse();
    (buckets, size)
}

impl App {
    /// Whether the usage panel counts this directory's project only.
    pub fn usage_here(&self) -> bool {
        let here = self.library.here();
        here.project.is_some() && self.home.this_project.unwrap_or(true)
    }

    pub fn set_usage_here(&mut self, here: bool) {
        if here && self.library.here().project.is_none() {
            self.notify("No sessions in this directory yet");
            return;
        }
        self.home.this_project = Some(here);
        self.home.model_selected = 0;
    }

    pub fn set_usage_range(&mut self, range: usize) {
        self.home.range = range % RANGES.len();
        self.home.day_cursor = None;
    }

    pub fn toggle_usage_metric(&mut self) {
        self.home.metric = match self.home.metric {
            Metric::Tokens => Metric::Cost,
            Metric::Cost => Metric::Tokens,
        };
    }

    pub fn usage_stats(&self) -> Arc<UsageStats> {
        let scope = match &self.library.here().project {
            Some(project) if self.usage_here() => Scope::Project(project.clone()),
            _ => Scope::All,
        };
        self.library.stats(scope, RANGES[self.home.range].1)
    }

    /// Stats over all projects in the selected range, for the projects list.
    pub fn project_stats(&self) -> Arc<UsageStats> {
        self.library.all_stats(RANGES[self.home.range].1)
    }

    /// Focused panel. Falls through to the next one if it is empty.
    pub fn home_focus(&self) -> HomeFocus {
        let shown = self.home_panels();
        if shown.contains(&self.home.focus) {
            self.home.focus
        } else {
            shown[0]
        }
    }

    fn home_panels(&self) -> Vec<HomeFocus> {
        HomeFocus::ALL
            .into_iter()
            .filter(|panel| match panel {
                HomeFocus::Here => !self.library.here().sessions.is_empty(),
                HomeFocus::Usage => true,
                HomeFocus::Projects => !self.project_stats().projects.is_empty(),
                HomeFocus::Models => !self.usage_stats().models.is_empty(),
            })
            .collect()
    }

    /// Go to the lists of projects and models, or from there back to the usage panel. Where
    /// there isn't room for both, this is also what is shown.
    pub fn toggle_home_lists(&mut self) {
        self.home.focus = match self.home_focus() {
            HomeFocus::Projects | HomeFocus::Models => HomeFocus::Usage,
            HomeFocus::Here | HomeFocus::Usage => HomeFocus::Projects,
        };
    }

    pub fn focus_home(&mut self, panel: HomeFocus) {
        self.home.focus = panel;
    }

    pub fn cycle_home_focus(&mut self, forward: bool) {
        let shown = self.home_panels();
        let here = self.home_focus();
        let at = shown.iter().position(|p| *p == here).unwrap_or(0);
        let step = if forward { 1 } else { shown.len() - 1 };
        self.home.focus = shown[(at + step) % shown.len()];
    }

    /// Row of the selected session in this directory's list.
    pub fn home_selected_row(&self) -> usize {
        let here = self.library.here();
        let sessions = self.library.sessions();
        self.home
            .selected
            .as_ref()
            .and_then(|path| {
                here.sessions
                    .iter()
                    .position(|&i| sessions[i].path == *path)
            })
            .or_else(|| self.library.newest_here())
            .unwrap_or(0)
    }

    pub fn home_selection(&self) -> Option<&SessionSummary> {
        let row = self.home_selected_row();
        let index = *self.library.here().sessions.get(row)?;
        self.library.sessions().get(index)
    }

    pub fn select_home_row(&mut self, row: usize) {
        let here = self.library.here();
        self.home.selected = here
            .sessions
            .get(row)
            .map(|&i| self.library.sessions()[i].path.clone());
    }

    /// Move the chart's cursor; the first press selects the most recent column.
    pub fn move_day_cursor(&mut self, later: bool) {
        self.home.focus = HomeFocus::Usage;
        let Some(columns) = self.hit_map.usage_chart.map(|c| c.columns) else {
            return;
        };
        self.home.day_cursor = Some(match self.home.day_cursor {
            None => 0,
            Some(at) => {
                let step = Motion::By(if later { -1 } else { 1 });
                step.apply(at, 1, columns.saturating_sub(1))
            }
        });
    }

    pub fn home_activate(&mut self) {
        match self.home_focus() {
            HomeFocus::Here => {
                if let Some(path) = self.home_selection().map(|s| s.path.clone()) {
                    self.open_summary(&path);
                }
            }
            HomeFocus::Usage => {
                let project = self
                    .usage_here()
                    .then(|| self.library.here().project.clone());
                self.browse(project, "");
            }
            HomeFocus::Projects => {
                let stats = self.project_stats();
                if let Some(p) = stats.projects.get(self.home.project_selected) {
                    self.browse(Some(p.root.clone()), "");
                }
            }
            HomeFocus::Models => {
                let project = self
                    .usage_here()
                    .then(|| self.library.here().project.clone());
                let stats = self.usage_stats();
                if let Some(m) = stats.models.get(self.home.model_selected) {
                    self.browse(project, &m.model);
                }
            }
        }
    }

    /// Load the current directory's newest session without getting in the way. Called whenever
    /// the index has news, until it is clear which session that is.
    pub(super) fn preload_newest_here(&mut self) {
        if !self.auto_open {
            return;
        }
        let final_answer = !self.library.is_scanning();
        // Never replace a session under the user's eyes.
        if self.has_session() && self.place == Place::Session {
            self.auto_open = false;
            return;
        }
        let newest = (self.library.settled_newest_here()).map(|s| (s.path.clone(), s.size_bytes));
        let Some((path, size)) = newest else {
            self.auto_open = !final_answer;
            if final_answer && let Some(e) = self.preload_error.take() {
                self.notify_error(e);
            }
            return;
        };
        if self.is_open(&path) || size > LARGE_SESSION {
            // Much memory is only spent on request.
            self.auto_open = !final_answer;
        } else if !self.is_preloading(&path) {
            self.preload(path);
        }
    }

    pub fn toggle_empty_here(&mut self) {
        self.library.show_empty = !self.library.show_empty;
        self.notify(if self.library.show_empty {
            "Empty sessions shown"
        } else {
            "Empty sessions hidden"
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::stats::Totals;

    #[test]
    fn long_ranges_become_weeks_that_end_today() {
        let first = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        let days: Vec<DayStat> = first
            .iter_days()
            .take(90)
            .map(|date| DayStat {
                date,
                totals: Totals {
                    api_calls: 1,
                    ..Totals::default()
                },
            })
            .collect();
        let (buckets, size) = chart_buckets(&days, 90);
        assert_eq!((buckets.len(), size), (90, 1));
        let (buckets, size) = chart_buckets(&days, 60);
        assert_eq!((buckets.len(), size), (13, 7));
        assert_eq!(buckets[12].to, days[89].date);
        assert_eq!((buckets[12].api_calls, buckets[0].api_calls), (7, 6));
        for columns in 1..90 {
            let (buckets, _) = chart_buckets(&days, columns);
            assert!(buckets.len() <= columns);
            assert_eq!(buckets.iter().map(|b| b.api_calls).sum::<u64>(), 90);
        }
        assert!(chart_buckets(&days, 0).0.is_empty());
    }
}
