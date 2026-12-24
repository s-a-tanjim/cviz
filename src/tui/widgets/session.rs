//! Pieces of a session's summary.

use super::highlighted;
use crate::tui::text::{Query, clip, sanitize, wrap};
use crate::tui::theme::{TEXT_DIM, TEXT_MAIN};
use chrono::{DateTime, Local, TimeDelta, Utc};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

pub const FIELD: usize = 13;

pub fn field(name: &str, value: Vec<Span<'static>>) -> Line<'static> {
    let name = Span::styled(format!("{name:<FIELD$}"), Style::default().fg(TEXT_DIM));
    let spans = std::iter::once(name).chain(value);
    Line::from_iter(spans).style(Style::default().fg(TEXT_MAIN))
}

pub fn push_wrapped(
    lines: &mut Vec<Line<'static>>,
    text: &str,
    width: usize,
    max_rows: usize,
    query: &Query,
    style: Style,
) {
    let text = sanitize(text);
    let rows = wrap(&text, width);
    for (i, row) in rows.iter().take(max_rows).enumerate() {
        let cut_here = i + 1 == max_rows && rows.len() > max_rows;
        let part = if cut_here {
            // Overlong on purpose: clipping adds the ellipsis.
            clip(&text[row.start..], width)
        } else {
            text[row.start..row.end].trim_end().to_string()
        };
        lines.push(Line::from(highlighted(&part, width, query, style)));
    }
}

pub fn local_time(at: DateTime<Utc>) -> String {
    at.with_timezone(&Local).format("%-d %b %H:%M").to_string()
}

pub fn duration(d: TimeDelta) -> String {
    match d.num_minutes().max(0) {
        m if m >= 48 * 60 => format!("{}d", m / (24 * 60)),
        m if m >= 60 => format!("{}h {:02}m", m / 60, m % 60),
        0 => format!("{}s", d.num_seconds().max(0)),
        m => format!("{m}m"),
    }
}
