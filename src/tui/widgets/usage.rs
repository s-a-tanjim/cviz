//! Figures and charts of token usage.

use super::{count, money, short_tokens, split_line};
use crate::tui::app::{App, ChartHit};
use crate::tui::home::{ChartBucket, Metric, chart_buckets};
use crate::tui::text::clip;
use crate::tui::theme::{BAR, TEXT_DIM, TEXT_MAIN, TEXT_MUTED, TEXT_TITLE, meter_spans};
use crate::usage::stats::{Totals, UsageStats};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

pub fn figure(value: String, unit: &str) -> [Span<'static>; 2] {
    [
        Span::styled(
            value,
            Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!(" {unit}   "), Style::default().fg(TEXT_DIM)),
    ]
}

pub fn totals_line(stats: &UsageStats) -> Line<'static> {
    let t = &stats.totals;
    let plural = |n: u64, one: &'static str, many: &'static str| if n == 1 { one } else { many };
    Line::from_iter(
        [
            figure(short_tokens(t.tokens.total()), "tokens"),
            figure(money(t.cost_usd), "est."),
            figure(
                short_tokens(t.api_calls),
                plural(t.api_calls, "request", "requests"),
            ),
            figure(
                short_tokens(t.sessions),
                plural(t.sessions, "session", "sessions"),
            ),
            figure(format!("{:.0}%", t.cache_hit_pct), "cached"),
        ]
        .into_iter()
        .flatten(),
    )
}

/// Says what "tokens" counts, by naming its parts.
pub fn breakdown_line(stats: &UsageStats) -> Line<'static> {
    let t = &stats.totals.tokens;
    Line::styled(
        format!(
            "input {} · cache write {} · cache read {} · output {}",
            short_tokens(t.input),
            short_tokens(t.cache_write),
            short_tokens(t.cache_read),
            short_tokens(t.output)
        ),
        Style::default().fg(TEXT_DIM),
    )
}

pub fn draw_chart(f: &mut Frame, app: &mut App, caption: Rect, area: Rect, stats: &UsageStats) {
    const AXIS: u16 = 7;
    const EIGHTHS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
    let dim = Style::default().fg(TEXT_DIM);
    let room = area.width.saturating_sub(AXIS);
    let (buckets, size) = chart_buckets(&stats.daily, room as usize);
    if buckets.is_empty() || area.height < 2 {
        return;
    }
    let metric = app.home.metric;
    let value = |b: &ChartBucket| match metric {
        Metric::Tokens => b.tokens as f64,
        Metric::Cost => b.cost_usd,
    };
    let show = |v: f64| match metric {
        Metric::Tokens => short_tokens(v as u64),
        Metric::Cost => money(v),
    };
    let max = buckets.iter().map(value).fold(0.0, f64::max);
    let cursor = app
        .home
        .day_cursor
        .map(|back| buckets.len() - 1 - back.min(buckets.len() - 1));

    let unit = match size {
        1 => "day".to_string(),
        7 => "week".to_string(),
        n => format!("{} weeks", n / 7),
    };
    let what = match metric {
        Metric::Tokens => "tokens",
        Metric::Cost => "cost",
    };
    let detail = cursor.map_or_else(String::new, |i| {
        let b = &buckets[i];
        let when = if b.from == b.to {
            b.from.format("%a %-d %b").to_string()
        } else {
            format!("{} to {}", b.from.format("%-d %b"), b.to.format("%-d %b"))
        };
        format!(
            "{when} · {} tokens · {} · {}",
            short_tokens(b.tokens),
            money(b.cost_usd),
            count(b.api_calls, "request")
        )
    });
    f.render_widget(
        split_line(
            vec![Span::styled(format!("{what} per {unit}"), dim)],
            vec![Span::styled(detail, Style::default().fg(TEXT_TITLE))],
            caption.width,
        ),
        caption,
    );

    let column = (room / buckets.len() as u16).min(8);
    let bar = if column >= 2 { column - 1 } else { 1 };
    let plot = Rect {
        x: area.x + AXIS,
        width: column * buckets.len() as u16,
        height: area.height - 1,
        ..area
    };
    app.hit_map.usage_chart = Some(ChartHit {
        area: plot,
        column_width: column,
        columns: buckets.len(),
    });

    let label = |f: &mut Frame, text: String, y: u16| {
        let text = format!("{text:>w$} ", w = AXIS as usize - 1);
        let rect = Rect::new(area.x, y, AXIS, 1);
        f.render_widget(Line::styled(text, Style::default().fg(TEXT_MUTED)), rect);
    };
    label(f, show(max), plot.y);
    if plot.height > 1 {
        label(f, "0".to_string(), plot.bottom() - 1);
    }

    let levels = plot.height as usize * 8;
    let buffer = f.buffer_mut();
    for (i, b) in buckets.iter().enumerate() {
        let v = value(b);
        let filled = if v > 0.0 && max > 0.0 {
            ((v / max * levels as f64).round() as usize).clamp(1, levels)
        } else {
            0
        };
        let selected = cursor == Some(i);
        let color = if selected { TEXT_TITLE } else { BAR };
        let x = plot.x + i as u16 * column;
        for row in 0..plot.height {
            let below = (plot.height - 1 - row) as usize * 8;
            let mut symbol = EIGHTHS[filled.saturating_sub(below).min(8)];
            let mut style = Style::default().fg(color);
            if filled == 0 && row == plot.height - 1 {
                symbol = "·";
                style = style.fg(if selected { TEXT_TITLE } else { TEXT_MUTED });
            }
            for dx in 0..bar {
                buffer[(x + dx, plot.y + row)]
                    .set_symbol(symbol)
                    .set_style(style);
            }
        }
    }

    // As many dates as fit without touching, counted back from today.
    let mut free_until = plot.right().max(area.x + AXIS + 6).min(area.right());
    for (i, b) in buckets.iter().enumerate().rev() {
        let text = b.from.format("%-d %b").to_string();
        let width = text.width() as u16;
        let x = plot.x + i as u16 * column;
        // The latest one may start left of its column to stay inside the panel.
        let x = if i + 1 == buckets.len() {
            x.min(area.right().saturating_sub(width))
        } else {
            x
        };
        if x + width <= free_until || i + 1 == buckets.len() {
            let selected = cursor == Some(i);
            let color = if selected { TEXT_TITLE } else { TEXT_MUTED };
            let rect = Rect::new(x, area.bottom() - 1, width, 1);
            f.render_widget(Line::styled(text, Style::default().fg(color)), rect);
            free_until = x.saturating_sub(5);
        }
    }
}

pub fn usage_row(name: &str, totals: &Totals, cost: String, max: u64, width: u16) -> Line<'static> {
    let tokens = totals.tokens.total();
    let bar_w = if width >= 52 { 10 } else { 5 };
    let name_w = (width as usize).saturating_sub(bar_w + 17);
    let name = clip(name, name_w.saturating_sub(1));
    let pad = " ".repeat(name_w.saturating_sub(name.width()));
    let mut spans = vec![Span::styled(
        format!(" {name}{pad}"),
        Style::default().fg(TEXT_MAIN),
    )];
    spans.extend(meter_spans(tokens as f64 / max.max(1) as f64, bar_w, BAR));
    spans.push(Span::styled(
        format!("{:>7}", short_tokens(tokens)),
        Style::default().fg(TEXT_TITLE),
    ));
    spans.push(Span::styled(
        format!("{cost:>8} "),
        Style::default().fg(TEXT_DIM),
    ));
    Line::from(spans)
}
