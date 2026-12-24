//! The History tab: every block the session ever held, from the turn it entered the window to
//! the turn it left, and what keeping it there has cost.

use super::session_view::{describe, share, without_category};
use super::strip::Axis;
use super::{Click, clip_words, panel_with};
use crate::history::{BlockLife, History};
use crate::model::{BlockCategory, ContextBlock, Session, format_tokens};
use crate::tui::app::{App, ClickAction, Motion};
use crate::tui::derived::{Memo, Rev};
use crate::tui::input::LineInput;
use crate::tui::text::{Query, clip_path, fold, sanitize};
use crate::tui::theme::{
    BG_SELECTED, BORDER_DIM, TEXT_DIM, TEXT_MAIN, TEXT_MUTED, TEXT_TITLE, cat_color, panel,
};
use crate::tui::widgets::session::push_wrapped;
use crate::tui::widgets::{
    BorderControl, ListSpec, SearchBar, cat_label, count, draw_list, draw_search_bar, highlighted,
    message, model_money,
};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{ListState, Paragraph, Wrap};
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Order {
    #[default]
    Cost,
    Size,
    Entered,
}

impl Order {
    fn next(self) -> Self {
        match self {
            Self::Cost => Self::Size,
            Self::Size => Self::Entered,
            Self::Entered => Self::Cost,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Cost => "most expensive",
            Self::Size => "largest",
            Self::Entered => "oldest first",
        }
    }
}

const UNRECORDED: &str = "thinking, text not recorded";

type ViewKey = (Rev, Order, bool, Option<String>, String);

#[derive(Default)]
pub struct Lives {
    pub order: Order,
    /// One row per file or tool instead of per block.
    pub by_source: bool,
    /// Only blocks of this source.
    pub only: Option<String>,
    pub search: LineInput,
    pub typing: bool,
    pub selected: usize,
    pub state: ListState,
    view: Memo<ViewKey, Vec<Row>>,
    texts: Memo<Rev, Vec<String>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub name: String,
    pub category: BlockCategory,
    pub tokens: usize,
    pub carried: u64,
    pub cost: f64,
    /// Indices into [`History::lives`].
    pub lives: Vec<usize>,
}

/// The file or tool a block comes from, or else its kind.
fn source(life: &BlockLife) -> String {
    match (life.category, &life.path, &life.tool, &life.group) {
        (BlockCategory::ToolDefs, _, _, Some(group)) => format!("{group} (definitions)"),
        (_, Some(path), ..) => path.clone(),
        (_, _, Some(tool), _) => tool.clone(),
        (category, ..) => cat_label(category).to_string(),
    }
}

fn block_of<'a>(session: &'a Session, life: &BlockLife) -> Option<&'a ContextBlock> {
    session
        .turns
        .get(life.last_turn())?
        .blocks
        .get(life.last_index)
}

fn build(
    session: &Session,
    history: &History,
    key: &ViewKey,
    texts: Option<&[String]>,
) -> Vec<Row> {
    let (_, order, by_source, only, search) = key;
    let query = Query::parse(search);
    let shown = |i: &usize| {
        let life = &history.lives[*i];
        life.carried > 0
            && only.as_ref().is_none_or(|o| *o == source(life))
            && texts.is_none_or(|t| query.matches(&[&t[*i]]))
    };
    let lives = (0..history.lives.len()).filter(shown);
    let mut rows: Vec<Row> = if *by_source {
        let mut sources: BTreeMap<String, Row> = BTreeMap::new();
        for i in lives {
            let life = &history.lives[i];
            let row = sources.entry(source(life)).or_insert_with_key(|name| Row {
                name: name.clone(),
                category: life.category,
                tokens: 0,
                carried: 0,
                cost: 0.0,
                lives: Vec::new(),
            });
            // Calls and results share a source; the larger part gives the colour.
            if life.tokens > row.tokens {
                row.category = life.category;
            }
            row.tokens += life.tokens;
            row.carried += life.carried;
            row.cost += life.cost;
            row.lives.push(i);
        }
        sources.into_values().collect()
    } else {
        lives
            .map(|i| {
                let life = &history.lives[i];
                let name = block_of(session, life).map_or_else(|| life.label.clone(), describe);
                let name = match life.category {
                    BlockCategory::Unitemised => name,
                    category => without_category(category, &name).to_string(),
                };
                Row {
                    name,
                    category: life.category,
                    tokens: life.tokens,
                    carried: life.carried,
                    cost: life.cost,
                    lives: vec![i],
                }
            })
            .collect()
    };
    if !by_source {
        merge_unrecorded(session, history, &mut rows);
    }
    match order {
        Order::Cost => rows.sort_by(|a, b| b.cost.total_cmp(&a.cost)),
        Order::Size => rows.sort_by_key(|r| Reverse(r.tokens)),
        Order::Entered => {}
    }
    if *order == Order::Entered && *by_source {
        rows.sort_by_key(|r| r.lives[0]);
    }
    rows
}

