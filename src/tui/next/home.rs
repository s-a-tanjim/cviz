//! The one list of sessions: this directory's first, then every other project folded.

use crate::tui::app::{App, Motion};
use crate::tui::derived::Memo;
use crate::tui::home::RANGES;
use crate::tui::input::LineInput;
use crate::tui::library::{Library, LibraryRev};
use crate::tui::listing::{ProjectRoot, SessionGroup, SessionSort, group_sessions};
use crate::tui::text::Query;
use crate::tui::widgets::model_name;
use crate::usage::project::display_path;
use crate::usage::stats::DateRange;
use crate::usage::{SessionSummary, TokenTotals};
use chrono::{NaiveDate, TimeDelta, Utc};
use ratatui::widgets::ListState;
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

pub struct SessionList {
    pub search: LineInput,
    pub typing: bool,
    pub sort: SessionSort,
    /// Also subagents, and sessions without requests.
    pub hidden: bool,
    /// Only what made up a figure on the usage page.
    pub picked: Option<Picked>,
    /// What was entered on the usage page to get here, which Esc goes back to.
    pub from_usage: Option<String>,
    /// Folds that the user changed.
    folds: HashMap<ProjectRoot, Fold>,
    /// Put this row at the top of the list the next time it is drawn.
    pub scroll_to: Option<usize>,
    /// Row the user is on; `None` is the newest usable session of this directory.
    selected: Option<Key>,
    pub state: ListState,
    view: Memo<ViewKey, SessionListView>,
}

impl Default for SessionList {
    fn default() -> Self {
        Self {
            search: LineInput::default(),
            typing: false,
            sort: SessionSort::Recent,
            hidden: false,
            picked: None,
            from_usage: None,
            folds: HashMap::new(),
            scroll_to: None,
            selected: None,
            state: ListState::default(),
            view: Memo::default(),
        }
    }
}

/// How much of a project is listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fold {
    Folded,
    /// What was active in the last day; the rest behind a row that shows it.
    Recent,
    All,
}

/// The usage of one model, as counted on the usage page.
#[derive(Debug, Clone, PartialEq)]
pub struct Picked {
    pub model: String,
    /// Only of this project.
    pub project: Option<ProjectRoot>,
    /// First day that counts, and how the range is called.
    pub since: Option<NaiveDate>,
    pub range: String,
}

impl Picked {
    /// Tokens and cost that `s` contributed, if it did.
    pub fn usage(&self, s: &SessionSummary) -> Option<(TokenTotals, f64)> {
        if (self.project.as_ref()).is_some_and(|p| *p != s.project_root) {
            return None;
        }
        let mut used = None;
        for b in &s.buckets {
            if b.model == self.model && self.since.is_none_or(|day| b.date >= day) {
                let (tokens, cost) = used.get_or_insert((TokenTotals::default(), 0.0));
                *tokens += b.tokens;
                *cost += b.cost_usd;
            }
        }
        used
    }
}

/// Identity of a row that survives sorting, filtering and index updates.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Key {
    Open,
    Session(PathBuf),
    Project(ProjectRoot),
    Older(ProjectRoot),
}

