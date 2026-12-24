use crate::analysis::{DiffKind, Severity};
use crate::model::{format_delta, format_tokens};
use crate::tui::app::{App, ClickAction, LintDiffFocus};
use crate::tui::text::clip;
use crate::tui::theme::{ERROR, TEXT_DIM, TEXT_MAIN, TEXT_MUTED, TEXT_TITLE, cat_color};
use crate::tui::widgets::{BorderControl, ListSpec, cat_label, draw_list, panel_with_controls};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span, Text};

/// View 5: what wastes context in this turn, and what changed since an earlier one.
pub(super) fn draw_lint_diff(f: &mut Frame, app: &mut App, area: Rect) {
    let vsplit = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(48), Constraint::Percentage(52)])
        .split(area);

    // Top: Linter findings
    if let Some(rep) = app.lint_report() {
        let focused = app.lint_diff_focus == LintDiffFocus::Lint;
        let figure = BorderControl::text(format!(
            "~{} reclaimable",
            format_tokens(rep.total_reclaimable_tokens)
        ));
        let title = format!("findings  {}", rep.findings.len());
        let block = panel_with_controls(app, vsplit[0], &title, focused, vec![figure]);
        let inner = block.inner(vsplit[0]);
        f.render_widget(block, vsplit[0]);
        app.hit_map.lint_list = Some(inner);

        if rep.findings.is_empty() {
            f.render_widget(
                Line::styled(
                    " Nothing wasteful found: no duplicates, unused tools or lost cache.",
                    Style::default().fg(TEXT_DIM),
                ),
                inner,
            );
        }
        let list = ListSpec {
            area: inner,
            len: rep.findings.len(),
            selected: app.lint_selected,
            focused,
            row_height: 2,
        };
        draw_list(f, &mut app.lint_state, list, |i| {
            let fnd = &rep.findings[i];
            let col = match fnd.severity {
                Severity::Error => ERROR,
                Severity::Warning => TEXT_TITLE,
                Severity::Info => TEXT_DIM,
            };
            let waste = if fnd.wasted_tokens > 0 {
                format!("  ~{} wasted", format_tokens(fnd.wasted_tokens))
            } else {
                String::new()
            };
            let title_w = (inner.width as usize).saturating_sub(11 + fnd.rule.len() + waste.len());
            Text::from(vec![
                Line::from(vec![
                    Span::styled(
                        format!(" {:<7} ", fnd.severity.label().to_lowercase()),
                        Style::default().fg(col).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(format!("{}  ", fnd.rule), Style::default().fg(TEXT_MUTED)),
                    Span::styled(
                        clip(&fnd.title, title_w),
                        Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(waste, Style::default().fg(TEXT_DIM)),
                ]),
                Line::from(vec![
                    Span::raw("         "),
                    Span::styled(
                        clip(
                            &fnd.recommendation,
                            (inner.width as usize).saturating_sub(9),
                        ),
                        Style::default().fg(TEXT_DIM),
                    ),
                ]),
            ])
        });
    }

    // Bottom: Turn-to-Turn Diff with clickable [<] [>] baseline controls
    if let Some(diff) = app.diff() {
        let focused = app.lint_diff_focus == LintDiffFocus::Diff;
        let title = format!(
            "changes from turn {} to {}  {} tokens",
            diff.from_turn,
            diff.to_turn,
            format_delta(diff.net_delta)
        );
        let controls = vec![
            BorderControl::btn("<", "earlier", false, ClickAction::DiffFromPrev),
            BorderControl::btn(">", "later baseline", false, ClickAction::DiffFromNext),
        ];
        let block = panel_with_controls(app, vsplit[1], &title, focused, controls);
        let inner = block.inner(vsplit[1]);
        f.render_widget(block, vsplit[1]);
        app.hit_map.diff_list = Some(inner);

        if diff.entries.is_empty() {
            f.render_widget(
                Line::styled(
                    " No differences between these turns. Press < or > to compare with another one.",
                    Style::default().fg(TEXT_DIM),
                ),
                inner,
            );
        }
        let list = ListSpec {
            area: inner,
            len: diff.entries.len(),
            selected: app.diff_selected,
            focused,
            row_height: 1,
        };
        draw_list(f, &mut app.diff_state, list, |i| {
            let e = &diff.entries[i];
            let (sym, col, tok) = match e.kind {
                DiffKind::Added => (
                    "+",
                    TEXT_TITLE,
                    format!("+{}", format_tokens(e.tokens_after)),
                ),
                DiffKind::Removed => (
                    "-",
                    TEXT_DIM,
                    format!("-{}", format_tokens(e.tokens_before)),
                ),
                DiffKind::Mutated => (
                    "~",
                    TEXT_TITLE,
                    format!(
                        "{}→{}",
                        format_tokens(e.tokens_before),
                        format_tokens(e.tokens_after)
                    ),
                ),
                DiffKind::Unchanged => ("=", TEXT_MUTED, format_tokens(e.tokens_after)),
            };
            let mut spans = vec![
                Span::styled(
                    format!(" {sym} {:>11}  ", tok),
                    Style::default().fg(col).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{:<12} ", cat_label(e.category)),
                    Style::default().fg(cat_color(e.category)),
                ),
                Span::styled(
                    clip(&e.label, (inner.width as usize).saturating_sub(40)),
                    Style::default().fg(TEXT_MAIN),
                ),
            ];
            if e.cache_buster {
                spans.push(Span::styled("  cache lost", Style::default().fg(ERROR)));
            }
            Line::from(spans).into()
        });
    }
}