/// Thinking whose text the transcript leaves out looks all the same, so it gets one row.
fn merge_unrecorded(session: &Session, history: &History, rows: &mut Vec<Row>) {
    let unrecorded = |row: &Row| {
        row.category == BlockCategory::Thinking
            && block_of(session, &history.lives[row.lives[0]]).is_some_and(|b| b.content.is_empty())
    };
    let (blank, mut rest): (Vec<Row>, Vec<Row>) = rows.drain(..).partition(unrecorded);
    if let Some(first) = blank.first() {
        rest.push(Row {
            name: UNRECORDED.to_string(),
            category: first.category,
            tokens: blank.iter().map(|r| r.tokens).sum(),
            carried: blank.iter().map(|r| r.carried).sum(),
            cost: blank.iter().map(|r| r.cost).sum(),
            lives: blank.iter().flat_map(|r| r.lives.clone()).collect(),
        });
        rest.sort_by_key(|r| r.lives[0]);
    }
    *rows = rest;
}

pub fn draw_history(f: &mut Frame, app: &mut App, area: Rect) {
    let below = match area.height {
        0..16 => 0,
        16..26 => 7,
        _ => 11,
    };
    let [list, detail] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(below)]).areas(area);
    draw_lives(f, app, list);
    if below > 0 {
        draw_life(f, app, detail);
    }
}

