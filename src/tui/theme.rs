use crate::model::BlockCategory;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders};

// ── btop-inspired dark obsidian palette & surface hierarchy ──────────────────
pub const BG_CANVAS: Color = Color::Rgb(10, 12, 17);
pub const BG_BAR: Color = Color::Rgb(16, 20, 29);
pub const BG_PANEL: Color = Color::Rgb(14, 17, 24);
pub const BG_SELECTED: Color = Color::Rgb(40, 52, 78);
pub const BG_HOVER: Color = Color::Rgb(34, 46, 68);
pub const BG_ACTIVE_PILL: Color = Color::Rgb(44, 78, 122);
const BG_GRAPH_CURSOR: Color = Color::Rgb(30, 38, 56);

// Signature btop domain-tinted rounded borders
pub const BOX_BUDGET: Color = Color::Rgb(168, 94, 106);     // btop CPU rose/terracotta
pub const BOX_CATEGORIES: Color = Color::Rgb(84, 148, 108); // btop MEM sage emerald
pub const BOX_HEALTH: Color = Color::Rgb(178, 126, 76);     // btop warm ochre/amber
pub const BOX_BLOCKS: Color = Color::Rgb(80, 150, 170);     // btop PROC cyan/teal
pub const BORDER_DIM: Color = Color::Rgb(62, 70, 88);
pub const BORDER_FOCUS: Color = Color::Rgb(112, 204, 255);

// Typography & semantic accents
pub const TEXT_TITLE: Color = Color::Rgb(240, 244, 252);
pub const TEXT_MAIN: Color = Color::Rgb(212, 220, 234);
pub const TEXT_DIM: Color = Color::Rgb(126, 136, 156);
pub const TEXT_MUTED: Color = Color::Rgb(76, 84, 102);

pub const ACCENT_KEY: Color = Color::Rgb(248, 198, 82);
pub const ACCENT_CYAN: Color = Color::Rgb(86, 220, 226);
pub const ACCENT_GREEN: Color = Color::Rgb(84, 214, 134);
pub const ACCENT_AMBER: Color = Color::Rgb(248, 198, 82);
pub const ACCENT_RED: Color = Color::Rgb(242, 92, 102);
pub const ACCENT_PURPLE: Color = Color::Rgb(180, 142, 254);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GradientKind {
    Thermal,
    Cache,
    Warning,
}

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

/// Sample a smooth btop-style RGB gradient for `ratio` in `0.0..=1.0`.
pub fn sample_gradient(kind: GradientKind, ratio: f64) -> Color {
    let t = ratio.clamp(0.0, 1.0);
    match kind {
        GradientKind::Thermal => {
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
        GradientKind::Cache => {
            let coral = (236, 98, 104);
            let amber = (246, 190, 78);
            let cyan = (76, 224, 224);
            if t < 0.45 {
                lerp_rgb(coral, amber, t / 0.45)
            } else {
                lerp_rgb(amber, cyan, (t - 0.45) / 0.55)
            }
        }
        GradientKind::Warning => {
            let gold = (242, 210, 92);
            let orange = (244, 136, 58);
            let red = (240, 82, 94);
            if t < 0.55 {
                lerp_rgb(gold, orange, t / 0.55)
            } else {
                lerp_rgb(orange, red, (t - 0.55) / 0.45)
            }
        }
    }
}

/// btop-style rounded panel block with superscript/keycap embedded title.
pub fn btop_block<'a>(
    key: Option<&'a str>,
    title: &'a str,
    border_col: Color,
    focused: bool,
) -> Block<'a> {
    let eff_border = if focused { BORDER_FOCUS } else { border_col };
    let mut title_spans = vec![Span::styled("─", Style::default().fg(eff_border))];
    if let Some(k) = key {
        title_spans.push(Span::styled(
            k,
            Style::default()
                .fg(ACCENT_KEY)
                .add_modifier(Modifier::BOLD),
        ));
    }
    title_spans.push(Span::styled(
        title,
        Style::default()
            .fg(if focused { TEXT_TITLE } else { TEXT_MAIN })
            .add_modifier(Modifier::BOLD),
    ));
    title_spans.push(Span::styled("─", Style::default().fg(eff_border)));

    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(eff_border))
        .style(Style::default().bg(BG_PANEL))
        .title_top(Line::from(title_spans))
}

