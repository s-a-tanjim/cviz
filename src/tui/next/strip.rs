//! The session as a strip that stays on screen: how full the window was at every turn, what
//! filled it, and where something happened. The other charts share its [`Axis`].

use crate::analysis::TimelineRow;
use crate::history::{History, LossCause};
use crate::model::{BlockCategory, format_tokens};
use crate::tui::app::App;
use crate::tui::theme::{BG_SELECTED, ERROR, TEXT_DIM, TEXT_MUTED, TEXT_TITLE, cat_color};
use crate::tui::widgets::session::duration;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use std::ops::Range;

const EIGHTHS: [&str; 8] = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];

/// Turns laid out over columns: a few columns each if there are few, several per column if
/// there are many.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Axis {
    turns: usize,
    width: usize,
    /// Columns per turn, or 0 if turns share columns.
    cell: usize,
}

impl Axis {
    const WIDEST: usize = 6;

    pub fn new(turns: usize, width: usize) -> Self {
        let cell = (width / turns.max(1)).min(Self::WIDEST);
        Self { turns, width, cell }
    }

    /// Columns in use.
    pub fn len(self) -> usize {
        match self.cell {
            0 => self.width,
            cell => self.turns * cell,
        }
    }

    /// Turns shown in a column; never empty.
    pub fn turns_at(self, col: usize) -> Option<Range<usize>> {
        if col >= self.len() {
            return None;
        }
        Some(match self.cell {
            0 => col * self.turns / self.width..(col + 1) * self.turns / self.width,
            cell => col / cell..col / cell + 1,
        })
    }

    pub fn columns_of(self, turn: usize) -> Range<usize> {
        match self.cell {
            0 => {
                let col = ((turn + 1) * self.width).div_ceil(self.turns) - 1;
                col..col + 1
            }
            cell => turn * cell..(turn + 1) * cell,
        }
    }

    /// The last column of a turn's cell is left blank where that keeps neighbours apart.
    fn is_gap(self, col: usize) -> bool {
        self.cell >= 3 && col % self.cell == self.cell - 1
    }
}

/// Where the strip was drawn, for the mouse.
#[derive(Debug, Clone, Copy)]
pub struct StripHit {
    pub area: Rect,
    pub axis: Axis,
}

impl StripHit {
    pub fn turn_at(&self, col: u16) -> usize {
        let col = col.saturating_sub(self.area.x) as usize;
        let last = self.axis.len().saturating_sub(1);
        self.axis.turns_at(col.min(last)).map_or(0, |t| t.start)
    }
}

/// Lines the strip gets at a height, including the one with the marks.
pub fn strip_height(height: u16, turns: usize) -> u16 {
    match height {
        _ if turns < 2 => 0,
        0..18 => 0,
        18..26 => 3,
        26..38 => 5,
        _ => 7,
    }
}

pub fn draw_strip(f: &mut Frame, app: &mut App, area: Rect) {
    if area.height < 2 || area.width < 20 {
        return;
    }
    let rows = app.timeline();
    let axis = Axis::new(rows.len(), area.width as usize);
    let at = app.active_turn_idx;
    let limit = app.session.context_limit;
    let peak = rows
        .iter()
        .map(|r| r.total_tokens)
        .max()
        .unwrap_or(0)
        .max(1);
    // Against the limit if that leaves something to see.
    let scale = if peak * 2 > limit {
        limit.max(peak)
    } else {
        peak
    };
    let columns: Vec<Column> = (0..axis.len())
        .map(|col| {
            let turns = axis.turns_at(col).unwrap_or(0..1);
            let shown = if turns.contains(&at) {
                at
            } else {
                turns.max_by_key(|t| rows[*t].total_tokens).unwrap_or(0)
            };
            Column {
                row: &rows[shown],
                on: shown == at,
                gap: axis.is_gap(col),
            }
        })
        .collect();
    let height = area.height as usize - 1;
    let mut lines: Vec<Line> = (0..height)
        .map(|y| stacked_line(&columns, height - 1 - y, height, scale))
        .collect();
    lines.push(marks_line(&app.history(), &rows, axis, at));
    f.render_widget(Paragraph::new(lines), area);

    // What full height means, if the columns leave room for it.
    let label = if scale == peak {
        format!("{} at most", format_tokens(peak))
    } else {
        format!("top is the limit, {}", format_tokens(limit))
    };
    let room = (area.width as usize).saturating_sub(axis.len() + 2);
    if label.len() <= room {
        let line = Line::styled(label, Style::default().fg(TEXT_MUTED)).right_aligned();
        f.render_widget(line, Rect { height: 1, ..area });
    }
    app.hit_map.next.strip = Some(StripHit { area, axis });
}

struct Column<'a> {
    row: &'a TimelineRow,
    on: bool,
    gap: bool,
}