fn draw_lives(f: &mut Frame, app: &mut App, area: Rect) {
    let rows = app.life_rows();
    let lives = &app.next.lives;
    let searching = lives.typing || !lives.search.is_empty();
    let title = match &lives.only {
        Some(source) => format!("from {}", clip_path(source, area.width as usize / 3)),
        None => "everything that was in the window".to_string(),
    };
    let what = if lives.by_source {
        "by source"
    } else {
        "by block"
    };
    let mut controls = Vec::new();
    if !searching {
        let action = ClickAction::Next(Click::LifeSearch);
        controls.push(BorderControl::btn("/", "search", false, action));
    }
    controls.extend([
        BorderControl::btn("g", what, false, ClickAction::Next(Click::LifeGrouping)),
        BorderControl::btn(
            "o",
            lives.order.label(),
            false,
            ClickAction::Next(Click::LifeOrder),
        ),
    ]);
    let block = panel_with(app, area, &title, true, controls);
    let mut inner = block.inner(area);
    f.render_widget(block, area);
    if searching {
        let bar = Rect { height: 1, ..inner };
        let lives = &app.next.lives;
        let bar_spec = SearchBar {
            input: &lives.search,
            typing: lives.typing && app.loading.is_none(),
            placeholder: "name, path or content, in the whole session",
            count: if lives.search.is_empty() {
                String::new()
            } else {
                format!("{} found", rows.len())
            },
            nothing_found: rows.is_empty(),
            focus: ClickAction::Next(Click::LifeSearch),
            clear: ClickAction::Next(Click::ClearLifeSearch),
        };
        draw_search_bar(f, &mut app.hit_map, bar, bar_spec);
        inner.y += 1;
        inner.height = inner.height.saturating_sub(1);
    }
    let [head, list] = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(inner);
    app.hit_map.next.list = Some(list);
    if rows.is_empty() {
        let lines = message("Nothing in this session matches.", &["[esc] clear it"]);
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        return;
    }

    let session = Arc::clone(&app.session);
    let history = app.history();
    let turns = session.turns.len();
    // Name, three figures, chart.
    const FIGURES: usize = 24;
    let width = inner.width as usize;
    let axis = Axis::new(turns, (width - FIGURES.min(width)) * 55 / 100);
    let name_w = width.saturating_sub(FIGURES + axis.len() + 3);
    let at = app.active_turn_idx;
    let cursor = axis.columns_of(at);
    let mut heading = vec![Span::styled(
        format!(
            " {:<name_w$}{:>8}{:>7}{:>8} ",
            if app.next.lives.by_source {
                "source"
            } else {
                "block"
            },
            "tokens",
            if app.next.lives.by_source {
                "blocks"
            } else {
                "turns"
            },
            "cost"
        ),
        Style::default().fg(TEXT_MUTED),
    )];
    heading.extend(axis_heading(axis, at));
    f.render_widget(Line::from(heading), head);

    let compactions: Vec<bool> = (0..axis.len())
        .map(|col| {
            let mut turns = axis.turns_at(col).unwrap_or(0..0);
            turns.any(|t| session.turns[t].compaction.is_some())
                && (col == 0 || axis.turns_at(col) != axis.turns_at(col - 1))
        })
        .collect();
    let query = Query::parse(app.next.lives.search.text());
    let selected = app.next.lives.selected.min(rows.len() - 1);
    app.next.lives.selected = selected;
    let spec = ListSpec {
        area: list,
        len: rows.len(),
        selected,
        focused: true,
        row_height: 1,
    };
    draw_list(f, &mut app.next.lives.state, spec, |i| {
        let row = &rows[i];
        let color = Style::default().fg(cat_color(row.category));
        let dim = Style::default().fg(TEXT_DIM);
        let mut spans = vec![Span::styled(" ■ ", color)];
        let room = name_w.saturating_sub(3);
        let name = if app.next.lives.by_source {
            clip_path(&row.name, room)
        } else {
            clip_words(&row.name, room)
        };
        let main = Style::default().fg(TEXT_MAIN);
        let used: usize = unicode_width::UnicodeWidthStr::width(name.as_str());
        spans.extend(highlighted(&name, room, &query, main));
        spans.push(Span::raw(" ".repeat((room + 1).saturating_sub(used))));
        let present = |turns: std::ops::Range<usize>| {
            let lives = row.lives.iter().map(|l| &history.lives[*l]);
            lives.filter(|l| turns.clone().any(|t| l.is_in(t))).count()
        };
        let turns = if app.next.lives.by_source {
            row.lives.len()
        } else if let [one] = row.lives[..] {
            history.lives[one].turns()
        } else {
            (0..turns).filter(|t| present(*t..*t + 1) > 0).count()
        };
        spans.push(Span::styled(
            format!("{:>8}", format_tokens(row.tokens)),
            main,
        ));
        spans.push(Span::styled(format!("{turns:>7}"), dim));
        let cost = model_money(row.cost, Some(&session.model));
        spans.push(Span::styled(format!("{cost:>8} "), main));
        for (col, compacted) in compactions.iter().enumerate() {
            let there = present(axis.turns_at(col).unwrap_or(0..0));
            let (glyph, mut style) = match there {
                0 if *compacted => ("┊", Style::default().fg(BORDER_DIM)),
                0 => (" ", dim),
                1 => ("▬", color),
                _ => ("█", color),
            };
            if cursor.contains(&col) {
                style = style.bg(BG_SELECTED);
            }
            spans.push(Span::styled(glyph, style));
        }
        Line::from(spans).into()
    });
}

