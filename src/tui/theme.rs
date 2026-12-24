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