#[derive(PartialEq)]
struct ViewKey {
    library: LibraryRev,
    search: String,
    sort: SessionSort,
    hidden: bool,
    picked: Option<Picked>,
    folds: HashMap<ProjectRoot, Fold>,
    open: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Heading(&'static str),
    /// There is nothing for this directory.
    NothingHere,
    /// The session in memory, which is not one of the library's.
    Open,
    /// Index into the library's sessions.
    Session(usize),
    /// Index into [`SessionListView::projects`].
    Project(usize),
    /// Sessions of a project that are not listed for being older: which one, and how many.
    Older(usize, usize),
}

impl Row {
    pub fn is_selectable(self) -> bool {
        !matches!(self, Self::Heading(_) | Self::NothingHere)
    }
}

#[derive(Debug, Default)]
pub struct SessionListView {
    pub rows: Vec<Row>,
    pub projects: Vec<SessionGroup>,
    /// Listed sessions, including those of folded projects.
    pub shown: usize,
    /// Subagents and empty sessions that match but are not listed.
    pub hidden: usize,
}

/// Fewer older sessions than this are not worth a row that hides them.
const FEW: usize = 3;

impl SessionListView {
    fn build(library: &Library, key: &ViewKey) -> Self {
        let mut sessions = Cow::Borrowed(library.sessions());
        let query = Query::parse(&key.search);
        let filtered = !query.is_empty() || key.picked.is_some();
        let hay = (!query.is_empty()).then(|| library.haystacks());
        let mut matching: Vec<usize> = (0..sessions.len())
            .filter(|&i| hay.as_ref().is_none_or(|h| query.matches(&[&h[i]])))
            .collect();
        if let Some(picked) = &key.picked {
            // Count only what was picked, so that the rows add up to the figure.
            let sessions = sessions.to_mut();
            matching.retain(|&i| {
                let used = picked.usage(&sessions[i]);
                if let Some((tokens, cost)) = used {
                    (sessions[i].tokens, sessions[i].cost_usd) = (tokens, cost);
                }
                used.is_some()
            });
        }
        let sessions = &*sessions;
        // Subagents are part of the figure that was picked.
        let listed = |s: &SessionSummary| {
            key.hidden || key.picked.is_some() || !(s.is_subagent || s.is_empty())
        };

        let here = library.here();
        let is_here = |i: usize| {
            let s = &sessions[i];
            here.sessions.contains(&i)
                || here.project.is_some() && s.is_subagent && s.project_root == here.project
        };
        // Its empty sessions are only among `here.sessions` on request, but never elsewhere.
        let is_empty_here = |i: usize| {
            let s = &sessions[i];
            here.project.is_some() && s.is_empty() && s.project_root == here.project
        };
        let (at_home, elsewhere): (Vec<usize>, Vec<usize>) = matching
            .iter()
            .partition(|&&i| is_here(i) || is_empty_here(i));
        let mut mine: Vec<usize> = (at_home.iter().copied())
            .filter(|&i| listed(&sessions[i]))
            .collect();
        key.sort.order(sessions, &mut mine);
        let mut order: Vec<usize> = (elsewhere.iter().copied())
            .filter(|&i| listed(&sessions[i]))
            .collect();
        key.sort.order(sessions, &mut order);
        let shown = mine.len() + order.len();
        let mut view = Self {
            shown,
            hidden: matching.len() - shown,
            ..Self::default()
        };

        if key.open && !filtered {
            view.rows.extend([Row::Heading("open now"), Row::Open]);
        }
        if !mine.is_empty() {
            view.rows.push(Row::Heading("this directory"));
            view.rows.extend(mine.into_iter().map(Row::Session));
        } else if !filtered && !library.is_scanning() {
            view.rows.push(Row::NothingHere);
        }
        let projects = group_sessions(sessions, &order, &elsewhere, key.sort, |_| false);
        let yesterday = Utc::now() - TimeDelta::days(1);
        if !projects.is_empty() {
            view.rows.push(Row::Heading(if view.rows.is_empty() {
                "projects"
            } else {
                "everything else"
            }));
        }
        for (at, (mut project, mut members)) in projects.into_iter().enumerate() {
            let fold = match key.folds.get(&project.root) {
                // Hiding what was searched for would make it look like nothing matched.
                _ if filtered => Fold::All,
                Some(fold) => *fold,
                None if project.last_seen >= yesterday => Fold::Recent,
                None => Fold::Folded,
            };
            project.folded = fold == Fold::Folded;
            view.rows.push(Row::Project(at));
            let all = members.len();
            if fold == Fold::Recent {
                let is_recent = |i: &usize| sessions[*i].last_seen() >= yesterday;
                let recent = members.iter().filter(|i| is_recent(i)).count();
                if all - recent > FEW {
                    members.retain(is_recent);
                }
            }
            if !project.folded {
                let older = all - members.len();
                view.rows.extend(members.into_iter().map(Row::Session));
                if older > 0 {
                    view.rows.push(Row::Older(at, older));
                }
            }
            view.projects.push(project);
        }
        view
    }
}

impl App {
    pub(super) fn session_query(&self) -> Query {
        Query::parse(self.next.home.search.text())
    }

    /// Whether the session in memory can't be found in the library: a demo, a file from the
    /// command line, or what the proxy sees.
    fn open_is_unlisted(&self) -> bool {
        let path = self.session.source_path.as_deref();
        self.has_session() && path.is_none_or(|p| self.library.find(p).is_none())
    }

    pub(super) fn session_list(&self) -> Arc<SessionListView> {
        let list = &self.next.home;
        let key = || ViewKey {
            library: self.library.rev(),
            search: list.search.text().to_string(),
            sort: list.sort,
            hidden: list.hidden,
            picked: list.picked.clone(),
            folds: list.folds.clone(),
            open: self.open_is_unlisted(),
        };
        list.view
            .get(key(), || SessionListView::build(&self.library, &key()))
    }

