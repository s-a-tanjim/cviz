use crate::model::BlockCategory;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders};

// Surfaces
pub const BG_CANVAS: Color = Color::Rgb(10, 12, 17);
pub const BG_BAR: Color = Color::Rgb(16, 20, 29);
pub const BG_PANEL: Color = Color::Rgb(14, 17, 24);
pub const BG_SELECTED: Color = Color::Rgb(40, 52, 78);
pub const BG_HOVER: Color = Color::Rgb(34, 46, 68);
pub const BG_ACTIVE_PILL: Color = Color::Rgb(44, 62, 92);
pub const BG_SELECTED_DIM: Color = Color::Rgb(24, 30, 43); // selection in an unfocused panel
const BG_GRAPH_CURSOR: Color = Color::Rgb(38, 48, 70);

// Every panel has the dim border; the focused one is the exception.
pub const BORDER_DIM: Color = Color::Rgb(52, 60, 78);
pub const BORDER_FOCUS: Color = Color::Rgb(112, 170, 220);

// Text, from most to least important
pub const TEXT_TITLE: Color = Color::Rgb(240, 244, 252);
pub const TEXT_MAIN: Color = Color::Rgb(206, 214, 228);
pub const TEXT_DIM: Color = Color::Rgb(134, 144, 164);
pub const TEXT_MUTED: Color = Color::Rgb(82, 91, 110);

// Colour is reserved for data. Besides the block categories and the thermal ramp:
/// Served from the prompt cache.
pub const CACHED: Color = Color::Rgb(86, 220, 226);
/// Errors and what causes them.
pub const ERROR: Color = Color::Rgb(242, 92, 102);
/// Bars whose length says it all.
pub const BAR: Color = Color::Rgb(118, 134, 164);
/// Shortcut keys, the only coloured thing that is not data.
pub const KEY: Color = Color::Rgb(248, 198, 82);

// Search matches: quiet tint everywhere, solid amber for the one `n`/`N` is on
pub const BG_MATCH: Color = Color::Rgb(74, 60, 22);
pub const MATCH_FG: Color = Color::Rgb(255, 226, 150);
pub const MATCH_CURRENT: Color = KEY;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrailleDirection {
    Up,
    Down,
}

pub fn cat_color(cat: BlockCategory) -> Color {
    let (r, g, b) = cat.rgb();
    Color::Rgb(r, g, b)
}

fn lerp_u8(a: u8, b: u8, t: f64) -> u8 {
    let t = t.clamp(0.0, 1.0);
    (a as f64 + (b as f64 - a as f64) * t)
        .round()
        .clamp(0.0, 255.0) as u8
}

fn lerp_rgb(a: (u8, u8, u8), b: (u8, u8, u8), t: f64) -> Color {
    Color::Rgb(
        lerp_u8(a.0, b.0, t),
        lerp_u8(a.1, b.1, t),
        lerp_u8(a.2, b.2, t),
    )
}

/// Colour for how full something is, `ratio` in `0.0..=1.0`: calm until half, red at the end.
pub fn thermal(ratio: f64) -> Color {
    let t = ratio.clamp(0.0, 1.0);
    let emerald = (72, 212, 128);
    let yellow = (246, 206, 74);
    let orange = (244, 128, 56);
    let crimson = (238, 72, 86);
    if t < 0.50 {
        lerp_rgb(emerald, yellow, t / 0.50)
    } else if t < 0.80 {
        lerp_rgb(yellow, orange, (t - 0.50) / 0.30)
    } else {
        lerp_rgb(orange, crimson, (t - 0.80) / 0.20)
    }
}

/// The one panel style: rounded dim border, plain title, brighter when focused.
pub fn panel(title: &str, focused: bool) -> Block<'static> {
    let (border, text) = if focused {
        (BORDER_FOCUS, TEXT_TITLE)
    } else {
        (BORDER_DIM, TEXT_DIM)
    };
    let mut style = Style::default().fg(text);
    if focused {
        style = style.add_modifier(Modifier::BOLD);
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border))
        .style(Style::default().bg(BG_PANEL));
    if title.is_empty() {
        return block;
    }
    block.title_top(Line::styled(format!(" {title} "), style))
}

/// A clickable `key label` control for bars and borders.
pub fn button_spans(
    key: Option<&str>,
    label: &str,
    active: bool,
    hovered: bool,
    resting_bg: Color,
) -> Vec<Span<'static>> {
    let bg = if active {
        BG_ACTIVE_PILL
    } else if hovered {
        BG_HOVER
    } else {
        resting_bg
    };
    let base = Style::default().bg(bg);
    let mut spans = vec![Span::styled(" ", base)];
    if let Some(key) = key {
        spans.push(Span::styled(
            key.to_string(),
            base.fg(KEY).add_modifier(Modifier::BOLD),
        ));
        if !label.is_empty() {
            spans.push(Span::styled(" ", base));
        }
    }
    let style = if active || hovered {
        base.fg(TEXT_TITLE)
    } else {
        base.fg(TEXT_DIM)
    };
    spans.push(Span::styled(label.to_string(), style));
    spans.push(Span::styled(" ", base));
    spans
}

