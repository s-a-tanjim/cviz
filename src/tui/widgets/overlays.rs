//! Popups and full-panel messages that every screen can show.

use super::{close_button, draw_scrollbar, message, panel_with_controls, sized_rect};
use crate::tui::app::App;
use crate::tui::text::clip;
use crate::tui::theme::{BG_CANVAS, KEY, TEXT_DIM, TEXT_MAIN, TEXT_TITLE, panel};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};

/// Below this no layout is worth looking at.
pub const MIN_SIZE: (u16, u16) = (60, 16);

/// Paint the canvas. Returns whether there is room for a layout, having said so if not.
pub fn begin_frame(f: &mut Frame, app: &mut App) -> bool {
    app.hit_map.clear();
    let area = f.area();
    f.render_widget(Block::default().style(Style::default().bg(BG_CANVAS)), area);
    if area.width >= MIN_SIZE.0 && area.height >= MIN_SIZE.1 {
        return true;
    }
    let (width, height) = MIN_SIZE;
    let size = format!("needs {width}x{height}");
    let text = [
        format!("terminal too small: {size}"),
        format!("too small: {size}"),
        size,
    ]
    .into_iter()
    .find(|t| t.len() <= area.width as usize)
    .unwrap_or_else(|| format!("{width}x{height}"));
    f.render_widget(Line::styled(text, Style::default().fg(TEXT_MAIN)), area);
    false
}

/// Sections of a help popup: a heading, then keys and what they do.
pub type Help = [(&'static str, &'static [(&'static str, &'static str)])];

/// Progress overlay for a session loading in the background.
pub fn draw_loading(f: &mut Frame, app: &mut App, area: Rect) {
    let Some(job) = &app.loading else {
        return;
    };
    let popup = sized_rect(60, 4, area);
    let inner_w = popup.width.saturating_sub(4) as usize;
    let lines = vec![
        Line::from(vec![
            Span::styled(
                format!(" {} ", job.spinner()),
                Style::default().fg(TEXT_DIM),
            ),
            Span::styled(
                clip(&job.label, inner_w.saturating_sub(2)),
                Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::styled(
            format!("   {:.1}s", job.elapsed().as_secs_f64()),
            Style::default().fg(TEXT_DIM),
        ),
    ];
    let block = panel_with_controls(
        app,
        popup,
        "opening session",
        true,
        vec![close_button("cancel")],
    );
    f.render_widget(Clear, popup);
    f.render_widget(Paragraph::new(lines).block(block), popup);
    app.hit_map.modal_bounds = Some(popup);
}

pub fn draw_help(f: &mut Frame, app: &mut App, area: Rect, help: &Help) {
    const KEY_W: usize = 26;
    let mut lines: Vec<Line> = Vec::new();
    for (section, bindings) in help {
        if !lines.is_empty() {
            lines.push(Line::default());
        }
        lines.push(Line::styled(
            format!(" {section}"),
            Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
        ));
        lines.extend(bindings.iter().map(|(keys, what)| {
            Line::from(vec![
                Span::styled(format!("  {keys:<KEY_W$}"), Style::default().fg(KEY)),
                Span::styled(*what, Style::default().fg(TEXT_MAIN)),
            ])
        }));
    }

    let popup = sized_rect(84, lines.len() as u16 + 2, area);
    f.render_widget(Clear, popup);
    app.hit_map.modal_bounds = Some(popup);
    let block = panel_with_controls(
        app,
        popup,
        "keys and mouse",
        true,
        vec![close_button("close")],
    );
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    let (total, visible) = (lines.len(), inner.height as usize);
    app.help_scroll = app.help_scroll.min(total.saturating_sub(visible));
    f.render_widget(
        Paragraph::new(lines).scroll((app.help_scroll as u16, 0)),
        inner,
    );
    draw_scrollbar(f, inner, app.help_scroll, visible, total, true);
}

/// A proxy that has not seen a request yet.
pub fn draw_waiting(f: &mut Frame, app: &App, area: Rect, meanwhile: &str) {
    let mut lines = message(
        "Waiting for the first request.",
        &[
            "",
            "Point your agent at the proxy to see every context window it sends:",
            "",
        ],
    );
    let address = app.live_label.as_deref().unwrap_or("127.0.0.1:8787");
    for (variable, path, who) in [
        ("ANTHROPIC_BASE_URL", "", "Claude Code"),
        ("OPENAI_BASE_URL", "/v1", "Codex"),
        ("GEMINI_API_BASE_URL", "", "Gemini CLI"),
    ] {
        lines.push(Line::from(vec![
            Span::styled(
                format!("   {:<48}", format!("{variable}=http://{address}{path}")),
                Style::default().fg(TEXT_TITLE),
            ),
            Span::styled(who, Style::default().fg(TEXT_DIM)),
        ]));
    }
    lines.extend(message("", &[meanwhile]));
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(panel("live capture", false)),
        area,
    );
}
