//! The Turns tab: one line per request, under the message it answers, and what the selected one
//! cost and changed.

use super::session_view::{describe, without_category};
use super::strip::short_cause;
use super::{clip_words, panel_with};
use crate::analysis::{DiffEntry, DiffKind, TimelineRow, TurnDiff};
use crate::history::{CacheLoss, History, LossCause, TurnFacts, prompt_text};
use crate::model::{BlockCategory, Session, Turn, format_delta, format_tokens};
use crate::tokenizer::model_pricing;
use crate::tui::app::{App, ClickAction, Motion};
use crate::tui::text::Query;
use crate::tui::theme::{
    CACHED, ERROR, TEXT_DIM, TEXT_MAIN, TEXT_MUTED, TEXT_TITLE, cat_color, panel,
};
use crate::tui::widgets::session::push_wrapped;
use crate::tui::widgets::{
    BorderControl, ListSpec, cat_label, count, draw_list, model_money, spans_width,
};
use chrono::Local;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnRow {
    /// The message that the turns below answer: turn and block.
    Prompt(usize, usize),
    Turn(usize),
}

pub fn draw_turns(f: &mut Frame, app: &mut App, area: Rect) {
    let [turns, detail] = if area.width >= 104 {
        Layout::horizontal([Constraint::Percentage(63), Constraint::Percentage(37)]).areas(area)
    } else {
        Layout::vertical([Constraint::Percentage(52), Constraint::Percentage(48)]).areas(area)
    };
    draw_list_of_turns(f, app, turns);
    draw_detail(f, app, detail);
}

fn bold() -> Style {
    Style::default().add_modifier(Modifier::BOLD)
}

fn draw_list_of_turns(f: &mut Frame, app: &mut App, area: Rect) {
    let block = panel("requests", !app.next.in_changes);
    let inner = block.inner(area);
    f.render_widget(block, area);
    let headed = u16::from(inner.height >= 5);
    let [head, list] =
        Layout::vertical([Constraint::Length(headed), Constraint::Min(1)]).areas(inner);
    app.hit_map.next.list = Some(list);

    let session = Arc::clone(&app.session);
    let (rows, history, timeline) = (app.turn_rows(), app.history(), app.timeline());
    let columns = Columns::fit(inner.width as usize, timeline.len());
    f.render_widget(columns.heading(), head);
    let largest = timeline.iter().map(|r| r.total_tokens).max().unwrap_or(1);
    let spec = ListSpec {
        area: list,
        len: rows.len(),
        selected: app.turn_row(),
        focused: !app.next.in_changes,
        row_height: 1,
    };
    draw_list(f, &mut app.timeline_state, spec, |i| match rows[i] {
        TurnRow::Prompt(turn, block) => {
            let text = prompt_text(&session.turns[turn].blocks[block]).unwrap_or_default();
            Line::from(vec![
                Span::styled(" ▌ ", Style::default().fg(cat_color(BlockCategory::User))),
                Span::styled(
                    clip_words(&text, columns.width.saturating_sub(4)),
                    bold().fg(TEXT_MAIN),
                ),
            ])
            .into()
        }
        TurnRow::Turn(at) => {
            let turn = &session.turns[at];
            columns
                .line(&session, turn, &timeline[at], &history.turns[at], largest)
                .into()
        }
    });
}

/// Which columns there is room for.
struct Columns {
    width: usize,
    turn: usize,
    time: bool,
    bar: usize,
    cost: bool,
}

impl Columns {
    fn fit(width: usize, turns: usize) -> Self {
        Self {
            width,
            turn: turns.to_string().len().max(4),
            time: width >= 70,
            bar: match width {
                0..56 => 0,
                _ => (width / 9).min(16),
            },
            cost: width >= 48,
        }
    }

