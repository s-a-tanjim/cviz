//! Home: this directory's sessions, and usage across all of them.

use crate::model::format_bytes;
use crate::tui::app::{App, ClickAction};
use crate::tui::home::{HomeFocus, Metric, RANGES};
use crate::tui::library::{LARGE_SESSION, has_figures, opening_cost};
use crate::tui::text::clip;
use crate::tui::theme::{TEXT_DIM, TEXT_MAIN, TEXT_MUTED, TEXT_TITLE, panel};
use crate::tui::widgets::usage::{breakdown_line, draw_chart, totals_line, usage_row};
use crate::tui::widgets::{
    BorderControl, ListSpec, age, count, draw_list, gauge, message, model_money, model_name, money,
    panel_with_controls, plain_ribbon, ribbon, ribbon_legend, short_tokens, spans_width,
    split_line, window_size,
};
use crate::usage::project::display_path;
use crate::usage::stats::UsageStats;
use crate::usage::{ScanState, SessionSummary};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

pub(super) fn draw_home(f: &mut Frame, app: &mut App, area: Rect) {
    let sessions = app.library.here().sessions.len() as u16;
    let roomy = area.height >= 28;
    let rows = sessions.min((area.height / 5).clamp(3, 10));
    let headed = area.height >= 20;
    let card = match sessions {
        0 => 6,
        _ => 2 + 3 + u16::from(roomy) + u16::from(headed) + rows,
    };
    let [here, usage] =
        Layout::vertical([Constraint::Length(card), Constraint::Min(1)]).areas(area);

    let (usage, side) = if usage.width >= 104 {
        let lists = (usage.width * 35 / 100).clamp(38, 60);
        let [left, right] =
            Layout::horizontal([Constraint::Min(1), Constraint::Length(lists)]).areas(usage);
        let [projects, models] =
            Layout::vertical([Constraint::Percentage(55), Constraint::Percentage(45)]).areas(right);
        (left, Some((projects, models)))
    } else if usage.height >= 26 {
        let [top, bottom] =
            Layout::vertical([Constraint::Min(1), Constraint::Percentage(38)]).areas(usage);
        let [projects, models] =
            Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)])
                .areas(bottom);
        (top, Some((projects, models)))
    } else {
        app.hit_map.home_cramped = true;
        let lists = matches!(app.home_focus(), HomeFocus::Projects | HomeFocus::Models);
        let halves = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]);
        let [projects, models] = halves.areas(usage);
        (usage, lists.then_some((projects, models)))
    };
    if let Some((projects, models)) = side {
        app.hit_map.home_projects = Some(panel("", false).inner(projects));
        app.hit_map.home_models = Some(panel("", false).inner(models));
    }

    draw_here(f, app, here, roomy, headed);
    if !(app.hit_map.home_cramped && side.is_some()) {
        draw_usage(f, app, usage);
    }
    if let Some((projects, models)) = side {
        draw_projects(f, app, projects);
        draw_models(f, app, models);
    }
}

// ── This directory ───────────────────────────────────────────────────────────

