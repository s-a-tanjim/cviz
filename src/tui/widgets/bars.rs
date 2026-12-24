//! What the top and bottom bars are made of.

use super::spans_width;
use crate::tui::Ui;
use crate::tui::app::{App, ClickAction, Place, StatusKind};
use crate::tui::next::clip_words;
use crate::tui::text::clip;
use crate::tui::theme::{
    BG_BAR, ERROR, KEY, TEXT_DIM, TEXT_MAIN, TEXT_MUTED, TEXT_TITLE, button_spans,
};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Block;
use unicode_width::UnicodeWidthStr;

/// Keys and what they do, most useful first.
pub type Hints = Vec<(&'static str, String)>;

/// Part of the top bar: plain text or a button.
pub struct Item {
    pub key: Option<&'static str>,
    pub label: String,
    pub active: bool,
    /// Drawn quieter, as it leads nowhere useful right now.
    pub dimmed: bool,
    pub action: Option<ClickAction>,
    /// Items with the lowest rank go first when there is no room; those with 0 stay.
    pub rank: u8,
    /// Without the blank after it, to stand closer to the next item.
    pub joined: bool,
}

impl Item {
    pub fn button(
        key: Option<&'static str>,
        label: impl Into<String>,
        action: ClickAction,
    ) -> Self {
        Self {
            key,
            label: label.into(),
            active: false,
            dimmed: false,
            action: Some(action),
            rank: 0,
            joined: false,
        }
    }

    pub fn text(label: impl Into<String>) -> Self {
        Self {
            key: None,
            label: label.into(),
            active: false,
            dimmed: false,
            action: None,
            rank: 0,
            joined: false,
        }
    }

    pub fn ranked(self, rank: u8) -> Self {
        Self { rank, ..self }
    }

    /// Keep only the key.
    pub fn shorten(&mut self) {
        if self.key.is_some() {
            self.label.clear();
        }
    }

    pub fn spans(&self, hovered: bool) -> Vec<Span<'static>> {
        if self.action.is_none() {
            return vec![Span::styled(
                self.label.clone(),
                Style::default().fg(TEXT_MAIN),
            )];
        }
        let mut spans = button_spans(self.key, &self.label, self.active, hovered, BG_BAR);
        if self.dimmed && !hovered && !self.active {
            for span in &mut spans {
                span.style = span.style.fg(TEXT_MUTED);
            }
        }
        if self.joined {
            spans.pop();
        }
        spans
    }
}

pub fn total_width(items: &[Item]) -> u16 {
    items.iter().map(|i| spans_width(&i.spans(false))).sum()
}

/// Draw `items` from `x` on and make the buttons among them clickable.
pub fn place_items(app: &mut App, items: &[Item], mut x: u16, area: Rect) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    for item in items {
        let width = spans_width(&item.spans(false));
        let rect = Rect::new(x, area.y, width, 1).intersection(area);
        if let Some(action) = item.action {
            app.hit_map.push_button(rect, action);
        }
        spans.extend(item.spans(item.action.is_some() && app.is_hovered(rect)));
        x += width;
    }
    spans
}