    fn heading(&self) -> Line<'static> {
        let mut text = format!(" {:>w$} ", "turn", w = self.turn);
        if self.time {
            text += " time  ";
        }
        if self.bar > 0 {
            text += &" ".repeat(self.bar + 1);
        }
        text += "  window   change cached";
        if self.cost {
            text += "    cost";
        }
        text += "  what happened";
        Line::styled(
            super::clip(&text, self.width),
            Style::default().fg(TEXT_MUTED),
        )
    }

    fn line(
        &self,
        session: &Session,
        turn: &Turn,
        row: &TimelineRow,
        facts: &TurnFacts,
        largest: usize,
    ) -> Line<'static> {
        let dim = Style::default().fg(TEXT_DIM);
        let mut spans = vec![Span::styled(
            format!(" {:>w$} ", row.turn_index, w = self.turn),
            bold().fg(TEXT_TITLE),
        )];
        if self.time {
            let time = turn.timestamp.map_or_else(String::new, |t| {
                t.with_timezone(&Local).format("%H:%M").to_string()
            });
            spans.push(Span::styled(format!("{time:>5}  "), dim));
        }
        if self.bar > 0 {
            spans.extend(mini_bar(&row.category_tokens, largest, self.bar));
            spans.push(Span::raw(" "));
        }
        let main = Style::default().fg(TEXT_MAIN);
        spans.push(Span::styled(
            format!("{:>8}", format_tokens(row.total_tokens)),
            main,
        ));
        let change = match row.turn_index {
            1 => "first".to_string(),
            _ => format_delta(row.delta_tokens),
        };
        spans.push(Span::styled(format!("{change:>9}"), dim));
        let cached = if facts.loss.is_some() { ERROR } else { CACHED };
        spans.push(Span::styled(
            format!("{:>6.0}%", row.cache_hit_pct),
            Style::default().fg(cached),
        ));
        if self.cost {
            let model = turn.model.as_deref().unwrap_or(&session.model);
            let cost = model_money(facts.cost, Some(model));
            spans.push(Span::styled(format!("{cost:>8}"), main));
        }
        spans.push(Span::raw("  "));
        let mut room = self.width.saturating_sub(spans_width(&spans) as usize);
        let event = match (&row.compaction, &facts.loss) {
            (Some(c), _) => Some((
                format!("compacted, {} freed", format_tokens(c.tokens_freed)),
                "compacted",
                bold().fg(TEXT_TITLE),
            )),
            (None, Some(loss)) => Some((
                format!("cache lost, {}", short_cause(&loss.cause)),
                "cache lost",
                Style::default().fg(ERROR),
            )),
            _ => None,
        };
        if let Some((long, short, style)) = event {
            let text = if long.len() <= room {
                long
            } else {
                short.into()
            };
            let text = clip_words(&text, room);
            room = room.saturating_sub(text.len() + 3);
            spans.push(Span::styled(text, style));
            if room < 12 {
                return Line::from(spans);
            }
            spans.push(Span::styled(" · ", Style::default().fg(TEXT_MUTED)));
        }
        spans.push(Span::styled(clip_words(&what(turn, facts), room), dim));
        Line::from(spans)
    }
}

/// What a turn added, in the words of its blocks.
fn what(turn: &Turn, facts: &TurnFacts) -> String {
    let name = |i: &usize| {
        let block = &turn.blocks[*i];
        without_category(block.category, &describe(block)).to_string()
    };
    let shown: Vec<String> = facts.news.iter().take(3).map(name).collect();
    shown.join(", ")
}

fn mini_bar(parts: &[(BlockCategory, usize)], max: usize, width: usize) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let (mut sum, mut filled) = (0, 0);
    for &(category, tokens) in parts {
        sum += tokens;
        let end = (sum * width).div_ceil(max.max(1)).min(width);
        // Rounding the running sum keeps the length right however many parts there are.
        if end > filled {
            let color = Style::default().fg(cat_color(category));
            spans.push(Span::styled("▆".repeat(end - filled), color));
            filled = end;
        }
    }
    spans.push(Span::raw(" ".repeat(width - filled)));
    spans
}

// ── The selected request ─────────────────────────────────────────────────────