/// Single-color horizontal meter (`■■■■···`) for `ratio` in `0.0..=1.0`.
pub fn meter_spans(ratio: f64, width: usize, color: Color) -> Vec<Span<'static>> {
    if width == 0 {
        return Vec::new();
    }
    let r = ratio.clamp(0.0, 1.0);
    let filled = (r * width as f64).round() as usize;
    let filled = if r > 0.001 { filled.clamp(1, width) } else { 0 };
    let mut spans = Vec::with_capacity(2);
    if filled > 0 {
        spans.push(Span::styled("■".repeat(filled), Style::default().fg(color)));
    }
    if filled < width {
        spans.push(Span::styled(
            "·".repeat(width - filled),
            Style::default().fg(TEXT_MUTED),
        ));
    }
    spans
}

/// Map a character column offset inside a Braille graph to the corresponding turn index.
pub fn graph_col_to_turn_idx(rel_col: u16, width: u16, turn_count: usize) -> usize {
    if turn_count <= 1 || width <= 1 {
        return 0;
    }
    let ratio = (rel_col as f64 / (width - 1) as f64).clamp(0.0, 1.0);
    (ratio * (turn_count - 1) as f64).round() as usize
}

/// Map a turn index to its character column inside a Braille graph.
pub fn turn_idx_to_graph_col(turn_idx: usize, turn_count: usize, width: usize) -> Option<usize> {
    if turn_count == 0 || width == 0 {
        return None;
    }
    if turn_count == 1 || width == 1 {
        return Some(width.saturating_sub(1));
    }
    let ratio = (turn_idx as f64 / (turn_count - 1) as f64).clamp(0.0, 1.0);
    Some((ratio * (width - 1) as f64).round() as usize)
}

fn sample_series(values: &[f64], px: usize, px_w: usize) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    if values.len() == 1 || px_w <= 1 {
        return values[0].clamp(0.0, 1.0);
    }
    let pos = (px as f64 / (px_w - 1) as f64) * (values.len() - 1) as f64;
    let lo = (pos.floor() as usize).min(values.len() - 1);
    let hi = (lo + 1).min(values.len() - 1);
    let frac = pos - lo as f64;
    (values[lo] * (1.0 - frac) + values[hi] * frac).clamp(0.0, 1.0)
}

/// Render a high-resolution 2×4 Unicode Braille area graph. `color` gets the level a row stands
/// for, `0.0..=1.0`.
pub fn render_braille_graph(
    values: &[f64],
    width: usize,
    height: usize,
    direction: BrailleDirection,
    color: impl Fn(f64) -> Color,
    active_col: Option<usize>,
) -> Vec<Line<'static>> {
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let px_w = width * 2;
    let px_h = height * 4;

    // Standard Unicode Braille bit layout: [dx][dy] where dx in 0..2, dy in 0..4 (top to bottom)
    const DOTS: [[u8; 4]; 2] = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]];

    let heights: Vec<usize> = (0..px_w)
        .map(|px| {
            let v = sample_series(values, px, px_w);
            let h = (v * px_h as f64).round() as usize;
            if v > 0.005 { h.clamp(1, px_h) } else { 0 }
        })
        .collect();

    let inverted = direction == BrailleDirection::Down;
    let mut lines = Vec::with_capacity(height);
    for row in 0..height {
        let distance = (row as f64 + 0.5) / height as f64;
        let row_color = color(if inverted { distance } else { 1.0 - distance });

        let mut spans = Vec::with_capacity(width);
        for col in 0..width {
            let mut mask = 0u8;
            for dx in 0..2 {
                let fill = heights[col * 2 + dx];
                for (dy, &dot_bit) in DOTS[dx].iter().enumerate() {
                    let py = row * 4 + dy;
                    let on = if !inverted {
                        (px_h - 1 - py) < fill
                    } else {
                        py < fill
                    };
                    if on {
                        mask |= dot_bit;
                    }
                }
            }
            let ch = char::from_u32(0x2800 + mask as u32).unwrap_or(' ');
            let is_active = active_col == Some(col);
            let mut style = if mask == 0 {
                Style::default().fg(TEXT_MUTED)
            } else {
                Style::default().fg(row_color)
            };
            if is_active {
                style = style.bg(BG_GRAPH_CURSOR);
                if mask != 0 {
                    style = style.add_modifier(Modifier::BOLD);
                }
            }
            spans.push(Span::styled(ch.to_string(), style));
        }
        lines.push(Line::from(spans));
    }
    lines
}
