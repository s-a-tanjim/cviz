//! State and behaviour of the Sessions browser.

use crate::model::SourceKind;
use crate::tui::app::{App, Place};
use crate::tui::derived::Memo;
use crate::tui::input::LineInput;
use crate::tui::library::{Library, LibraryRev};
use crate::tui::listing::{ProjectRoot, SessionGroup, SessionSort, group_sessions};
use crate::tui::text::Query;
use crate::usage::SessionSummary;
use ratatui::widgets::ListState;
use std::cmp::Reverse;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

/// What decides which rows are listed, and in which order.
#[derive(Debug, Clone, PartialEq)]
pub struct Listing {
    /// Only sessions of this project.
    pub project: Option<ProjectRoot>,
    pub sort: SessionSort,
    pub grouped: bool,
    pub agent: Option<SourceKind>,
    /// Also subagents, and sessions without requests.
    pub hidden: bool,
    folded: HashSet<ProjectRoot>,
}

impl Listing {
    fn lists(&self, s: &SessionSummary) -> bool {
        self.hidden || !(s.is_subagent || s.is_empty())
    }
}

pub struct Browser {
    pub listing: Listing,
    pub search: LineInput,
    pub typing: bool,
    /// Highlighted entry of the agent popup while it is open.
    pub agent_picker: Option<usize>,
    /// Project the browser was opened for from Home, so `a` can return to it.
    pinned: Option<ProjectRoot>,
    /// Where Esc leads.
    pub origin: Place,

    /// Row the user is on; `None` is the first session.
    selected: Option<RowKey>,
    pub state: ListState,
    view: Memo<(LibraryRev, Listing, String), BrowserView>,
}

impl Default for Browser {
    fn default() -> Self {
        Self {
            listing: Listing {
                project: None,
                sort: SessionSort::Recent,
                grouped: true,
                agent: None,
                hidden: false,
                folded: HashSet::new(),
            },
            search: LineInput::default(),
            typing: false,
            agent_picker: None,
            pinned: None,
            origin: Place::Home,
            selected: None,
            state: ListState::default(),
            view: Memo::default(),
        }
    }
}