fn draw_detail(f: &mut Frame, app: &mut App, area: Rect) {
    let Some(diff) = app.diff() else {
        return;
    };
    let session = Arc::clone(&app.session);
    let Some(turn) = session.turns.get(app.active_turn_idx) else {
        return;
    };
    let previous = app.diff_from_turn_idx + 1 == app.active_turn_idx;
    let first = app.active_turn_idx == 0 && app.diff_from_turn_idx == 0;
    let title = if first || previous {
        format!("turn {}", diff.to_turn)
    } else {
        format!("turn {} against {}", diff.to_turn, diff.from_turn)
    };
    let mut controls = Vec::new();
    if session.turns.len() > 1 {
        controls.extend([
            BorderControl::btn("<", "earlier", false, ClickAction::DiffFromPrev),
            BorderControl::btn(">", "later", false, ClickAction::DiffFromNext),
        ]);
    }
    let focused = app.next.in_changes;
    let block = panel_with(app, area, &title, focused, controls);
    let inner = block.inner(area);
    f.render_widget(block, area);

    let history = app.history();
    let facts = &history.turns[app.active_turn_idx];
    let mut lines = Vec::new();
    // The list of changes needs a few lines to be of use.
    let spare = (inner.height as usize).saturating_sub(5);
    if spare >= 6 {
        lines.extend(bill(&session, turn, facts, inner.width));
        lines.push(Line::default());
    }
    if let Some(loss) = &facts.loss {
        let text = explain_loss(turn, loss);
        let width = inner.width.saturating_sub(2) as usize;
        let rows = spare.saturating_sub(lines.len()).clamp(1, 5);
        let mut wrapped = Vec::new();
        let style = Style::default().fg(ERROR);
        push_wrapped(&mut wrapped, &text, width, rows, &Query::default(), style);
        for line in &mut wrapped {
            line.spans.insert(0, Span::raw(" "));
        }
        lines.extend(wrapped);
    }
    lines.push(summary(&diff, turn, previous, first));
    let head = lines.len() as u16;
    let [top, list] = Layout::vertical([Constraint::Length(head), Constraint::Min(0)]).areas(inner);
    f.render_widget(Paragraph::new(lines), top);
    app.hit_map.next.changes = Some(list);
    draw_changes(f, app, list, &diff, &session);
}

/// Where the money went: tokens and price by how they were billed.
fn bill(session: &Session, turn: &Turn, facts: &TurnFacts, width: u16) -> Vec<Line<'static>> {
    let Some(usage) = turn.usage.as_ref().filter(|u| u.input_tokens > 0) else {
        return vec![Line::styled(
            " No usage was reported for this request.",
            Style::default().fg(TEXT_DIM),
        )];
    };
    let model = turn.model.as_deref().unwrap_or(&session.model);
    let price = model_pricing(model, usage.input_tokens);
    let read = turn.cache_prefix_tokens.min(usage.input_tokens);
    let written = usage.cache_write_tokens.min(usage.input_tokens - read);
    let plain = usage.input_tokens - read - written;
    let rows = [
        ("read from cache", read, price.cache_read_per_m, CACHED),
        (
            "written to cache",
            written,
            price.cache_write_per_m,
            TEXT_MAIN,
        ),
        ("sent, not cached", plain, price.input_per_m, TEXT_MAIN),
        ("answer", usage.output_tokens, price.output_per_m, TEXT_MAIN),
    ];
    let dim = Style::default().fg(TEXT_DIM);
    let mut lines: Vec<Line> = rows
        .into_iter()
        .filter(|(_, tokens, ..)| *tokens > 0)
        .map(|(name, tokens, per_m, color)| {
            let cost = tokens as f64 * per_m / 1_000_000.0;
            let mut spans = vec![
                Span::styled(format!(" {name:<17}"), dim),
                Span::styled(
                    format!("{:>8}", format_tokens(tokens)),
                    Style::default().fg(color),
                ),
                Span::styled(
                    format!("{:>9}", model_money(cost, Some(model))),
                    Style::default().fg(TEXT_MAIN),
                ),
            ];
            if width >= 48 {
                spans.push(Span::styled(format!("   at ${per_m:.2} per M"), dim));
            }
            Line::from(spans)
        })
        .collect();
    let total = usage.input_tokens + usage.output_tokens;
    lines.push(Line::from(vec![
        Span::styled(format!(" {:<17}", "in total, est."), dim),
        Span::styled(
            format!("{:>8}", format_tokens(total)),
            bold().fg(TEXT_TITLE),
        ),
        Span::styled(
            format!("{:>9}", model_money(facts.cost, Some(model))),
            bold().fg(TEXT_TITLE),
        ),
    ]));
    lines
}

fn explain_loss(turn: &Turn, loss: &CacheLoss) -> String {
    let lost = format!(
        "Cache lost: {} tokens were processed again, about {} extra.",
        format_tokens(loss.tokens),
        crate::tui::widgets::money(loss.cost),
    );
    let why = match &loss.cause {
        LossCause::Changed(block) => {
            let label = turn.blocks.get(*block).map_or("", |b| &b.label);
            format!(
                "Block #{} changed ({label}), and everything after it had to follow.",
                block + 1
            )
        }
        LossCause::ModelSwitch => "The model was switched, and each has its own cache.".into(),
        LossCause::Idle(_) => format!(
            "{} to the previous request, and a cache entry lives 5 minutes unless it was written for longer.",
            short_cause(&loss.cause).replacen("idle for", "It was", 1)
        ),
        LossCause::Unknown => "Nothing in the transcript explains it.".into(),
    };
    format!("{lost} {why}")
}