fn draw_here(f: &mut Frame, app: &mut App, area: Rect, roomy: bool, headed: bool) {
    let here = app.library.here();
    let focused = app.home_focus() == HomeFocus::Here;
    let selection = app.home_selection().cloned();
    let dir = if here.project.is_none() {
        display_path(app.library.cwd())
    } else {
        display_path(&here.dir)
    };
    let branch = selection.as_ref().and_then(|s| s.git_branch.clone());
    let title = format!(
        "this directory  {}",
        clip(&dir, (area.width as usize).saturating_sub(40))
    );
    let mut controls: Vec<BorderControl> = branch
        .map(|b| BorderControl::text(clip(&b, 24)))
        .into_iter()
        .collect();
    if here.empty > 0 {
        let shown = app.library.show_empty;
        let label = format!("{} empty", here.empty);
        controls.push(BorderControl::btn(
            "t",
            label,
            shown,
            ClickAction::HomeEmpty,
        ));
    }
    let block = panel_with_controls(app, area, &title, focused, controls);
    let inner = block.inner(area);
    f.render_widget(block, area);
    // One blank column on either side keeps text off the border.
    let inner = Rect {
        x: inner.x + 1,
        width: inner.width.saturating_sub(2),
        ..inner
    };

    let Some(session) = selection else {
        let lines = if app.library.is_scanning() {
            message("Looking for sessions of this directory…", &[])
        } else {
            let all = format!(
                "[s] browse all {}",
                count(app.library.main_session_count() as u64, "session")
            );
            let headline = match here.empty {
                0 => format!("No agent sessions found for {dir}"),
                n => format!(
                    "{} in {dir}, none with a request",
                    count(n as u64, "session")
                ),
            };
            message(&headline, &["", &all, "[d] open the built-in demo session"])
        };
        f.render_widget(Paragraph::new(lines), inner);
        return;
    };

    let [headline, bar, legend, _, header, list] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(u16::from(roomy)),
        Constraint::Length(u16::from(headed)),
        Constraint::Min(1),
    ])
    .areas(inner);
    f.render_widget(rows_header(header.width), header);
    draw_headline(f, headline, &session);
    draw_fill(f, app, bar, legend, &session);

    let sessions = app.library.sessions();
    let selected = app.home_selected_row();
    let spec = ListSpec {
        area: list,
        len: here.sessions.len(),
        selected,
        focused,
        row_height: 1,
    };
    draw_list(f, &mut app.home.here_state, spec, |i| {
        session_row(&sessions[here.sessions[i]], list.width, i == selected).into()
    });
    app.hit_map.home_sessions = Some(list);
}

fn draw_headline(f: &mut Frame, area: Rect, s: &SessionSummary) {
    let mut about = s.source.display_name().to_lowercase();
    if let Some(model) = &s.model {
        about = format!("{about} · {}", model_name(model));
    }
    let about = format!("{about} · {}", age(s.last_seen()));
    let title_w = (area.width as usize).saturating_sub(about.width() + 2);
    let line = split_line(
        vec![Span::styled(
            clip(&s.title, title_w),
            Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
        )],
        vec![Span::styled(about, Style::default().fg(TEXT_DIM))],
        area.width,
    );
    f.render_widget(line, area);
}

/// The context ribbon and the line below it: by category for the session in memory, only the
/// fill level for any other.
fn draw_fill(f: &mut Frame, app: &App, bar: Rect, legend: Rect, s: &SessionSummary) {
    let dim = Style::default().fg(TEXT_DIM);
    let budget = app.is_open(&s.path).then(|| app.budget()).flatten();
    let (used, limit) = match &budget {
        Some(b) => (b.used_tokens as u64, b.limit_tokens as u64),
        None => (s.last_context_tokens, s.context_limit),
    };
    let figure = if limit == 0 {
        String::new()
    } else {
        format!(
            "  now {} of {} · {:.0}%",
            short_tokens(used),
            window_size(limit),
            used as f64 / limit as f64 * 100.0
        )
    };
    let width = (bar.width as usize).saturating_sub(figure.width());
    let mut line = match &budget {
        Some(b) => ribbon(b, width),
        None => plain_ribbon(used, limit, width),
    };
    line.push_span(Span::styled(figure, Style::default().fg(TEXT_MAIN)));
    f.render_widget(line, bar);

    let usage = if has_figures(s) {
        format!(
            "{} · {:.0}% cached · {}",
            count(s.api_calls, "request"),
            s.tokens.cache_hit_pct(),
            model_money(s.cost_usd, s.model.as_deref())
        )
    } else {
        String::new()
    };
    let usage = vec![Span::styled(usage, dim)];
    let left = match &budget {
        Some(b) => ribbon_legend(b, legend.width.saturating_sub(spans_width(&usage) + 2)),
        None if app.is_preloading(&s.path) || (app.awaits_session() && !app.has_session()) => {
            vec![Span::styled("loading its context…", dim)]
        }
        None if s.size_bytes > LARGE_SESSION => vec![Span::styled(
            format!(
                "large session, {}: opening it {}",
                format_bytes(s.size_bytes),
                opening_cost(s.size_bytes)
            ),
            dim,
        )],
        None => vec![Span::styled("enter shows what fills it", dim)],
    };
    f.render_widget(split_line(left, usage, legend.width), legend);
}