/// The selected turn's number over its column, on a rule.
fn axis_heading(axis: Axis, turn: usize) -> Vec<Span<'static>> {
    let label = format!(" turn {} ", turn + 1);
    let width = axis.len();
    let rule = Style::default().fg(BORDER_DIM);
    if label.len() > width {
        return vec![Span::styled("─".repeat(width), rule)];
    }
    let middle = axis.columns_of(turn).start + axis.columns_of(turn).len() / 2;
    let start = middle
        .saturating_sub(label.len() / 2)
        .min(width - label.len());
    let bold = Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD);
    vec![
        Span::styled("─".repeat(start), rule),
        Span::styled(label.clone(), bold),
        Span::styled("─".repeat(width - start - label.len()), rule),
    ]
}

fn draw_life(f: &mut Frame, app: &mut App, area: Rect) {
    let rows = app.life_rows();
    let Some(row) = rows.get(app.next.lives.selected) else {
        f.render_widget(panel("", false), area);
        return;
    };
    let session = Arc::clone(&app.session);
    let history = app.history();
    let block = panel(&clip_words(&row.name, area.width as usize / 2), false);
    let inner = super::home_view::padded(block.inner(area));
    f.render_widget(block, area);
    let width = inner.width as usize;
    let dim = Style::default().fg(TEXT_DIM);
    let main = Style::default().fg(TEXT_MAIN);
    let none = Query::default();
    let total: f64 = history.turns.iter().map(|t| t.cost).sum();
    let spent = format!(
        "{} sent in total, {} of {} ({}) for the whole session.",
        format_tokens(row.carried as usize),
        model_money(row.cost, Some(&session.model)),
        model_money(total, Some(&session.model)),
        share((row.cost * 1e6) as usize, (total * 1e6) as usize),
    );
    let mut lines = Vec::new();
    if let [only] = &row.lives[..] {
        let life = &history.lives[*only];
        let text = format!("{} {spent}", life_story(&session, life));
        push_wrapped(&mut lines, &text, width, 3, &none, main);
        lines.push(Line::default());
        if let Some(block) = block_of(&session, life) {
            let start: String = block.content.chars().take(width * 10).collect();
            let rows = (inner.height as usize).saturating_sub(lines.len());
            let query = Query::parse(app.next.lives.search.text());
            push_wrapped(&mut lines, &start, width, rows, &query, dim);
        }
    } else {
        let live = (row.lives.iter())
            .filter(|l| history.lives[**l].is_in(app.active_turn_idx))
            .count();
        let text = format!(
            "{}, {live} of them in the window in turn {}. {spent}",
            count(row.lives.len() as u64, "block"),
            app.active_turn_idx + 1,
        );
        push_wrapped(&mut lines, &text, width, 3, &none, main);
        if row.name == UNRECORDED {
            let why = "The agent does not write this text to its transcript, only that there was \
                       some. The sizes are estimates.";
            lines.push(Line::default());
            push_wrapped(&mut lines, why, width, 3, &none, dim);
            f.render_widget(Paragraph::new(lines), inner);
            return;
        }
        let mut lives: Vec<&BlockLife> = row.lives.iter().map(|l| &history.lives[*l]).collect();
        lives.sort_by(|a, b| b.cost.total_cmp(&a.cost));
        let room = (inner.height as usize).saturating_sub(lines.len());
        for life in lives.into_iter().take(room) {
            let turns = match (life.first_turn() + 1, life.last_turn() + 1) {
                (first, last) if first == last => format!("turn {first}"),
                (first, last) => format!("turns {first}–{last}"),
            };
            let name = block_of(&session, life).map_or_else(|| life.label.clone(), describe);
            let line = format!("{:>8}  {turns:<16}{name}", format_tokens(life.tokens));
            lines.push(Line::styled(clip_words(&line, width), dim));
        }
    }
    f.render_widget(Paragraph::new(lines), inner);
}

/// When a block came and went, in a sentence.
pub fn life_story(session: &Session, life: &BlockLife) -> String {
    let (first, last) = (life.first_turn(), life.last_turn());
    let came = match first {
        0 => "There from the start".to_string(),
        _ => format!("Entered in turn {}", first + 1),
    };
    let stayed = if last + 1 == session.turns.len() {
        "still in the window".to_string()
    } else if session.turns[last + 1].compaction.is_some() {
        format!("dropped by the compaction in turn {}", last + 2)
    } else {
        format!("gone since turn {}", last + 2)
    };
    let left = match life.spans.len() {
        1 => "",
        _ => ", away in between",
    };
    let turns = count(life.turns() as u64, "turn");
    format!("{came}, {stayed}{left}: part of {turns}.")
}

