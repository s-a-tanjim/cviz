use crate::analysis::APPROXIMATE;
use crate::model::{format_delta, format_tokens};
use crate::tui::app::{App, ClickAction};
use crate::tui::text::clip;
use crate::tui::theme::{
    BORDER_DIM, CACHED, ERROR, TEXT_DIM, TEXT_MAIN, TEXT_MUTED, TEXT_TITLE, cat_color, panel,
};
use crate::tui::widgets::growth::draw_dual_braille_panel;
use crate::tui::widgets::{BorderControl, ListSpec, draw_list, panel_with_controls};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};

/// View 3: how the context grew, as a graph and turn by turn.
pub(super) fn draw_timeline(f: &mut Frame, app: &mut App, area: Rect) {
    let rows = app.timeline();
    let graph_h = (area.height * 30 / 100).clamp(6, 11);

    let vsplit = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(graph_h),
            Constraint::Min(4),
            // Constant while moving through the turns.
            Constraint::Length(5 + u16::from(rows.iter().any(|r| r.approximate))),
        ])
        .split(area);

    let graph_block = panel("trajectory", false);
    let g_inner = graph_block.inner(vsplit[0]);
    f.render_widget(graph_block, vsplit[0]);
    draw_dual_braille_panel(f, app, g_inner);

    let list_block = panel("turns", true);
    let l_inner = list_block.inner(vsplit[1]);
    f.render_widget(list_block, vsplit[1]);
    app.hit_map.timeline_list = Some(l_inner);

    let max_tok = app
        .trajectory()
        .max_tokens
        .max(app.session.context_limit / 4)
        .max(1);
    let bar_w = (l_inner.width as usize).saturating_sub(66).clamp(14, 54);

    let note_w = (l_inner.width as usize).saturating_sub(bar_w + 40).max(12);
    let turn_w = rows.len().to_string().len().max(2);
    let list = ListSpec {
        area: l_inner,
        len: rows.len(),
        selected: app.timeline_selected,
        focused: true,
        row_height: 1,
    };
    draw_list(f, &mut app.timeline_state, list, |i| {
        let row = &rows[i];
        let mut spans = vec![Span::styled(
            format!(" {:>turn_w$} │", row.turn_index),
            Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
        )];

        let mut used_cols = 0usize;
        for &(cat, toks) in &row.category_tokens {
            let w = ((toks as f64 / max_tok as f64) * bar_w as f64).round() as usize;
            let w = w.min(bar_w.saturating_sub(used_cols));
            if w > 0 {
                spans.push(Span::styled(
                    "█".repeat(w),
                    Style::default().fg(cat_color(cat)),
                ));
                used_cols += w;
            }
        }
        if used_cols < bar_w {
            spans.push(Span::styled(
                "·".repeat(bar_w - used_cols),
                Style::default().fg(TEXT_MUTED),
            ));
        }

        spans.push(Span::styled("│ ", Style::default().fg(BORDER_DIM)));
        spans.push(Span::styled(
            format!("{:>7} ", format_tokens(row.total_tokens)),
            Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(
            format!("{:>7}  ", format_delta(row.delta_tokens)),
            Style::default().fg(TEXT_DIM),
        ));

        if row.turn_index == 1 {
            spans.push(Span::styled("first turn  ", Style::default().fg(TEXT_DIM)));
        } else {
            spans.push(Span::styled(
                format!("{:>3.0}% cached ", row.cache_hit_pct),
                Style::default().fg(CACHED),
            ));
        }

        if let Some(ref c) = row.compaction {
            spans.push(Span::styled(
                format!(" compacted, {} freed", format_tokens(c.tokens_freed)),
                Style::default().fg(TEXT_TITLE),
            ));
        } else if let Some(ref buster) = row.cache_buster {
            spans.push(Span::styled(
                format!(" {}", clip(buster, note_w)),
                Style::default().fg(ERROR),
            ));
        } else if let Some(ref drv) = row.top_driver {
            spans.push(Span::styled(
                format!(" {}", clip(drv, note_w)),
                Style::default().fg(TEXT_DIM),
            ));
        }

        Line::from(spans).into()
    });

    let controls = vec![
        BorderControl::btn(
            "enter",
            "overview",
            false,
            ClickAction::TimelineOpenOverview,
        ),
        BorderControl::btn("d", "diff", false, ClickAction::TimelineOpenDiff),
    ];
    let insight_block = panel_with_controls(app, vsplit[2], "selected turn", false, controls);
    let i_inner = insight_block.inner(vsplit[2]);
    f.render_widget(insight_block, vsplit[2]);

    let detail_lines = if let Some(row) = rows.get(app.timeline_selected) {
        let mut lines = vec![Line::from(vec![
            Span::styled(
                format!(" Turn {} ", row.turn_index),
                Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    "{} total ({}) · {} cached ({:.1}%)",
                    format_tokens(row.total_tokens),
                    format_delta(row.delta_tokens),
                    format_tokens(row.cache_hit_tokens),
                    row.cache_hit_pct
                ),
                Style::default().fg(TEXT_MAIN),
            ),
        ])];
        if row.approximate {
            lines.push(Line::styled(
                format!(" {APPROXIMATE}"),
                Style::default().fg(TEXT_DIM),
            ));
        }
        if let Some(ref c) = row.compaction {
            lines.push(Line::from(Span::styled(
                format!(
                    " Compacted from {} to {}, {} freed. {}",
                    format_tokens(c.tokens_before),
                    format_tokens(c.tokens_after),
                    format_tokens(c.tokens_freed),
                    c.reason
                ),
                Style::default().fg(TEXT_MAIN),
            )));
        }
        if let Some(ref b) = row.cache_buster {
            lines.push(Line::from(Span::styled(
                format!(" Cache lost: {b}"),
                Style::default().fg(ERROR),
            )));
        }
        if let Some(ref d) = row.top_driver {
            lines.push(Line::from(Span::styled(
                format!(" Largest addition: {d}"),
                Style::default().fg(TEXT_MAIN),
            )));
        }
        lines
    } else {
        vec![Line::from(" Select a turn above.")]
    };

    f.render_widget(
        Paragraph::new(detail_lines).wrap(Wrap { trim: false }),
        i_inner,
    );
}
