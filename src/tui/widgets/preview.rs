//! A block's content, and the popup that filters blocks.

use super::{ListSpec, count, draw_list, draw_scrollbar, option_popup};
use crate::model::format_tokens;
use crate::tui::app::{App, InspectorFilter};
use crate::tui::text::{WrapRow, highlight};
use crate::tui::theme::{KEY, TEXT_DIM, TEXT_MAIN, TEXT_MUTED, TEXT_TITLE};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{ListState, Paragraph};

/// Settle how far the preview of `block` is scrolled in `area` and say which lines that shows.
pub fn preview_position(app: &mut App, area: Rect, block: usize) -> String {
    app.hit_map.inspector_preview = Some(area);
    app.settle_preview(area);
    let rows = app.preview_rows(block, area.width as usize);
    let first = app.inspector_scroll;
    let window = &rows[first..rows.len().min(first + area.height as usize)];
    let line_of = |row: Option<&WrapRow>| row.map_or(1, |r| r.line);
    format!(
        "lines {}–{} of {}",
        line_of(window.first()),
        line_of(window.last()),
        line_of(rows.last())
    )
}

/// The visible part of a block's content. Call [`preview_position`] first.
pub fn draw_preview_text(f: &mut Frame, app: &App, area: Rect, block: usize) {
    let text = app.preview_text(block);
    let rows = app.preview_rows(block, area.width as usize);
    let hits = app.preview_hits(block);
    let first = app.inspector_scroll;
    let window = &rows[first..rows.len().min(first + area.height as usize)];
    let normal = Style::default().fg(TEXT_MAIN);
    let current = (!hits.is_empty()).then(|| app.preview_match.min(hits.len() - 1));
    let lines: Vec<Line> = window
        .iter()
        .map(|r| Line::from(highlight(&text, r.start..r.end, &hits, current, normal)))
        .collect();
    f.render_widget(Paragraph::new(lines), area);
    draw_scrollbar(f, area, first, area.height as usize, rows.len(), false);
}

/// Popup listing every filter with what it would show in this turn.
pub fn draw_filter_picker(f: &mut Frame, app: &mut App, area: Rect) {
    let Some(selected) = app.filter_picker else {
        return;
    };
    let stats = app.filter_stats();
    let anchor = app.hit_map.next.filter_anchor.unwrap_or(area);
    let count_all = InspectorFilter::ALL.len();
    let inner = option_popup(f, app, area, anchor, "filter blocks", count_all);
    app.hit_map.filter_list = Some(inner);

    let list = ListSpec {
        area: inner,
        len: InspectorFilter::ALL.len(),
        selected,
        focused: true,
        row_height: 1,
    };
    let current = app.inspector_filter;
    draw_list(f, &mut ListState::default(), list, |i| {
        let filter = InspectorFilter::ALL[i];
        let stat = stats.get(i).copied().unwrap_or_default();
        let (key, name, number) = if stat.blocks == 0 {
            (TEXT_MUTED, TEXT_MUTED, TEXT_MUTED)
        } else {
            (KEY, TEXT_MAIN, TEXT_DIM)
        };
        Line::from(vec![
            Span::styled(
                format!(" {} ", filter.key()),
                Style::default().fg(key).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                if filter == current { "> " } else { "  " },
                Style::default().fg(TEXT_TITLE),
            ),
            Span::styled(format!("{:<13}", filter.label()), Style::default().fg(name)),
            Span::styled(
                format!(
                    "{:>12} {:>8}",
                    count(stat.blocks as u64, "block"),
                    format_tokens(stat.tokens)
                ),
                Style::default().fg(number),
            ),
        ])
        .into()
    });
}
