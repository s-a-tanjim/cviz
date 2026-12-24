//! All drawing. [`draw`] is the entry point; each view lives in its own file.

mod home;
mod inspector;
mod lint_diff;
mod modals;
mod overview;
mod sessions;
mod timeline;
mod top_bar;
mod tree;

use crate::tui::app::{ActiveTab, App, Place};
use crate::tui::theme::{TEXT_DIM, panel};
use crate::tui::widgets::{self, overlays, preview};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::widgets::{Paragraph, Wrap};

pub fn draw(f: &mut Frame, app: &mut App) {
    if !overlays::begin_frame(f, app) {
        return;
    }
    let area = f.area();
    let [bar, content, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(area);

    match app.place {
        Place::Home => home::draw_home(f, app, content),
        Place::Sessions => sessions::draw_sessions(f, app, content),
        Place::Session if !app.has_session() => draw_no_session(f, app, content),
        Place::Session if app.session.turns.is_empty() => {
            let meanwhile = "[s] look at a recorded session meanwhile";
            overlays::draw_waiting(f, app, content, meanwhile);
        }
        Place::Session => match app.tab {
            ActiveTab::Overview => overview::draw_overview(f, app, content),
            ActiveTab::Tree => tree::draw_tree(f, app, content),
            ActiveTab::Timeline => timeline::draw_timeline(f, app, content),
            ActiveTab::Inspector => inspector::draw_inspector(f, app, content),
            ActiveTab::LintDiff => lint_diff::draw_lint_diff(f, app, content),
        },
    }
    top_bar::draw_top_bar(f, app, bar);
    top_bar::draw_footer(f, app, footer);

    if let Some(editor) = &app.editor {
        editor.draw(f, widgets::centered_rect(90, 85, area));
    } else if app.loading.is_some() {
        overlays::draw_loading(f, app, area);
    } else if app.show_help {
        modals::draw_help_modal(f, app, area);
    } else if app.filter_picker.is_some() {
        preview::draw_filter_picker(f, app, area);
    } else if app.browser.agent_picker.is_some() {
        sessions::draw_agent_picker(f, app, area);
    }
}

/// Views 1–5 without a session.
fn draw_no_session(f: &mut Frame, app: &App, area: Rect) {
    let headline = if app.awaits_session() {
        "Loading this directory's newest session. It shows up here in a moment."
    } else {
        "No session is open, so there is nothing to show in this view."
    };
    let lines = widgets::message(
        headline,
        &[
            "",
            "[0] home: sessions of this directory",
            "[s] sessions: every session on this machine",
            "[d] open the built-in demo session",
        ],
    );
    f.render_widget(
        Paragraph::new(lines)
            .style(Style::default().fg(TEXT_DIM))
            .wrap(Wrap { trim: false })
            .block(panel(app.tab.short_label(), false)),
        area,
    );
}