/// One line of the stacked columns, `level` lines above the bottom one.
fn stacked_line(columns: &[Column], level: usize, height: usize, scale: usize) -> Line<'static> {
    let steps = height * 8;
    let cell = |column: &Column| {
        let background = if column.on { BG_SELECTED } else { Color::Reset };
        let blank = Span::styled(" ", Style::default().bg(background));
        if column.gap {
            return Span::raw(" ");
        }
        let category_at = |eighth: usize| {
            let step = level * 8 + eighth;
            let tokens = ((step as f64 + 0.5) / steps as f64 * scale as f64) as usize;
            let mut top = 0;
            let found = column.row.category_tokens.iter().find(|(_, n)| {
                top += n;
                // The lowest eighth shows that there is anything at all.
                tokens < top || (step == 0 && top > 0)
            });
            found.map(|(category, _)| *category)
        };
        let Some(bottom) = category_at(0) else {
            return blank;
        };
        let same = (1..8)
            .take_while(|e| category_at(*e) == Some(bottom))
            .count();
        // A cell has room for two colours.
        let above = (same + 1 < 8).then(|| category_at(7)).flatten();
        let above = above.map_or(background, cat_color);
        let style = Style::default().fg(cat_color(bottom)).bg(above);
        Span::styled(EIGHTHS[same], style)
    };
    Line::from_iter(columns.iter().map(cell))
}

/// What happened when, under the columns.
fn marks_line(history: &History, rows: &[TimelineRow], axis: Axis, at: usize) -> Line<'static> {
    let mut cells = vec![Span::raw(" "); axis.len()];
    for (col, cell) in cells.iter_mut().enumerate() {
        let turns = axis.turns_at(col).unwrap_or(0..0);
        // In the middle of wide cells.
        if axis.cell > 1 && axis.columns_of(turns.start).start + (axis.cell - 1) / 2 != col {
            continue;
        }
        let any = |test: &dyn Fn(usize) -> bool| turns.clone().any(test);
        let bold = Style::default().add_modifier(Modifier::BOLD);
        *cell = if turns.contains(&at) {
            Span::styled("▲", bold.fg(TEXT_TITLE))
        } else if any(&|t| rows[t].compaction.is_some()) {
            Span::styled("↓", bold.fg(TEXT_TITLE))
        } else if any(&|t| history.turns[t].loss.is_some()) {
            Span::styled("!", bold.fg(ERROR))
        } else if any(&|t| history.turns[t].prompt.is_some()) {
            Span::styled("·", Style::default().fg(TEXT_DIM))
        } else {
            continue;
        };
    }
    Line::from(cells)
}

/// What the marks under the strip mean.
pub fn marks_legend() -> Vec<Span<'static>> {
    let dim = Style::default().fg(TEXT_DIM);
    vec![
        Span::styled("·", dim),
        Span::styled(" your message  ", Style::default().fg(TEXT_MUTED)),
        Span::styled("!", Style::default().fg(ERROR)),
        Span::styled(" cache lost  ", Style::default().fg(TEXT_MUTED)),
        Span::styled("↓", Style::default().fg(TEXT_TITLE)),
        Span::styled(" compacted ", Style::default().fg(TEXT_MUTED)),
    ]
}

/// The cause of a lost cache in a few words.
pub fn short_cause(cause: &LossCause) -> String {
    match cause {
        LossCause::Changed(_) => "a block changed".to_string(),
        LossCause::ModelSwitch => "model switched".to_string(),
        LossCause::Idle(time) => format!("idle for {}", duration(*time)),
        LossCause::Unknown => "cause unknown".to_string(),
    }
}

/// Size over all turns in one colour, `height` lines.
pub fn draw_series(
    f: &mut Frame,
    area: Rect,
    values: &[usize],
    category: BlockCategory,
    at: usize,
) {
    let axis = Axis::new(values.len(), area.width as usize);
    let max = values.iter().copied().max().unwrap_or(0).max(1);
    let steps = area.height as usize * 8;
    let lines: Vec<Line> = (0..area.height as usize)
        .rev()
        .map(|level| {
            Line::from_iter((0..axis.len()).map(|col| {
                let turns = axis.turns_at(col).unwrap_or(0..1);
                let on = turns.contains(&at);
                let value = turns.map(|t| values[t]).max().unwrap_or(0);
                let filled = (value * steps).div_ceil(max);
                let color = if on { TEXT_TITLE } else { cat_color(category) };
                let glyph = match filled.saturating_sub(level * 8) {
                    _ if axis.is_gap(col) => " ",
                    0 => " ",
                    n => EIGHTHS[n.min(8) - 1],
                };
                Span::styled(glyph, Style::default().fg(color))
            }))
        })
        .collect();
    f.render_widget(Paragraph::new(lines), area);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_turn_has_its_columns() {
        for turns in 1..200 {
            for width in 1..90 {
                let axis = Axis::new(turns, width);
                assert!(axis.len() <= width);
                for turn in 0..turns {
                    for col in axis.columns_of(turn) {
                        let shown = axis.turns_at(col);
                        assert!(
                            shown.clone().is_some_and(|t| t.contains(&turn)),
                            "{turn} of {turns} on {width}: {col} has {shown:?}"
                        );
                    }
                }
                let covered: usize = (0..axis.len())
                    .filter_map(|c| axis.turns_at(c))
                    .map(|t| t.len())
                    .sum();
                assert!(covered >= turns);
                assert!((0..axis.len()).all(|c| !axis.turns_at(c).unwrap().is_empty()));
            }
        }
    }
}
