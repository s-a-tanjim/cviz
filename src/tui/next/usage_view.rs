//! The usage page: figures per day, project and model.

use super::home_view::{fitting_totals, padded, usage_controls, usage_title};
use super::{clip_words, panel_with};
use crate::tui::app::{App, ClickAction, Motion};
use crate::tui::text::clip_path;
use crate::tui::widgets::usage::{breakdown_line, draw_chart, usage_row};
use crate::tui::widgets::{
    BorderControl, ListSpec, draw_list, message, model_money, model_name, money,
};
use crate::usage::project::display_path;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

pub fn draw_usage(f: &mut Frame, app: &mut App, area: Rect) {
    let side_by_side = area.width >= 76;
    let cramped = !side_by_side && area.height < 24;
    let lists = match () {
        // One list at a time; Tab switches.
        _ if cramped => area.height * 2 / 5,
        _ if side_by_side => area.height * 2 / 5,
        _ => area.height / 2,
    };
    let [chart, lists] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(lists)]).areas(area);
    draw_days(f, app, chart);
    if cramped {
        if app.next.on_models {
            draw_models(f, app, lists);
        } else {
            draw_projects(f, app, lists);
        }
        return;
    }
    let halves = [Constraint::Percentage(50), Constraint::Percentage(50)];
    let [projects, models] = if side_by_side {
        Layout::horizontal(halves).areas(lists)
    } else {
        Layout::vertical(halves).areas(lists)
    };
    draw_projects(f, app, projects);
    draw_models(f, app, models);
}

fn draw_days(f: &mut Frame, app: &mut App, area: Rect) {
    let mut controls = usage_controls(app);
    let action = ClickAction::UsageMetric;
    controls.push(BorderControl::btn("c", "tokens/cost", false, action));
    let title = usage_title(app);
    let block = panel_with(app, area, &title, false, controls);
    let inner = padded(block.inner(area));
    f.render_widget(block, area);

    let stats = app.usage_stats();
    if stats.totals.api_calls == 0 {
        let lines = if app.library.is_scanning() {
            message("Reading sessions. Figures fill in as they arrive.", &[])
        } else {
            message(
                "Nothing happened in this range.",
                &["[r] another range", "[a] this project or everything"],
            )
        };
        f.render_widget(Paragraph::new(lines), inner);
        return;
    }
    let gap = u16::from(inner.height >= 12);
    let [totals, breakdown, _, caption, chart] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(gap),
        Constraint::Length(1),
        Constraint::Min(2),
    ])
    .areas(inner);
    f.render_widget(fitting_totals(&stats, totals.width), totals);
    let mut parts = breakdown_line(&stats);
    if parts.width() > breakdown.width as usize {
        // The first part is usually the smallest.
        let text = parts.to_string();
        let short = text.split_once(" · ").map_or("", |(_, rest)| rest);
        let short = clip_words(short, breakdown.width as usize);
        parts = Line::styled(short, parts.style);
    }
    f.render_widget(parts, breakdown);
    draw_chart(f, app, caption, chart, &stats);
}

fn draw_projects(f: &mut Frame, app: &mut App, area: Rect) {
    let stats = app.project_stats();
    let focused = !app.next.on_models;
    let title = "projects · everything";
    let block = panel_with(app, area, title, focused, Vec::new());
    let inner = block.inner(area);
    f.render_widget(block, area);
    app.hit_map.next.projects = Some(inner);
    let first = stats.projects.first();
    let max = first.map_or(0, |p| p.totals.tokens.total());
    // As much as `usage_row` gives to names.
    let name_w = (inner.width as usize).saturating_sub(if inner.width >= 52 { 28 } else { 23 });
    let spec = ListSpec {
        area: inner,
        len: stats.projects.len(),
        selected: app.home.project_selected,
        focused,
        row_height: 1,
    };
    draw_list(f, &mut app.home.project_state, spec, |i| {
        let p = &stats.projects[i];
        let name = (p.root.as_deref()).map_or_else(|| p.label.clone(), display_path);
        let name = clip_path(&name, name_w);
        let cost = money(p.totals.cost_usd);
        usage_row(&name, &p.totals, cost, max, inner.width).into()
    });
}

fn draw_models(f: &mut Frame, app: &mut App, area: Rect) {
    let stats = app.usage_stats();
    let focused = app.next.on_models;
    let title = if app.usage_here() {
        "models · this project"
    } else {
        "models · everything"
    };
    let block = panel_with(app, area, title, focused, Vec::new());
    let inner = block.inner(area);
    f.render_widget(block, area);
    app.hit_map.next.models = Some(inner);
    let max = stats.models.first().map_or(0, |m| m.totals.tokens.total());
    let spec = ListSpec {
        area: inner,
        len: stats.models.len(),
        selected: app.home.model_selected,
        focused,
        row_height: 1,
    };
    draw_list(f, &mut app.home.model_state, spec, |i| {
        let m = &stats.models[i];
        let cost = model_money(m.totals.cost_usd, Some(&m.model));
        usage_row(model_name(&m.model), &m.totals, cost, max, inner.width).into()
    });
}

impl App {
    /// `(entries, selected entry)` of the focused list.
    pub(super) fn usage_list(&self) -> (usize, usize) {
        let (len, selected) = if self.next.on_models {
            (self.usage_stats().models.len(), self.home.model_selected)
        } else {
            let projects = self.project_stats().projects.len();
            (projects, self.home.project_selected)
        };
        (len, selected.min(len.saturating_sub(1)))
    }

    pub(super) fn select_usage_row(&mut self, row: usize) {
        if self.next.on_models {
            self.home.model_selected = row;
        } else {
            self.home.project_selected = row;
        }
    }

    pub(super) fn move_usage(&mut self, motion: Motion) {
        let areas = &self.hit_map.next;
        let area = if self.next.on_models {
            areas.models
        } else {
            areas.projects
        };
        let page = area.map_or(1, |r| r.height as usize);
        let (len, at) = self.usage_list();
        if let Some(row) = super::step(motion, at, page, len, |_| true) {
            self.select_usage_row(row);
        }
    }

    /// Go in: Home, with the sessions of the selected project or model.
    pub(super) fn enter_usage_row(&mut self) {
        let (_, at) = self.usage_list();
        if self.next.on_models {
            if let Some(m) = self.usage_stats().models.get(at) {
                self.go_to_model(m.model.clone());
            }
        } else if let Some(p) = self.project_stats().projects.get(at) {
            self.go_to_project(p.root.clone());
        }
    }
}