impl App {
    pub(super) fn life_rows(&self) -> Arc<Vec<Row>> {
        let lives = &self.next.lives;
        let key = (
            self.session_rev(),
            lives.order,
            lives.by_source,
            lives.only.clone(),
            lives.search.text().to_string(),
        );
        lives.view.get(key.clone(), || {
            let history = self.history();
            let searching = !Query::parse(lives.search.text()).is_empty();
            let texts = searching.then(|| {
                lives.texts.get(self.session_rev(), || {
                    let text = |life: &BlockLife| {
                        let content = block_of(&self.session, life).map(|b| &*b.content);
                        let path = life.path.as_deref().unwrap_or("");
                        let tool = life.tool.as_deref().unwrap_or("");
                        let content = sanitize(content.unwrap_or(""));
                        fold(&format!("{}\n{tool}\n{path}\n{content}", life.label))
                    };
                    history.lives.iter().map(text).collect()
                })
            });
            build(
                &self.session,
                &history,
                &key,
                texts.as_ref().map(|t| &t[..]),
            )
        })
    }

    pub(super) fn move_life(&mut self, motion: Motion) {
        let page = self.hit_map.next.list.map_or(1, |r| r.height as usize);
        let (at, len) = (self.next.lives.selected, self.life_rows().len());
        if let Some(row) = super::step(motion, at, page, len, |_| true) {
            self.next.lives.selected = row;
        }
    }

    /// Rearrange the list but stay on the same entry, if it is still there.
    fn rearrange_lives(&mut self, change: impl FnOnce(&mut Lives)) {
        let before = self.life_rows().get(self.next.lives.selected).cloned();
        change(&mut self.next.lives);
        let rows = self.life_rows();
        let same = |b: &Row| rows.iter().position(|r| r.lives.contains(&b.lives[0]));
        self.next.lives.selected = before.as_ref().and_then(same).unwrap_or(0);
    }

    pub(super) fn cycle_life_order(&mut self) {
        self.next.lives.order = self.next.lives.order.next();
        self.next.lives.selected = 0;
    }

    pub(super) fn toggle_life_grouping(&mut self) {
        self.rearrange_lives(|l| {
            l.by_source = !l.by_source;
            l.only = None;
        });
    }

    pub(in crate::tui) fn life_search_changed(&mut self) {
        self.next.lives.selected = 0;
    }

    pub(super) fn clear_life_search(&mut self) {
        self.rearrange_lives(|l| {
            l.search.clear();
            l.typing = false;
        });
    }

    /// Back from the blocks of one source to all sources.
    pub(super) fn leave_source(&mut self) {
        self.rearrange_lives(|l| {
            l.only = None;
            l.by_source = true;
        });
    }

    /// From a source to its blocks, from a block to its content.
    pub(super) fn enter_life(&mut self) {
        let rows = self.life_rows();
        let Some(row) = rows.get(self.next.lives.selected) else {
            return;
        };
        if self.next.lives.by_source {
            self.next.lives.only = Some(row.name.clone());
            self.next.lives.by_source = false;
            self.next.lives.selected = 0;
            return;
        }
        if row.name == UNRECORDED {
            self.notify("The transcript has no text for these");
            return;
        }
        let history = self.history();
        let life = &history.lives[row.lives[0]];
        // In the current turn if it is there, to see it among its neighbours.
        let here = self.active_turn_idx;
        let now = self.current_turn().and_then(|t| {
            let same = |b: &usize| {
                let found = history.life_of(here, *b);
                found.is_some_and(|l| std::ptr::eq(l, life))
            };
            (0..t.blocks.len()).find(same)
        });
        let (turn, block) = now.map_or((life.last_turn(), life.last_index), |b| (here, b));
        let query = self.next.lives.search.clone();
        self.jump_to_block(turn, block, true);
        if !query.is_empty() {
            self.search_in_block(query, block);
        }
    }
}
