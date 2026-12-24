//! The Issues tab: what wastes context, and what to do about it.

use super::home_view::padded;
use super::session_view::share;
use super::{Click, panel_with};
use crate::analysis::Severity;
use crate::insights::{SessionIssue, session_issues};
use crate::model::format_tokens;
use crate::tui::app::{App, ClickAction, Motion};
use crate::tui::text::Query;
use crate::tui::theme::{BG_SELECTED, ERROR, TEXT_DIM, TEXT_MAIN, TEXT_TITLE};
use crate::tui::widgets::session::push_wrapped;
use crate::tui::widgets::{
    BorderControl, draw_scrollbar, message, model_money, spans_width, split_line,
};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use std::sync::Arc;

/// Cells before the text: marker and severity.
const INDENT: usize = 11;

pub fn draw_issues(f: &mut Frame, app: &mut App, area: Rect) {
    let whole = app.whole_session_issues();
    let (title, items) = if whole {
        let model = Some(app.session.model.as_str());
        let total: f64 = app.history().turns.iter().map(|t| t.cost).sum();
        let title = format!("issues · whole session, {} est.", model_money(total, model));
        let issues = app.session_issues();
        let items = issues.iter().map(|issue| {
            let cost = model_money(issue.cost, model);
            let percent = share((issue.cost * 1e6) as usize, (total * 1e6) as usize);
            let text = [&*issue.title, &issue.detail, &issue.advice];
            issue_lines(
                issue.severity,
                format!("{cost}  {percent}"),
                text,
                area.width - 2,
            )
        });
        (title, items.collect::<Vec<_>>())
    } else {
        let Some(report) = app.lint_report() else {
            return;
        };
        let turn = app.active_turn_idx + 1;
        let title = match report.total_reclaimable_tokens {
            0 => format!("issues · turn {turn}"),
            n => format!(
                "issues · turn {turn} · ~{} tokens could be freed",
                format_tokens(n)
            ),
        };
        let items = report.findings.iter().map(|finding| {
            let waste = match finding.wasted_tokens {
                0 => String::new(),
                n if finding.rule == "cache-buster" => {
                    format!("~{} tokens once", format_tokens(n))
                }
                n => format!("~{} tokens", format_tokens(n)),
            };
            let text = [&*finding.title, &finding.detail, &finding.recommendation];
            issue_lines(finding.severity, waste, text, area.width - 2)
        });
        (title, items.collect())
    };
    let mut controls = Vec::new();
    if app.session.turns.len() > 1 {
        let action = ClickAction::Next(Click::IssueScope);
        controls.push(BorderControl::btn("a", "scope", false, action));
    }
    let block = panel_with(app, area, &title, true, controls);
    let inner = block.inner(area);
    f.render_widget(block, area);
    if items.is_empty() {
        let (what, checked) = if whole {
            (
                "Nothing stands out in this session.",
                "No costly cache losses, repeated reads, large output or unused tools.",
            )
        } else {
            (
                "This turn looks healthy.",
                "No duplicates, no unused tools, no oversized output, no lost cache.",
            )
        };
        let lines = Paragraph::new(message(what, &[checked])).wrap(Wrap { trim: false });
        f.render_widget(lines, padded(inner));
        return;
    }
    let len = items.len();
    let selected = app.selected_issue().min(len - 1);
    *app.issue_slot() = selected;

    // A blank line keeps neighbours apart.
    let height = inner.height as usize;
    let bottom = |from: usize| -> usize {
        items[from..=selected]
            .iter()
            .map(|i| i.len() + 1)
            .sum::<usize>()
            - 1
    };
    let mut first = app.lint_state.offset().min(selected);
    while first < selected && bottom(first) > height {
        first += 1;
    }
    // Use space that opened up below the last one.
    while first > 0 {
        let rest: usize = items[first - 1..].iter().map(|i| i.len() + 1).sum();
        if rest - 1 > height {
            break;
        }
        first -= 1;
    }
    *app.lint_state.offset_mut() = first;

    let mut y = inner.y;
    let mut visible = 0;
    for (i, lines) in items.into_iter().enumerate().skip(first) {
        let left = inner.bottom().saturating_sub(y);
        // Half an advice helps nobody, unless it is the only one there is room for.
        if left == 0 || lines.len() as u16 > left && i > first {
            break;
        }
        let rect = Rect {
            y,
            height: (lines.len() as u16).min(left),
            ..inner
        };
        y = (y + lines.len() as u16 + 1).min(inner.bottom());
        f.render_widget(Paragraph::new(lines), rect);
        if i == selected {
            let highlight = Style::default().bg(BG_SELECTED);
            f.buffer_mut().set_style(rect, highlight);
        }
        app.hit_map.next.issues.push((rect, i));
        visible += 1;
    }
    app.hit_map.next.list = Some(inner);
    draw_scrollbar(f, inner, first, visible, len, true);
}

