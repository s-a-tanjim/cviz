//! The Issues tab: what wastes context, and what to do about it.

use super::home_view::padded;
use crate::analysis::{LintFinding, Severity};
use crate::model::format_tokens;
use crate::tui::app::{App, Motion};
use crate::tui::text::Query;
use crate::tui::theme::{BG_SELECTED, ERROR, TEXT_DIM, TEXT_MAIN, TEXT_TITLE, panel};
use crate::tui::widgets::session::push_wrapped;
use crate::tui::widgets::{draw_scrollbar, message, spans_width, split_line};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};

/// Cells before the text: marker and severity.
const INDENT: usize = 11;

pub fn draw_issues(f: &mut Frame, app: &mut App, area: Rect) {
    let Some(report) = app.lint_report() else {
        return;
    };
    let title = match report.total_reclaimable_tokens {
        0 => "issues in this turn".to_string(),
        n => format!(
            "issues in this turn · ~{} tokens could be freed",
            format_tokens(n)
        ),
    };
    let block = panel(&title, true);
    let inner = block.inner(area);
    f.render_widget(block, area);
    if report.findings.is_empty() {
        let lines = message(
            "This turn looks healthy.",
            &["No duplicates, no unused tools, no oversized output, no lost cache."],
        );
        let lines = Paragraph::new(lines).wrap(Wrap { trim: false });
        f.render_widget(lines, padded(inner));
        return;
    }
    app.lint_selected = app.lint_selected.min(report.findings.len() - 1);
    let selected = app.lint_selected;
    let items: Vec<Vec<Line>> = (report.findings.iter())
        .map(|finding| issue_lines(finding, inner.width))
        .collect();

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
    draw_scrollbar(f, inner, first, visible, report.findings.len(), true);
}

fn issue_lines(finding: &LintFinding, width: u16) -> Vec<Line<'static>> {
    let (word, color) = match finding.severity {
        Severity::Error => ("serious", ERROR),
        Severity::Warning => ("warning", TEXT_TITLE),
        Severity::Info => ("note", TEXT_DIM),
    };
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let waste = match finding.wasted_tokens {
        0 => Vec::new(),
        n => {
            let once = if finding.rule == "cache-buster" {
                " once"
            } else {
                ""
            };
            let text = format!("  ~{} tokens{once} ", format_tokens(n));
            vec![Span::styled(text, Style::default().fg(TEXT_TITLE))]
        }
    };
    let text_w = (width as usize).saturating_sub(INDENT + 1);
    let title_w = text_w.saturating_sub(spans_width(&waste) as usize);
    let none = Query::default();
    let mut text = Vec::new();
    push_wrapped(
        &mut text,
        &finding.title,
        title_w,
        3,
        &none,
        bold.fg(TEXT_TITLE),
    );
    let dim = Style::default().fg(TEXT_DIM);
    push_wrapped(&mut text, &finding.detail, text_w, 4, &none, dim);
    let main = Style::default().fg(TEXT_MAIN);
    push_wrapped(&mut text, &finding.recommendation, text_w, 4, &none, main);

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
    pub(super) fn move_issue(&mut self, motion: Motion) {
        let len = self.lint_report().map_or(0, |r| r.findings.len());
        let page = self.hit_map.next.issues.len();
        if let Some(issue) = super::step(motion, self.lint_selected, page, len, |_| true) {
            self.lint_selected = issue;
        }
    }
}