/// Keys of whatever is on top of the current screen and takes the keyboard.
pub fn overlay_hints(app: &App) -> Option<Hints> {
    // In the order in which they take the keys.
    let hints: &[(&'static str, &str)] = if let Some(editor) = &app.editor {
        editor.hints()
    } else if app.loading.is_some() {
        &[("Esc", "cancel"), ("q", "quit")]
    } else if app.show_help {
        &[("j/k", "scroll"), ("Esc", "close")]
    } else if app.filter_picker.is_some() || app.browser.agent_picker.is_some() {
        &[("j/k", "move"), ("Enter", "apply"), ("Esc", "close")]
    } else if app.search_input_active || app.browser.typing {
        &[
            ("↑↓", "select"),
            ("Enter", "keep"),
            ("Ctrl-u", "clear"),
            ("Esc", "leave field"),
        ]
    } else {
        return None;
    };
    Some(own(hints))
}

/// Footer hints with fixed wording.
pub fn own(hints: &[(&'static str, &str)]) -> Hints {
    hints.iter().map(|(k, w)| (*k, w.to_string())).collect()
}

/// Bottom row: what the keys do here on the left, what is going on on the right.
pub fn draw_footer(f: &mut Frame, app: &mut App, area: Rect, hints: Hints) {
    f.render_widget(Block::default().style(Style::default().bg(BG_BAR)), area);

    let ends_with_help = hints.last().is_some_and(|(key, _)| *key == "?");
    let mut hints: Vec<[Span; 2]> = hints
        .into_iter()
        .map(|(key, what)| {
            let key_style = Style::default().fg(KEY).add_modifier(Modifier::BOLD);
            [
                Span::styled(format!(" {key}"), key_style),
                Span::styled(format!(" {what} "), Style::default().fg(TEXT_DIM)),
            ]
        })
        .collect();
    let first = |n| hints.iter().take(n).map(|h| spans_width(h)).sum::<u16>();
    // Errors may take more, as the user has to read them.
    let failed = (app.status.as_ref()).is_some_and(|s| s.kind == StatusKind::Error);
    let status_w = if failed {
        area.width.saturating_sub(first(2) + 1)
    } else {
        let left = area.width.saturating_sub(first(3) + 1);
        left.min(area.width * 2 / 5)
    };
    let (right, action) = footer_status(app, status_w as usize);
    let right_w = spans_width(&right);
    let room = area.width.saturating_sub(right_w + 1);

    // Help tells the keys that have no room here, so it goes last.
    let help = hints.pop_if(|_| ends_with_help);
    let help_w = help.as_ref().map_or(0, |h| spans_width(h));
    let mut spans = Vec::new();
    let mut used = help_w;
    for hint in hints {
        used += spans_width(&hint);
        if used > room {
            break;
        }
        spans.extend(hint);
    }
    if help_w <= room {
        spans.extend(help.into_iter().flatten());
    }
    f.render_widget(Line::from(spans), area);

    let status = Rect {
        x: area.right() - right_w.min(area.width),
        width: right_w.min(area.width),
        ..area
    };
    f.render_widget(Line::from(right), status);
    if let Some(action) = action {
        app.hit_map.push_button(status, action);
    }
}

/// The most pressing thing to say in at most `room` cells, and what clicking it does.
pub fn footer_status(app: &App, room: usize) -> (Vec<Span<'static>>, Option<ClickAction>) {
    let dim = Style::default().fg(TEXT_DIM);
    let say = |text: &str, style| {
        let room = room.saturating_sub(2);
        let text = match app.ui {
            Ui::Next => clip_words(text, room),
            Ui::Classic => clip(text, room),
        };
        let text = format!(" {text} ");
        (vec![Span::styled(text, style)], None)
    };
    if let Some(status) = &app.status {
        return match status.kind {
            StatusKind::Info => say(&status.text, Style::default().fg(TEXT_TITLE)),
            StatusKind::Error => say(
                &format!("error: {}", status.text),
                Style::default().fg(ERROR).add_modifier(Modifier::BOLD),
            ),
        };
    }
    if app.place == Place::Session {
        if app.is_reloading() {
            return say("reloading…", dim);
        }
        if let Some(trouble) = app.file_trouble() {
            let full = format!("{trouble} · showing last loaded copy");
            let fits = full.width() + 2 <= room;
            let text = if fits { &full } else { trouble };
            return say(text, Style::default().fg(ERROR));
        }
        if app.has_unseen_changes() {
            // `next` keeps `r` for the time range.
            let key = if app.ui == Ui::Next { "R" } else { "r" };
            let spans = vec![
                Span::styled(" changed on disk ", dim),
                Span::styled(key, Style::default().fg(KEY).add_modifier(Modifier::BOLD)),
                Span::styled(" reload ", dim),
            ];
            return (spans, Some(ClickAction::Reload));
        }
        if app.edited_turns.contains(&app.active_turn_idx) {
            return say("edited in memory", dim);
        }
        return (Vec::new(), None);
    }
    match app.library.progress() {
        Some((done, total)) => say(&format!("indexing {done}/{total}"), dim),
        None => (Vec::new(), None),
    }
}