fn summary(diff: &TurnDiff, turn: &Turn, previous: bool, first: bool) -> Line<'static> {
    let dim = Style::default().fg(TEXT_DIM);
    if first {
        let all = count(turn.blocks.len() as u64, "block");
        return Line::styled(format!(" The first turn: all {all} are new."), dim);
    }
    if previous && let Some(c) = &turn.compaction {
        let text = format!(
            " compacted · {} → {}, {} kept",
            format_tokens(c.tokens_before),
            format_tokens(c.tokens_after),
            count(diff.unchanged_blocks as u64, "block"),
        );
        return Line::styled(text, bold().fg(TEXT_TITLE));
    }
    Line::from(vec![
        Span::styled(" what changed  ", dim),
        Span::styled(format_delta(diff.net_delta), bold().fg(TEXT_TITLE)),
        Span::styled(
            format!(" net, {} in", format_tokens(diff.added_tokens)),
            dim,
        ),
        Span::styled(format!(", {} out", format_tokens(diff.removed_tokens)), dim),
    ])
}

fn draw_changes(f: &mut Frame, app: &mut App, area: Rect, diff: &TurnDiff, session: &Session) {
    let entries = app.listed_changes(diff);
    if entries.is_empty() {
        let line = Line::styled(" Nothing changed.", Style::default().fg(TEXT_DIM));
        f.render_widget(line, area);
        return;
    }
    app.next.change = app.next.change.min(entries.len() - 1);
    let spec = ListSpec {
        area,
        len: entries.len(),
        selected: app.next.change,
        focused: app.next.in_changes,
        row_height: 1,
    };
    let (to, from) = (app.active_turn_idx, app.diff_from_turn_idx);
    draw_list(f, &mut app.next.change_state, spec, |i| {
        change_line(entries[i], session, to, from, area.width as usize).into()
    });
}

fn change_line(
    entry: &DiffEntry,
    session: &Session,
    to: usize,
    from: usize,
    width: usize,
) -> Line<'static> {
    let (sign, tokens) = match entry.kind {
        DiffKind::Added => ("+", format_tokens(entry.tokens_after)),
        DiffKind::Removed => ("-", format_tokens(entry.tokens_before)),
        DiffKind::Mutated => ("~", format_delta(entry.delta_tokens)),
        DiffKind::Unchanged => ("=", format_tokens(entry.tokens_after)),
    };
    let block = match (entry.block_index_after, entry.block_index_before) {
        (Some(i), _) => session.turns[to].blocks.get(i),
        (None, Some(i)) => session.turns[from].blocks.get(i),
        _ => None,
    };
    let label = block.map_or_else(|| entry.label.clone(), describe);
    let label = without_category(entry.category, &label);
    let removed = entry.kind == DiffKind::Removed;
    let color = if removed { TEXT_DIM } else { TEXT_TITLE };
    Line::from(vec![
        Span::styled(format!(" {sign}{tokens:>8}  "), bold().fg(color)),
        Span::styled("■ ", Style::default().fg(cat_color(entry.category))),
        Span::styled(
            format!("{:<13}", cat_label(entry.category)),
            Style::default().fg(TEXT_DIM),
        ),
        Span::styled(
            clip_words(label, width.saturating_sub(28)),
            Style::default().fg(if removed { TEXT_DIM } else { TEXT_MAIN }),
        ),
    ])
}

// ── State ────────────────────────────────────────────────────────────────────

impl App {
    /// Every turn, below the message it answers.
    pub(super) fn turn_rows(&self) -> Arc<Vec<TurnRow>> {
        let key = self.session_rev();
        self.next.turn_rows.get(key, || {
            let history = self.history();
            let mut rows = Vec::new();
            for (at, facts) in history.turns.iter().enumerate() {
                rows.extend(facts.prompt.map(|block| TurnRow::Prompt(at, block)));
                rows.push(TurnRow::Turn(at));
            }
            rows
        })
    }

    pub(super) fn turn_row(&self) -> usize {
        let here = TurnRow::Turn(self.active_turn_idx);
        let rows = self.turn_rows();
        rows.iter().position(|r| *r == here).unwrap_or(0)
    }