    fn key_of(&self, view: &SessionListView, row: Row) -> Option<Key> {
        match row {
            Row::Heading(_) | Row::NothingHere => None,
            Row::Open => Some(Key::Open),
            Row::Session(i) => Some(Key::Session(self.library.sessions()[i].path.clone())),
            Row::Project(p) => Some(Key::Project(view.projects[p].root.clone())),
            Row::Older(p, _) => Some(Key::Older(view.projects[p].root.clone())),
        }
    }

    /// Line of the selection. One that has disappeared falls back to the newest usable session
    /// of this directory, or else to the first entry.
    pub(super) fn session_row(&self) -> usize {
        let view = self.session_list();
        let sessions = self.library.sessions();
        let find = |key: &Key| {
            view.rows.iter().position(|row| match (row, key) {
                (Row::Open, Key::Open) => true,
                (Row::Session(i), Key::Session(path)) => sessions[*i].path == *path,
                (Row::Project(p), Key::Project(root)) | (Row::Older(p, _), Key::Older(root)) => {
                    view.projects[*p].root == *root
                }
                _ => false,
            })
        };
        let newest = || {
            let here = self.library.here();
            let newest = here.sessions[self.library.newest_here()?];
            let searching = self.list_is_filtered();
            (view.rows.iter().position(|r| *r == Row::Session(newest))).filter(|_| !searching)
        };
        let selected = self.next.home.selected.as_ref().and_then(find);
        let first = || view.rows.iter().position(|r| matches!(r, Row::Session(_)));
        selected
            .or_else(newest)
            .or_else(|| first().filter(|_| self.list_is_filtered()))
            .or_else(|| view.rows.iter().position(|r| r.is_selectable()))
            .unwrap_or(0)
    }

    pub(super) fn selected_session_row(&self) -> Option<Row> {
        let row = *self.session_list().rows.get(self.session_row())?;
        row.is_selectable().then_some(row)
    }

    pub(super) fn select_session_row(&mut self, row: usize) {
        let view = self.session_list();
        if let Some(key) = view.rows.get(row).and_then(|r| self.key_of(&view, *r)) {
            self.next.home.selected = Some(key);
        }
    }

    pub(super) fn move_session(&mut self, motion: Motion) {
        let view = self.session_list();
        let page = self.hit_map.next.list.map_or(1, |r| r.height as usize);
        let selectable = |i: usize| view.rows[i].is_selectable();
        let at = self.session_row();
        if let Some(row) = super::step(motion, at, page, view.rows.len(), selectable) {
            self.select_session_row(row);
        }
    }

    /// Go in: open the session, or fold and unfold the project.
    pub(super) fn enter_session_row(&mut self) {
        match self.selected_session_row() {
            Some(Row::Open) => self.show_session(),
            Some(Row::Session(i)) => {
                let path = self.library.sessions()[i].path.clone();
                self.next.home.selected = Some(Key::Session(path.clone()));
                self.open_summary(&path);
            }
            Some(Row::Project(p)) => {
                let folded = self.session_list().projects[p].folded;
                self.fold_project(!folded);
            }
            Some(Row::Older(p, _)) => {
                let view = self.session_list();
                // Go on where the list went on so far.
                let last = view.rows[..self.session_row()]
                    .iter()
                    .rposition(|r| matches!(r, Row::Session(_)));
                let root = view.projects[p].root.clone();
                self.next.home.folds.insert(root, Fold::All);
                if let Some(row) = last {
                    self.next.home.selected = self.key_of(&view, view.rows[row]);
                    self.move_session(Motion::By(1));
                }
            }
            _ => {}
        }
    }

    /// Fold or unfold the project of the selected row. Folding moves to its header.
    pub(super) fn fold_project(&mut self, fold: bool) {
        let view = self.session_list();
        let at = self.session_row();
        // A session belongs to the header above it, if there is one.
        let header = (view.rows.iter().take(at + 1).rev())
            .find(|r| matches!(r, Row::Project(_) | Row::Heading(_)));
        let Some(Row::Project(p)) = header else {
            return;
        };
        if self.list_is_filtered() {
            self.notify("Projects stay unfolded while searching");
            return;
        }
        let root = view.projects[*p].root.clone();
        if fold {
            self.next.home.folds.insert(root.clone(), Fold::Folded);
            self.next.home.selected = Some(Key::Project(root));
        } else {
            self.next.home.folds.insert(root, Fold::All);
        }
    }

    pub(super) fn sort_sessions(&mut self) {
        self.next.home.sort = self.next.home.sort.next();
    }