/// Headings for [`session_row`].
fn rows_header(width: u16) -> Line<'static> {
    let style = Style::default().fg(TEXT_MUTED);
    let requests = if width >= 90 { "requests" } else { "" };
    split_line(
        vec![Span::styled("  active   title", style)],
        vec![Span::styled(
            format!(
                "{requests}{:>8}{:>9}   {:>15}",
                "tokens", "est.", "context now"
            ),
            style,
        )],
        width,
    )
}

/// Age, title, then figures in columns; narrow lists drop the less telling ones.
fn session_row(s: &SessionSummary, width: u16, selected: bool) -> Line<'static> {
    let dim = Style::default().fg(TEXT_DIM);
    let main = Style::default().fg(TEXT_MAIN);
    let mut right = Vec::new();
    if s.scan_state == ScanState::Pending && !has_figures(s) {
        right.push(Span::styled("  not read yet", dim));
    } else if s.scan_state == ScanState::MetadataOnly {
        right.push(Span::styled(
            format!("  {} on disk", format_bytes(s.size_bytes)),
            dim,
        ));
    } else if s.api_calls == 0 {
        right.push(Span::styled("  no requests", dim));
    } else {
        if width >= 90 {
            right.push(Span::styled(
                format!("{:>14}", count(s.api_calls, "request")),
                dim,
            ));
        }
        right.push(Span::styled(
            format!("{:>8}", short_tokens(s.tokens.total())),
            main,
        ));
        right.push(Span::styled(
            format!("{:>9}   ", model_money(s.cost_usd, s.model.as_deref())),
            main,
        ));
        right.extend(gauge(s.last_context_tokens, s.context_limit, 8));
    }
    let left_w = 11;
    let title_w = (width.saturating_sub(spans_width(&right) + left_w + 1)) as usize;
    let title = if selected { TEXT_TITLE } else { TEXT_MAIN };
    split_line(
        vec![
            Span::styled(
                if selected { "> " } else { "  " },
                Style::default().fg(TEXT_TITLE),
            ),
            Span::styled(format!("{:<9}", age(s.last_seen())), dim),
            Span::styled(clip(&s.title, title_w), Style::default().fg(title)),
        ],
        right,
        width,
    )
}

// ── Usage ────────────────────────────────────────────────────────────────────