/// Clickable top-bar pill spans with optional shortcut key highlight & hover state.
pub fn pill_spans(
    key: Option<&str>,
    label: &str,
    active: bool,
    hovered: bool,
) -> Vec<Span<'static>> {
    let bg = if active {
        BG_ACTIVE_PILL
    } else if hovered {
        BG_HOVER
    } else {
        BG_BAR
    };
    let fg = if active || hovered {
        TEXT_TITLE
    } else {
        TEXT_DIM
    };

    let mut spans = vec![Span::styled(" ", Style::default().bg(bg))];
    if let Some(k) = key {
        spans.push(Span::styled(
            k.to_string(),
            Style::default()
                .fg(if active { ACCENT_KEY } else { ACCENT_CYAN })
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ));
    }
    let mut lbl_style = Style::default().fg(fg).bg(bg);
    if active {
        lbl_style = lbl_style.add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
    } else if hovered {
        lbl_style = lbl_style.add_modifier(Modifier::BOLD);
    }
    spans.push(Span::styled(label.to_string(), lbl_style));
    spans.push(Span::styled(" ", Style::default().bg(bg)));
    spans
}

/// Compact inline button embedded directly inside a rounded panel's top border.
pub fn border_btn_spans(
    key: Option<&str>,
    label: &str,
    active: bool,
    hovered: bool,
) -> Vec<Span<'static>> {
    let bg = if hovered {
        BG_HOVER
    } else if active {
        BG_ACTIVE_PILL
    } else {
        BG_PANEL
    };
    let bracket_fg = if hovered || active {
        BORDER_FOCUS
    } else {
        BORDER_DIM
    };

    let mut spans = vec![Span::styled("[", Style::default().fg(bracket_fg).bg(bg))];
    if let Some(k) = key {
        spans.push(Span::styled(
            k.to_string(),
            Style::default()
                .fg(ACCENT_KEY)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ));
    }
    let fg = if active || hovered {
        TEXT_TITLE
    } else {
        TEXT_MAIN
    };
    let mut style = Style::default().fg(fg).bg(bg);
    if active || hovered {
        style = style.add_modifier(Modifier::BOLD);
    }
    spans.push(Span::styled(label.to_string(), style));
    spans.push(Span::styled("]", Style::default().fg(bracket_fg).bg(bg)));
    spans
}

/// btop-style horizontal smooth-gradient meter (`■■■■■■■···`) for `ratio` in `0.0..=1.0`.
pub fn gradient_meter_spans(
    ratio: f64,
    width: usize,
    kind: GradientKind,
) -> Vec<Span<'static>> {
    if width == 0 {
        return Vec::new();
    }
    let r = ratio.clamp(0.0, 1.0);
    let filled = (r * width as f64).round() as usize;
    let filled = if r > 0.001 { filled.clamp(1, width) } else { 0 };
    let mut spans = Vec::with_capacity(width);
    for i in 0..width {
        if i < filled {
            let t = if width > 1 {
                i as f64 / (width - 1) as f64
            } else {
                r
            };
            spans.push(Span::styled("■", Style::default().fg(sample_gradient(kind, t))));
        } else {
            spans.push(Span::styled("·", Style::default().fg(TEXT_MUTED)));
        }
    }
    spans
}

/// Single-color horizontal meter (`■■■■···`) for `ratio` in `0.0..=1.0`.
pub fn solid_meter_spans(ratio: f64, width: usize, color: Color) -> Vec<Span<'static>> {
    if width == 0 {
        return Vec::new();
    }
    let r = ratio.clamp(0.0, 1.0);
    let filled = (r * width as f64).round() as usize;
    let filled = if r > 0.001 { filled.clamp(1, width) } else { 0 };
    let mut spans = Vec::with_capacity(width);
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

/// Render a high-resolution 2×4 Unicode Braille area graph modeled after btop.
pub fn render_braille_graph(
    values: &[f64],
    width: usize,
    height: usize,
    direction: BrailleDirection,
    kind: GradientKind,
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
        let level = if !inverted {
            if height > 1 {
                1.0 - (row as f64 / (height - 1) as f64)
            } else {
                0.55
            }
        } else if height > 1 {
            0.30 + 0.70 * (row as f64 / (height - 1) as f64)
        } else {
            0.85
        };
        let row_color = sample_gradient(kind, level);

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