    pub(super) fn toggle_hidden_sessions(&mut self) {
        let hidden = !self.next.home.hidden;
        self.next.home.hidden = hidden;
        self.library.show_empty = hidden;
        self.notify(if hidden {
            "Subagents and empty sessions shown"
        } else {
            "Subagents and empty sessions hidden"
        });
    }

    /// Call after editing the search.
    pub(in crate::tui) fn session_search_changed(&mut self) {
        self.next.home.selected = None;
    }

    /// Drop the search but stay on the session it led to.
    pub(super) fn clear_session_search(&mut self) {
        let view = self.session_list();
        let row = self.selected_session_row();
        let key = row.and_then(|r| self.key_of(&view, r));
        self.next.home.search.clear();
        self.next.home.typing = false;
        self.select_key(key);
    }

    /// Whether a search or a figure from the usage page decides what is listed.
    pub(super) fn list_is_filtered(&self) -> bool {
        self.next.home.picked.is_some() || !self.next.home.search.is_empty()
    }

    pub(super) fn clear_picked(&mut self) {
        let view = self.session_list();
        let row = self.selected_session_row();
        let key = row.and_then(|r| self.key_of(&view, r));
        self.next.home.picked = None;
        self.select_key(key);
    }

    /// Select an entry, unfolding its project if it is in one.
    fn select_key(&mut self, key: Option<Key>) {
        if let Some(Key::Session(path)) = &key {
            let found = self.library.sessions().iter().position(|s| s.path == *path);
            if let Some(i) = found
                && !self.session_list().rows.contains(&Row::Session(i))
            {
                let root = self.library.sessions()[i].project_root.clone();
                self.next.home.folds.insert(root, Fold::All);
            }
        }
        self.next.home.selected = key;
    }

    /// Be on the session in memory when coming back to the list.
    pub(super) fn select_open_session(&mut self) {
        let key = if self.open_is_unlisted() {
            Some(Key::Open)
        } else {
            self.session.source_path.clone().map(Key::Session)
        };
        self.select_key(key);
    }

    /// Show the list unfiltered with this project unfolded, on its newest session.
    pub(super) fn go_to_project(&mut self, root: ProjectRoot) {
        self.close_usage();
        let list = &mut self.next.home;
        list.search.clear();
        list.picked = None;
        list.selected = None;
        list.folds.insert(root.clone(), Fold::All);
        let name = root
            .as_deref()
            .map_or("(no directory)".into(), display_path);
        list.from_usage = Some(name);
        if self.sessions_of(&root).next().is_none() && !self.next.home.hidden {
            // They have usage, so not showing them would look like a mistake.
            self.toggle_hidden_sessions();
        }
        let newest = (self.sessions_of(&root)).max_by_key(|s| (!s.is_empty(), s.last_seen()));
        self.next.home.selected = newest.map(|s| Key::Session(s.path.clone()));
        let view = self.session_list();
        let header = (view.rows.iter())
            .position(|r| matches!(r, Row::Project(p) if view.projects[*p].root == root));
        self.next.home.scroll_to = Some(header.unwrap_or(0));
    }

    /// Listed sessions of a project.
    fn sessions_of(&self, root: &ProjectRoot) -> impl Iterator<Item = &SessionSummary> {
        let sessions = self.library.sessions();
        let rows = self.session_list().rows.clone();
        (rows.into_iter())
            .filter_map(|row| match row {
                Row::Session(i) => Some(&sessions[i]),
                _ => None,
            })
            .filter(move |s| s.project_root == *root)
    }

    /// Show the sessions behind a model's figure on the usage page.
    pub(super) fn go_to_model(&mut self, model: String) {
        let (_, range) = RANGES[self.home.range];
        let project = (self.usage_here()).then(|| self.library.here().project.clone());
        self.close_usage();
        let picked = Picked {
            project: project.flatten().map(Some),
            since: match range {
                DateRange::AllTime => None,
                DateRange::LastDays(_) => Some(self.usage_stats().from),
            },
            range: range_name(self.home.range),
            model,
        };
        let list = &mut self.next.home;
        list.search.clear();
        list.selected = None;
        list.from_usage = Some(model_name(&picked.model).to_string());
        list.picked = Some(picked);
        list.scroll_to = Some(0);
    }
}

/// A range of [`RANGES`] in words.
pub fn range_name(range: usize) -> String {
    match RANGES[range].0 {
        "all" => "all time".to_string(),
        days => format!("{} days", days.trim_end_matches('d')),
    }
}
