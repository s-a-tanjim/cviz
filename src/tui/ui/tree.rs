use crate::analysis::FlatTreeRow;
use crate::model::format_tokens;
use crate::tui::app::{App, ClickAction};
use crate::tui::text::clip;
use crate::tui::theme::{
    BAR, BORDER_DIM, CACHED, ERROR, TEXT_DIM, TEXT_MAIN, TEXT_TITLE, cat_color, meter_spans, panel,
};
use crate::tui::widgets::{
    BorderControl, ListSpec, cat_label, draw_list, panel_with_controls, spans_width,
};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

/// View 2: tokens by category, tool and block, with details of the selected node if wide.
pub(super) fn draw_tree(f: &mut Frame, app: &mut App, area: Rect) {
    let rows = app.tree_rows();
    let show_sidebar = area.width >= 104;
    let (tree_area, side_area) = if show_sidebar {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(70), Constraint::Percentage(30)])
            .split(area);
        (cols[0], Some(cols[1]))
    } else {
        (area, None)
    };

    let controls = vec![
        BorderControl::btn("+", "expand all", false, ClickAction::TreeExpandAll),
        BorderControl::btn("-", "collapse all", false, ClickAction::TreeCollapseAll),
    ];
    let block = panel_with_controls(app, tree_area, "token tree", true, controls);
    let inner = block.inner(tree_area);
    f.render_widget(block, tree_area);

    app.hit_map.tree_list = Some(inner);

    let bar_w = if inner.width < 90 { 8 } else { 16 };
    let inner_w = inner.width as usize;

    let list = ListSpec {
        area: inner,
        len: rows.len(),
        selected: app.tree_selected,
        focused: true,
        row_height: 1,
    };
    draw_list(f, &mut app.tree_state, list, |i| {
        let r = &rows[i];
        let mut prefix = String::new();
        if r.depth > 0 {
            for &cont in &r.ancestor_continues {
                prefix.push_str(if cont { "│  " } else { "   " });
            }
            prefix.push_str(if r.is_last_sibling {
                "╰─ "
            } else {
                "├─ "
            });
        }
        let fold = if r.has_children {
            if r.is_expanded { "▾ " } else { "▸ " }
        } else {
            "  "
        };

        let bar_col = r.category.map(cat_color).unwrap_or(BAR);
        let mut spans = vec![
            Span::styled(
                format!(" {:>7} ", format_tokens(r.tokens)),
                Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{:>5.1}% ", r.pct_of_total),
                Style::default().fg(TEXT_DIM),
            ),
        ];
        spans.extend(meter_spans(r.pct_of_total / 100.0, bar_w, bar_col));
        spans.push(Span::raw("  "));
        spans.push(Span::styled(prefix, Style::default().fg(BORDER_DIM)));
        spans.push(Span::styled(fold, Style::default().fg(TEXT_DIM)));

        let badge = r.badge.as_ref().map(|b| format!("  [{b}]"));
        let badge_w = badge.as_deref().map_or(0, UnicodeWidthStr::width);
        let label_w = inner_w
            .saturating_sub(spans_width(&spans) as usize + badge_w)
            .max(12);
        spans.push(Span::styled(
            clip(node_label(r), label_w),
            Style::default().fg(if r.depth <= 1 { bar_col } else { TEXT_MAIN }),
        ));
        if let Some(b) = badge {
            let badge_col = if b.contains("error") { ERROR } else { TEXT_DIM };
            spans.push(Span::styled(b, Style::default().fg(badge_col)));
        }
        Line::from(spans).into()
    });

    // Optional right-side Node Details panel
    if let Some(s_area) = side_area {
        let side_block = panel("selected", false);
        let s_inner = side_block.inner(s_area);
        f.render_widget(side_block, s_area);

        let mut lines = Vec::new();
        if let Some(sel) = rows.get(app.tree_selected) {
            let col = sel.category.map(cat_color).unwrap_or(BAR);
            lines.push(Line::from(Span::styled(
                format!(" {}", clip(node_label(sel), 400)),
                Style::default().fg(col).add_modifier(Modifier::BOLD),
            )));
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::styled(" tokens   ", Style::default().fg(TEXT_DIM)),
                Span::styled(
                    format!("{} ({:.1}%)", format_tokens(sel.tokens), sel.pct_of_total),
                    Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
                ),
            ]));
            let mut m = vec![Span::styled(" share    ", Style::default().fg(TEXT_DIM))];
            m.extend(meter_spans(
                sel.pct_of_total / 100.0,
                (s_inner.width as usize).saturating_sub(12).clamp(6, 20),
                col,
            ));
            lines.push(Line::from(m));
            if let Some(ref b) = sel.badge {
                lines.push(Line::from(vec![
                    Span::styled(" status   ", Style::default().fg(TEXT_DIM)),
                    Span::styled(b.clone(), Style::default().fg(TEXT_MAIN)),
                ]));
            }
            lines.push(Line::from(""));
            if let Some(blk_idx) = sel.block_index
                && let Some(turn) = app.current_turn()
                && let Some(blk) = turn.blocks.get(blk_idx)
            {
                lines.push(Line::from(vec![
                    Span::styled(" block    ", Style::default().fg(TEXT_DIM)),
                    Span::styled(
                        format!(
                            "#{} · {} · since turn {}",
                            blk.index + 1,
                            blk.role,
                            blk.turn_added
                        ),
                        Style::default().fg(TEXT_MAIN),
                    ),
                ]));
                lines.push(Line::from(vec![
                    Span::styled(" cache    ", Style::default().fg(TEXT_DIM)),
                    Span::styled(
                        if blk.cached { "cached" } else { "not cached" },
                        Style::default().fg(if blk.cached { CACHED } else { TEXT_DIM }),
                    ),
                ]));
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    " content",
                    Style::default().fg(TEXT_DIM),
                )));
                for line in blk.content.lines().take(12) {
                    lines.push(Line::from(Span::styled(
                        format!(" {}", clip(line, s_inner.width.saturating_sub(2) as usize)),
                        Style::default().fg(TEXT_MAIN),
                    )));
                }
            }
        }
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), s_inner);
    }
}

/// Categories are named as in the other views.
fn node_label(row: &FlatTreeRow) -> &str {
    match row.category {
        Some(category) if row.label == category.label() => cat_label(category),
        _ => &row.label,
    }
}