/// Severity and title with what it costs beside it, then the detail and the advice.
fn issue_lines(
    severity: Severity,
    waste: String,
    [title, detail, advice]: [&str; 3],
    width: u16,
) -> Vec<Line<'static>> {
    let (word, color) = match severity {
        Severity::Error => ("serious", ERROR),
        Severity::Warning => ("warning", TEXT_TITLE),
        Severity::Info => ("note", TEXT_DIM),
    };
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let waste = vec![Span::styled(
        format!("  {waste} "),
        Style::default().fg(TEXT_TITLE),
    )];
    let text_w = (width as usize).saturating_sub(INDENT + 1);
    let title_w = text_w.saturating_sub(spans_width(&waste) as usize);
    let none = Query::default();
    let mut text = Vec::new();
    push_wrapped(&mut text, title, title_w, 3, &none, bold.fg(TEXT_TITLE));
    let dim = Style::default().fg(TEXT_DIM);
    push_wrapped(&mut text, detail, text_w, 4, &none, dim);
    let main = Style::default().fg(TEXT_MAIN);
    push_wrapped(&mut text, advice, text_w, 4, &none, main);

    let mut waste = Some(waste);
    (text.into_iter().enumerate())
        .map(|(i, line)| {
            let lead = match i {
                0 => Span::styled(format!("  {word:<w$}", w = INDENT - 2), bold.fg(color)),
                _ => Span::raw(" ".repeat(INDENT)),
            };
            let mut spans = vec![lead];
            spans.extend(line.spans);
            split_line(spans, waste.take().unwrap_or_default(), width)
        })
        .collect()
}

impl App {
    /// Whether the tab is about the session as a whole. With one turn that is the same.
    pub(super) fn whole_session_issues(&self) -> bool {
        !self.next.turn_issues && self.session.turns.len() > 1
    }

    pub(super) fn session_issues(&self) -> Arc<Vec<SessionIssue>> {
        self.derived.session_issues.get(self.session_rev(), || {
            session_issues(&self.session, &self.history(), &self.lint_context())
        })
    }

    pub(super) fn issue_count(&self) -> usize {
        if self.whole_session_issues() {
            self.session_issues().len()
        } else {
            self.lint_report().map_or(0, |r| r.findings.len())
        }
    }

    pub(super) fn issue_slot(&mut self) -> &mut usize {
        if self.whole_session_issues() {
            &mut self.next.issue
        } else {
            &mut self.lint_selected
        }
    }

    pub(super) fn selected_issue(&self) -> usize {
        if self.whole_session_issues() {
            self.next.issue
        } else {
            self.lint_selected
        }
    }

    pub(super) fn toggle_issue_scope(&mut self) {
        if self.session.turns.len() > 1 {
            self.next.turn_issues = !self.next.turn_issues;
            self.lint_state = Default::default();
        }
    }

    pub(super) fn move_issue(&mut self, motion: Motion) {
        let len = self.issue_count();
        let page = self.hit_map.next.issues.len();
        if let Some(issue) = super::step(motion, self.selected_issue(), page, len, |_| true) {
            *self.issue_slot() = issue;
        }
    }

    /// Show what the selected issue is about, which may be in another turn.
    pub(super) fn open_issue(&mut self) {
        let at = self.selected_issue();
        if self.whole_session_issues() {
            let issues = self.session_issues();
            match issues.get(at) {
                Some(SessionIssue {
                    turn,
                    block: Some(block),
                    ..
                }) => self.jump_to_block(*turn, *block, false),
                Some(issue) => self.jump_to_turn(issue.turn),
                None => {}
            }
            return;
        }
        let Some(finding) = (self.lint_report()).and_then(|r| r.findings.get(at).cloned()) else {
            return;
        };
        let Some(block) = finding.block_index else {
            self.notify("Concerns the whole turn");
            return;
        };
        let turn = finding.block_turn.map_or(self.active_turn_idx, |t| t - 1);
        self.jump_to_block(turn, block, false);
    }
}