fn draw_usage(f: &mut Frame, app: &mut App, area: Rect) {
    let focused = app.home_focus() == HomeFocus::Usage;
    let here = app.usage_here();
    let metric = app.home.metric;
    let mut controls = vec![
        BorderControl::btn("a", "this project", here, ClickAction::UsageHere(true)),
        BorderControl::choice("everything", !here, ClickAction::UsageHere(false)),
    ];
    for (i, (label, _)) in RANGES.iter().enumerate() {
        let (active, action) = (i == app.home.range, ClickAction::UsageRange(i));
        controls.push(match i {
            0 => BorderControl::btn("r", *label, active, action),
            _ => BorderControl::choice(*label, active, action),
        });
    }
    let (tokens, cost) = (metric == Metric::Tokens, metric == Metric::Cost);
    // Either half toggles, as `c` does.
    controls.push(BorderControl::btn(
        "c",
        "tokens",
        tokens,
        ClickAction::UsageMetric,
    ));
    controls.push(BorderControl::choice(
        "cost",
        cost,
        ClickAction::UsageMetric,
    ));
    let block = panel_with_controls(app, area, "usage", focused, controls);
    let inner = block.inner(area);
    f.render_widget(block, area);
    let inner = Rect {
        x: inner.x + 1,
        width: inner.width.saturating_sub(2),
        ..inner
    };

    let stats = app.usage_stats();
    if stats.totals.sessions == 0 && stats.totals.api_calls == 0 {
        let lines = if app.library.is_scanning() {
            message("Reading sessions. Figures fill in as they arrive.", &[])
        } else if app.library.sessions().is_empty() {
            message(
                "No agent has left any sessions on this machine yet.",
                &["Claude Code, Codex, Gemini CLI, Antigravity and OpenCode are recognised."],
            )
        } else {
            message(
                "Nothing happened in this range.",
                &["[r] another range", "[a] this project or everything"],
            )
        };
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        return;
    }

    let spacious = inner.height >= 13;
    let [totals, breakdown, _, caption, chart, _, highlights] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(u16::from(spacious)),
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(u16::from(spacious)),
        Constraint::Length(if inner.height >= 15 { 2 } else { 1 }),
    ])
    .areas(inner);
    f.render_widget(totals_line(&stats), totals);
    f.render_widget(breakdown_line(&stats), breakdown);
    draw_chart(f, app, caption, chart, &stats);
    f.render_widget(
        Paragraph::new(highlight_lines(&stats, inner.width as usize)),
        highlights,
    );
}

fn highlight_lines(stats: &UsageStats, width: usize) -> Vec<Line<'static>> {
    let mut items: Vec<(String, String)> = Vec::new();
    if let Some(d) = &stats.busiest_day {
        let what = format!(
            "{} · {}",
            d.date.format("%a %-d %b"),
            short_tokens(d.tokens.total())
        );
        items.push(("busiest day ".into(), what));
    }
    if let Some(s) = &stats.costliest_session {
        let what = format!("{} · {}", clip(&s.title, 30), money(s.cost_usd));
        items.push(("costliest session ".into(), what));
    }
    if let Some(s) = &stats.largest_context {
        let what = format!(
            "{} · {}",
            clip(&s.title, 30),
            short_tokens(s.peak_context_tokens)
        );
        items.push(("largest context ".into(), what));
    }
    let mut lines: Vec<Line> = vec![Line::default()];
    let mut used = 0;
    for (name, what) in items {
        let item = name.width() + what.width();
        if used > 0 && used + item > width {
            lines.push(Line::default());
            used = 0;
        }
        used += item + 3;
        let line = lines.last_mut().expect("starts with one line");
        line.push_span(Span::styled(name, Style::default().fg(TEXT_DIM)));
        line.push_span(Span::styled(what + "   ", Style::default().fg(TEXT_MAIN)));
    }
    lines
}

// ── Side lists ───────────────────────────────────────────────────────────────

fn draw_projects(f: &mut Frame, app: &mut App, area: Rect) {
    let stats = app.project_stats();
    let focused = app.home_focus() == HomeFocus::Projects;
    let block = panel("projects · all", focused);
    let inner = block.inner(area);
    f.render_widget(block, area);
    let max = stats
        .projects
        .first()
        .map_or(0, |p| p.totals.tokens.total());
    let spec = ListSpec {
        area: inner,
        len: stats.projects.len(),
        selected: app.home.project_selected,
        focused,
        row_height: 1,
    };
    draw_list(f, &mut app.home.project_state, spec, |i| {
        let p = &stats.projects[i];
        // The last component says most; the first would be the same for many.
        let name = p.label.rsplit('/').next().unwrap_or(&p.label);
        usage_row(name, &p.totals, money(p.totals.cost_usd), max, inner.width).into()
    });
}

fn draw_models(f: &mut Frame, app: &mut App, area: Rect) {
    let stats = app.usage_stats();
    let focused = app.home_focus() == HomeFocus::Models;
    let scope = if app.usage_here() {
        "models · this project"
    } else {
        "models · all"
    };
    let block = panel(scope, focused);
    let inner = block.inner(area);
    f.render_widget(block, area);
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