/// Identity of a row that survives sorting, filtering and index updates.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum RowKey {
    Group(ProjectRoot),
    Session(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserRow {
    /// Index into [`BrowserView::groups`].
    Group(usize),
    /// Index into the library's sessions.
    Session(usize),
}

#[derive(Debug, Default)]
pub struct BrowserView {
    pub rows: Vec<BrowserRow>,
    pub groups: Vec<SessionGroup>,
    /// Listed sessions, including those inside folded groups.
    pub shown: usize,
    pub total: usize,
    /// Subagents and empty sessions that match but are not listed.
    pub hidden: usize,
}

impl BrowserView {
    fn build(library: &Library, listing: &Listing, query: &Query) -> Self {
        let sessions = library.sessions();
        let hay = (!query.is_empty()).then(|| library.haystacks());
        let listed = |s: &SessionSummary| listing.lists(s);
        let matching: Vec<usize> = (0..sessions.len())
            .filter(|&i| {
                let s = &sessions[i];
                listing
                    .project
                    .as_ref()
                    .is_none_or(|p| s.project_root == *p)
                    && listing.agent.is_none_or(|a| s.source == a)
                    && hay.as_ref().is_none_or(|h| query.matches(&[&h[i]]))
            })
            .collect();

        let mut order: Vec<usize> = matching
            .iter()
            .copied()
            .filter(|&i| listed(&sessions[i]))
            .collect();
        listing.sort.order(sessions, &mut order);
        let mut view = Self {
            shown: order.len(),
            hidden: matching.len() - order.len(),
            total: sessions.iter().filter(|s| listed(s)).count(),
            ..Self::default()
        };
        if !listing.grouped {
            view.rows = order.into_iter().map(BrowserRow::Session).collect();
            return view;
        }

        let groups = group_sessions(sessions, &order, &matching, listing.sort, |root| {
            // Hiding what was searched for would make it look like nothing matched.
            query.is_empty() && listing.folded.contains(root)
        });
        for (at, (group, members)) in groups.into_iter().enumerate() {
            view.rows.push(BrowserRow::Group(at));
            if !group.folded {
                view.rows
                    .extend(members.into_iter().map(BrowserRow::Session));
            }
            view.groups.push(group);
        }
        view
    }
}

impl App {
    /// Open the browser on one project (or everything), optionally with a search.
    pub fn browse(&mut self, project: Option<ProjectRoot>, search: &str) {
        self.enter_place(Place::Sessions);
        let browser = &mut self.browser;
        browser.origin = Place::Home;
        browser.pinned = project.clone();
        browser.listing.project = project;
        browser.listing.agent = None;
        browser.search = search.into();
        browser.selected = None;
    }

    pub fn browser_query(&self) -> Query {
        Query::parse(self.browser.search.text())
    }

    pub fn browser_view(&self) -> Arc<BrowserView> {
        let browser = &self.browser;
        let search = browser.search.text().to_string();
        let key = (self.library.rev(), browser.listing.clone(), search);
        browser.view.get(key, || {
            BrowserView::build(&self.library, &browser.listing, &self.browser_query())
        })
    }

    fn row_key(&self, view: &BrowserView, row: BrowserRow) -> RowKey {
        match row {
            BrowserRow::Group(g) => RowKey::Group(view.groups[g].root.clone()),
            BrowserRow::Session(i) => RowKey::Session(self.library.sessions()[i].path.clone()),
        }
    }

    /// Position of the selection in the current view. A row that has disappeared falls back to
    /// the first session.
    pub fn browser_selected(&self) -> usize {
        let view = self.browser_view();
        let sessions = self.library.sessions();
        let at = self.browser.selected.as_ref().and_then(|key| {
            view.rows.iter().position(|row| match (row, key) {
                (BrowserRow::Group(g), RowKey::Group(root)) => view.groups[*g].root == *root,
                (BrowserRow::Session(i), RowKey::Session(path)) => sessions[*i].path == *path,
                _ => false,
            })
        });
        at.unwrap_or_else(|| {
            let first = |r: &BrowserRow| matches!(r, BrowserRow::Session(_));
            view.rows.iter().position(first).unwrap_or(0)
        })
    }

    pub fn browser_row(&self) -> Option<BrowserRow> {
        let view = self.browser_view();
        view.rows.get(self.browser_selected()).copied()
    }

    pub fn select_browser_row(&mut self, row: usize) {
        let view = self.browser_view();
        self.browser.selected = view.rows.get(row).map(|&r| self.row_key(&view, r));
    }

    pub fn browser_activate(&mut self) {
        match self.browser_row() {
            Some(BrowserRow::Session(i)) => {
                let path = self.library.sessions()[i].path.clone();
                self.open_summary(&path);
            }
            Some(BrowserRow::Group(g)) => {
                let folded = self.browser_view().groups[g].folded;
                self.fold_group(!folded);
            }
            None => {}
        }
    }

    /// Fold or unfold the project of the selected row. Folding moves to its header.
    pub fn fold_group(&mut self, fold: bool) {
        let view = self.browser_view();
        let root = match self.browser_row() {
            Some(BrowserRow::Group(g)) => view.groups[g].root.clone(),
            Some(BrowserRow::Session(i)) if self.browser.listing.grouped => {
                self.library.sessions()[i].project_root.clone()
            }
            _ => return,
        };
        if !self.browser_query().is_empty() {
            self.notify("Projects stay unfolded while searching");
            return;
        }
        if fold {
            self.browser.selected = Some(RowKey::Group(root.clone()));
            self.browser.listing.folded.insert(root);
        } else {
            self.browser.listing.folded.remove(&root);
        }
    }

    pub fn fold_all_groups(&mut self, fold: bool) {
        if !self.browser.listing.grouped {
            return;
        }
        let roots = self.library.sessions().iter();
        self.browser.listing.folded = if fold {
            roots.map(|s| s.project_root.clone()).collect()
        } else {
            HashSet::new()
        };
        if fold && let Some(BrowserRow::Session(i)) = self.browser_row() {
            let root = self.library.sessions()[i].project_root.clone();
            self.browser.selected = Some(RowKey::Group(root));
        }
    }

    /// Everything, then this directory's project, then the project picked on Home, if any.
    pub fn cycle_browser_scope(&mut self) {
        let here = self.library.here().project.clone().map(Some);
        let mut scopes: Vec<Option<ProjectRoot>> = vec![None];
        scopes.extend(here.clone().map(Some));
        if self.browser.pinned.is_some() && self.browser.pinned != here {
            scopes.push(self.browser.pinned.clone());
        }
        if scopes.len() == 1 {
            self.notify("No sessions in this directory; showing everything");
            return;
        }
        let at = scopes
            .iter()
            .position(|s| *s == self.browser.listing.project);
        self.browser.listing.project = scopes[at.map_or(0, |i| i + 1) % scopes.len()].clone();
    }

    pub fn cycle_browser_sort(&mut self) {
        self.browser.listing.sort = self.browser.listing.sort.next();
        self.browser.selected = None;
    }

    pub fn toggle_browser_grouping(&mut self) {
        let listing = &mut self.browser.listing;
        listing.grouped = !listing.grouped;
    }

    pub fn toggle_browser_hidden(&mut self) {
        let listing = &mut self.browser.listing;
        listing.hidden = !listing.hidden;
        self.notify(if self.browser.listing.hidden {
            "Subagents and empty sessions shown"
        } else {
            "Subagents and empty sessions hidden"
        });
    }

    pub fn browser_search_changed(&mut self) {
        self.browser.selected = None;
    }

    /// Drop the query but stay on the session it led to.
    pub fn clear_browser_search(&mut self) {
        let view = self.browser_view();
        self.browser.selected = self.browser_row().map(|r| self.row_key(&view, r));
        if let Some(RowKey::Session(path)) = &self.browser.selected {
            // Its project may have been folded before the search.
            let root = self.library.find(path).map(|s| s.project_root.clone());
            if let Some(root) = root {
                self.browser.listing.folded.remove(&root);
            }
        }
        self.browser.search.clear();
        self.browser.typing = false;
    }

    /// Entries of the agent popup with their session counts; `None` is all of them.
    pub fn agent_choices(&self) -> Vec<(Option<SourceKind>, usize)> {
        let listing = &self.browser.listing;
        let mut counts: Vec<(Option<SourceKind>, usize)> = vec![(None, 0)];
        for s in self.library.sessions() {
            let in_scope = listing
                .project
                .as_ref()
                .is_none_or(|p| s.project_root == *p);
            if !in_scope || !listing.lists(s) {
                continue;
            }
            counts[0].1 += 1;
            match counts.iter_mut().find(|(a, _)| *a == Some(s.source)) {
                Some((_, n)) => *n += 1,
                None => counts.push((Some(s.source), 1)),
            }
        }
        counts[1..].sort_by_key(|(_, n)| Reverse(*n));
        counts
    }

    pub fn open_agent_picker(&mut self) {
        let current = self.browser.listing.agent;
        let choices = self.agent_choices();
        let at = choices.iter().position(|(a, _)| *a == current);
        self.browser.typing = false;
        self.browser.agent_picker = Some(at.unwrap_or(0));
    }

    pub fn apply_agent_choice(&mut self, choice: usize) {
        if let Some((agent, _)) = self.agent_choices().get(choice) {
            self.browser.listing.agent = *agent;
        }
        self.browser.agent_picker = None;
    }
}

/// Shortcut inside the agent popup. `j`, `k`, `f` and `q` are taken by the popup.
pub fn agent_key(agent: Option<SourceKind>) -> char {
    match agent {
        None => 'a',
        Some(SourceKind::ClaudeCode) => 'c',
        Some(SourceKind::Codex) => 'x',
        Some(SourceKind::GeminiCli) => 'g',
        Some(SourceKind::Antigravity) => 'v',
        Some(SourceKind::OpenCode) => 'o',
        Some(SourceKind::ProxyCapture) => 'p',
        Some(_) => ' ',
    }
}