    pub(super) fn select_turn_row(&mut self, row: usize) {
        match self.turn_rows().get(row) {
            Some(TurnRow::Turn(turn) | TurnRow::Prompt(turn, _))
                if *turn != self.active_turn_idx =>
            {
                self.set_turn(*turn);
            }
            _ => {}
        }
    }

    pub(super) fn move_turn(&mut self, motion: Motion) {
        let page = self.hit_map.next.list.map_or(1, |r| r.height as usize);
        let rows = self.turn_rows();
        let is_turn = |i: usize| matches!(rows[i], TurnRow::Turn(_));
        if let Some(row) = super::step(motion, self.turn_row(), page, rows.len(), is_turn) {
            self.select_turn_row(row);
        }
    }

    /// The changes in the order that tells the story: what was dropped comes first in a
    /// compaction, and estimates that merely moved come last.
    fn listed_changes<'a>(&self, diff: &'a TurnDiff) -> Vec<&'a DiffEntry> {
        let compacted = (self.current_turn()).is_some_and(|t| t.compaction.is_some())
            && self.diff_from_turn_idx < self.active_turn_idx;
        let mut entries: Vec<&DiffEntry> = (diff.entries.iter())
            .filter(|e| {
                e.tokens_before + e.tokens_after > 0 || e.category != BlockCategory::Unitemised
            })
            .collect();
        entries.sort_by_key(|e| match e.kind {
            DiffKind::Removed if compacted => 0,
            DiffKind::Mutated if e.category == BlockCategory::Unitemised => 2,
            _ => 1,
        });
        entries
    }

    pub(super) fn move_change(&mut self, motion: Motion) {
        let Some(diff) = self.diff() else {
            return;
        };
        let len = self.listed_changes(&diff).len();
        let page = self.hit_map.next.changes.map_or(1, |r| r.height as usize);
        if let Some(change) = super::step(motion, self.next.change, page, len, |_| true) {
            self.next.change = change;
        }
    }

    /// From the turn into its changes.
    pub(super) fn enter_changes(&mut self) {
        let some = (self.diff()).is_some_and(|d| !self.listed_changes(&d).is_empty());
        if some {
            self.next.in_changes = true;
        } else {
            self.notify("Nothing changed in this turn");
        }
    }

    /// Show the selected change's block, which only the earlier turn has if it was removed.
    pub(super) fn open_change(&mut self) {
        let Some(diff) = self.diff() else {
            return;
        };
        let target = self.listed_changes(&diff).get(self.next.change).map(|e| {
            let after = e.block_index_after.map(|b| (self.active_turn_idx, b));
            after.or(e.block_index_before.map(|b| (self.diff_from_turn_idx, b)))
        });
        match target.flatten() {
            Some((turn, block)) => self.jump_to_block(turn, block, true),
            None => self.notify("Not a single block"),
        }
    }

    /// Go to the next turn, or previous, that `wanted` holds for, around the end if need be.
    /// Returns whether there is any.
    fn step_to(&mut self, forward: bool, wanted: impl Fn(&App, &History, usize) -> bool) -> bool {
        let (len, at) = (self.session.turns.len(), self.active_turn_idx);
        let history = self.history();
        let found = (1..=len)
            .map(|d| if forward { at + d } else { at + len - d } % len)
            .find(|&i| wanted(self, &history, i));
        if let Some(turn) = found.filter(|t| *t != at) {
            self.set_turn(turn);
        }
        found.is_some()
    }

    /// Compactions and lost caches.
    pub(super) fn step_event(&mut self, forward: bool) {
        let is_event = |app: &App, history: &History, i: usize| is_event(&app.session, history, i);
        if !self.step_to(forward, is_event) {
            self.notify("No compaction and no lost cache in this session");
        }
    }

    pub(super) fn step_prompt(&mut self, forward: bool) {
        if !self.step_to(forward, |_, history, i| history.turns[i].prompt.is_some()) {
            self.notify("No message of yours in this session");
        }
    }

    pub(super) fn has_events(&self) -> bool {
        let history = self.history();
        (0..self.session.turns.len()).any(|i| is_event(&self.session, &history, i))
    }

    pub(super) fn shift_changes_base(&mut self, later: bool) {
        self.next.change = 0;
        self.shift_diff_base(later);
    }
}

fn is_event(session: &Session, history: &History, turn: usize) -> bool {
    session.turns[turn].compaction.is_some() || history.turns[turn].loss.is_some()
}
