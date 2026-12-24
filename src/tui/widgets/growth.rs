//! How the context grew over the session, as a graph.

use crate::tui::app::App;
use crate::tui::theme::{
    BORDER_DIM, BrailleDirection, CACHED, TEXT_DIM, TEXT_TITLE, render_braille_graph, thermal,
    turn_idx_to_graph_col,
};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

/// Context size above the line, cache share below it, one column per turn. Shared with the
/// Timeline. Registers `app.hit_map.graph_area` so clicking anywhere goes to that turn.
pub fn draw_dual_braille_panel(f: &mut Frame, app: &mut App, area: Rect) {
    if area.width < 8 || area.height < 3 {
        return;
    }
    app.hit_map.graph_area = Some(area);

    let w = area.width as usize;
    let total_h = area.height as usize;
    let upper_h = ((total_h - 1) * 6).div_ceil(10);
    let lower_h = total_h.saturating_sub(upper_h + 1);

    let series = app.trajectory();
    let turns = app.session.turns.len();
    let current = app.active_turn_idx;
    let cursor = turn_idx_to_graph_col(current, turns, w).filter(|_| turns > 1);
    let axis = match (turns > 1, w >= 56) {
        (true, true) => "above: window used · below: share cached",
        (true, false) => "above: used · below: cached",
        (false, _) => "above: size of each block · below: cached or not",
    };
    let level_color = |level| {
        if turns > 1 { thermal(level) } else { TEXT_DIM }
    };
    let mut lines = render_braille_graph(
        &series.upper,
        w,
        upper_h,
        BrailleDirection::Up,
        level_color,
        cursor,
    );
    lines.push(axis_line(axis, w, cursor.map(|at| (at, current + 1))));
    if lower_h > 0 {
        lines.extend(render_braille_graph(
            &series.lower,
            w,
            lower_h,
            BrailleDirection::Down,
            |_| CACHED,
            cursor,
        ));
    }
    f.render_widget(Paragraph::new(lines), area);
}

/// `── above: … ─── turn 12 ───` with the turn's name under its column where possible.
pub fn axis_line(text: &str, width: usize, turn: Option<(usize, usize)>) -> Line<'static> {
    let rule = Style::default().fg(BORDER_DIM);
    let marker = turn.map_or_else(String::new, |(_, n)| format!(" turn {n} "));
    let marker_at = turn.map_or(width, |(at, _)| {
        at.saturating_sub(marker.width() / 2)
            .min(width.saturating_sub(marker.width()))
    });
    let mut cells = Vec::new();
    let named = format!(" {text} ");
    // The label sits on whichever side of the marker has room for it.
    let after = marker_at + marker.width();
    let label_at = if named.width() + 2 <= marker_at {
        Some(1)
    } else if after + named.width() + 2 <= width {
        Some(width - named.width() - 1)
    } else {
        None
    };
    let mut at = 0;
    let mut put = |start: usize, text: String, style: Style| {
        cells.push(Span::styled("─".repeat(start.saturating_sub(at)), rule));
        at = start + text.width();
        cells.push(Span::styled(text, style));
    };
    let mut parts = vec![(
        marker_at,
        marker,
        Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
    )];
    if let Some(start) = label_at {
        parts.push((start, named, Style::default().fg(TEXT_DIM)));
    }
    parts.sort_by_key(|p| p.0);
    for (start, text, style) in parts {
        put(start, text, style);
    }
    cells.push(Span::styled("─".repeat(width.saturating_sub(at)), rule));
    Line::from(cells)
}
