//! Drawing Home: a summary of usage, the sessions, and the selected one.

use super::home::{Picked, Row, SessionListView, range_name};
use super::{Click, clip_words, panel_with};
use crate::tui::app::{App, ClickAction};
use crate::tui::home::{ChartBucket, RANGES, chart_buckets};
use crate::tui::library::{LARGE_SESSION, has_figures, opening_cost};
use crate::tui::listing::{SessionGroup, SessionSort};
use crate::tui::text::{Query, clip_path, fold};
use crate::tui::theme::{BAR, BORDER_DIM, CACHED, TEXT_DIM, TEXT_MAIN, TEXT_TITLE, panel, thermal};
use crate::tui::widgets::session::{duration, local_time, push_wrapped};
use crate::tui::widgets::usage::{totals_line, usage_row};
use crate::tui::widgets::{
    BorderControl, ListSpec, SearchBar, age, agent_name, count, draw_list, draw_search_bar, gauge,
    highlighted, message, model_money, model_name, money, plain_ribbon, ribbon, short_tokens,
    spans_width, split_line, window_size,
};
use crate::usage::project::display_path;
use crate::usage::stats::{DayStat, UsageStats};
use crate::usage::{ScanState, SessionSummary, TokenTotals};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use std::cmp::Reverse;
use unicode_width::UnicodeWidthStr;

pub fn draw_home(f: &mut Frame, app: &mut App, area: Rect) {
    // Little room goes to the sessions; the figures alone fit one line.
    let usage_h = if area.height >= 24 && area.width >= 76 {
        6
    } else {
        3
    };
    let [usage, below] =
        Layout::vertical([Constraint::Length(usage_h), Constraint::Min(1)]).areas(area);
    draw_usage_panel(f, app, usage);
    // Without the pane the list has room for whole titles.
    if below.width < 76 {
        draw_sessions(f, app, below);
        return;
    }
    let pane = (below.width * 2 / 5).clamp(34, 72);
    let [list, pane] =
        Layout::horizontal([Constraint::Min(1), Constraint::Length(pane)]).areas(below);
    draw_sessions(f, app, list);
    draw_selected(f, app, pane);
}

/// The totals of a range, as many as fit.
pub fn fitting_totals(stats: &UsageStats, width: u16) -> Line<'static> {
    let mut line = totals_line(stats);
    // Each is a figure and its unit, with blanks before the next one.
    let fits = |line: &Line| {
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        text.trim_end().width() <= width as usize
    };
    while !fits(&line) && line.spans.len() > 2 {
        line.spans.truncate(line.spans.len() - 2);
    }
    line
}

/// Inside of a panel with a blank column on either side.
pub fn padded(inner: Rect) -> Rect {
    Rect {
        x: inner.x + 1,
        width: inner.width.saturating_sub(2),
        ..inner
    }
}

// ── Usage summary ──────────────────────────────────────────────────────────────

/// What the usage figures count, in words.
pub fn usage_title(app: &App) -> String {
    let scope = if app.usage_here() {
        "this project"
    } else {
        "everything"
    };
    let range = range_name(app.home.range);
    format!("usage · {scope} · {range}")
}

/// Buttons that change what the usage figures count. The title says what that is.
pub fn usage_controls(app: &App) -> Vec<BorderControl> {
    let mut controls = Vec::new();
    if app.library.here().project.is_some() {
        let action = ClickAction::UsageHere(!app.usage_here());
        controls.push(BorderControl::btn("a", "scope", false, action));
    }
    let action = ClickAction::UsageRange((app.home.range + 1) % RANGES.len());
    controls.push(BorderControl::btn("r", "range", false, action));
    controls
}

fn draw_usage_panel(f: &mut Frame, app: &mut App, area: Rect) {
    let mut controls = usage_controls(app);
    let action = ClickAction::Next(Click::Usage);
    controls.push(BorderControl::btn("u", "details", false, action));
    let title = usage_title(app);
    let block = panel_with(app, area, &title, false, controls);
    let inner = padded(block.inner(area));
    f.render_widget(block, area);

    let stats = app.usage_stats();
    if stats.totals.api_calls == 0 {
        let text = if app.library.is_scanning() {
            "Reading sessions. Figures fill in as they arrive."
        } else if app.library.sessions().is_empty() {
            "No usage yet."
        } else {
            "Nothing happened in this range."
        };
        f.render_widget(Line::styled(text, Style::default().fg(TEXT_DIM)), inner);
        return;
    }
    if inner.height < 4 {
        f.render_widget(fitting_totals(&stats, inner.width), inner);
        return;
    }
    let models_w = if inner.width >= 126 {
        inner.width / 4
    } else {
        0
    };
    let [figures, chart, _, models] = Layout::horizontal([
        Constraint::Length(34),
        Constraint::Min(1),
        Constraint::Length(if models_w > 0 { 3 } else { 0 }),
        Constraint::Length(models_w),
    ])
    .areas(inner);
    f.render_widget(Paragraph::new(total_lines(&stats)), figures);
    draw_days(f, chart, &stats.daily);
    if models_w > 0 {
        let max = stats.models.first().map_or(0, |m| m.totals.tokens.total());
        let lines = stats.models.iter().take(models.height as usize).map(|m| {
            let cost = model_money(m.totals.cost_usd, Some(&m.model));
            usage_row(model_name(&m.model), &m.totals, cost, max, models.width)
        });
        f.render_widget(Paragraph::new(lines.collect::<Vec<_>>()), models);
    }
}

/// The totals below each other, figures aligned.
fn total_lines(stats: &UsageStats) -> Vec<Line<'static>> {
    let t = &stats.totals;
    let sessions = format!("requests, {}", count(t.sessions, "session"));
    [
        (money(t.cost_usd), "estimated cost".to_string()),
        (short_tokens(t.tokens.total()), "tokens".to_string()),
        (format!("{:.0}%", t.cache_hit_pct), "cached".to_string()),
        (short_tokens(t.api_calls), sessions),
    ]
    .into_iter()
    .map(|(value, unit)| {
        Line::from(vec![
            Span::styled(
                format!("{value:>7}"),
                Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("  {unit}"), Style::default().fg(TEXT_DIM)),
        ])
    })
    .collect()
}

/// Tokens per day over the whole width, dates below and amounts where they fit.
fn draw_days(f: &mut Frame, area: Rect, daily: &[DayStat]) {
    const EIGHTHS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
    let (buckets, size) = chart_buckets(daily, area.width as usize / 2);
    if buckets.is_empty() || area.height < 2 {
        return;
    }
    let slot = area.width / buckets.len() as u16;
    let bar = slot - (slot / 6).max(1);
    let max = buckets.iter().map(|b| b.tokens).max().unwrap_or(0).max(1);
    let plot_h = area.height - 1;
    let levels = plot_h as usize * 8;
    let left = area.x + (area.width - slot * buckets.len() as u16);

    let name = |b: &ChartBucket, last: bool| match size {
        1 if last => "today".to_string(),
        1 if slot >= 8 => b.from.format("%a %-d").to_string(),
        _ => b.from.format("%-d %b").to_string(),
    };
    // Dates that do not fit below every bar are counted back from the latest one.
    let every = 8u16.div_ceil(slot) as usize;
    let mut free_until = area.right();
    for (i, b) in buckets.iter().enumerate().rev() {
        let x = left + i as u16 * slot;
        let filled = if b.tokens == 0 {
            0
        } else {
            ((b.tokens as f64 / max as f64 * levels as f64).round() as usize).clamp(1, levels)
        };
        for row in 0..plot_h {
            let below = (plot_h - 1 - row) as usize * 8;
            let (symbol, color) = match filled {
                0 if below == 0 => ("▁", BORDER_DIM),
                _ => (EIGHTHS[filled.saturating_sub(below).min(8)], BAR),
            };
            let line = Line::styled(symbol.repeat(bar as usize), Style::default().fg(color));
            f.render_widget(line, Rect::new(x, area.y + row, bar, 1));
        }
        let from_last = buckets.len() - 1 - i;
        if !from_last.is_multiple_of(every) {
            continue;
        }
        let mut text = vec![Span::styled(
            name(b, from_last == 0),
            Style::default().fg(TEXT_DIM),
        )];
        if b.tokens > 0 && slot >= 14 {
            let amount = format!(" {}", short_tokens(b.tokens));
            text.push(Span::styled(amount, Style::default().fg(TEXT_MAIN)));
        }
        let width = spans_width(&text);
        let x = x.min(area.right().saturating_sub(width));
        if x + width <= free_until {
            f.render_widget(Line::from(text), Rect::new(x, area.y + plot_h, width, 1));
            free_until = x.saturating_sub(1);
        }
    }
}

// ── Sessions ─────────────────────────────────────────────────────────────────

fn draw_sessions(f: &mut Frame, app: &mut App, area: Rect) {
    let view = app.session_list();
    let query = app.session_query();
    let list = &app.next.home;
    let searching = list.typing || !list.search.is_empty();
    let sort = match list.sort {
        SessionSort::Recent => "newest first",
        SessionSort::Tokens => "most tokens",
        SessionSort::Cost => "highest cost",
        SessionSort::PeakContext => "fullest",
    };
    let mut controls = Vec::new();
    if list.picked.is_some() {
        let action = ClickAction::Next(Click::AnyModel);
        controls.push(BorderControl::btn("esc", "all", false, action));
    }
    if !searching {
        let action = ClickAction::Next(Click::Search);
        controls.push(BorderControl::btn("/", "search", false, action));
    }
    let action = ClickAction::Next(Click::Sort);
    controls.push(BorderControl::btn("o", sort, false, action));
    if list.picked.is_none() && (list.hidden || view.hidden > 0) {
        let (label, action) = ("hidden", ClickAction::Next(Click::Hidden));
        controls.push(BorderControl::btn("t", label, list.hidden, action));
    }
    let title = match &list.picked {
        Some(picked) => picked_title(picked, area.width.saturating_sub(6) as usize),
        None => "sessions".to_string(),
    };
    let block = panel_with(app, area, &title, true, controls);
    let mut inner = block.inner(area);
    f.render_widget(block, area);
    if searching {
        let bar = Rect { height: 1, ..inner };
        draw_search(f, app, bar, &view, &query);
        inner.y += 1;
        inner.height = inner.height.saturating_sub(1);
    }
    app.hit_map.next.list = Some(inner);

    let selected = app.session_row();
    if app.selected_session_row().is_none() {
        let lines = nothing_listed(app, &view, &query);
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        return;
    }
    if let Some(row) = app.next.home.scroll_to.take() {
        *app.next.home.state.offset_mut() = row;
    }
    // Moving up to the first entry also brings back the heading above it.
    if !view.rows[..selected].iter().any(|r| r.is_selectable()) {
        *app.next.home.state.offset_mut() = 0;
    }
    let mut state = std::mem::take(&mut app.next.home.state);
    let spec = ListSpec {
        area: inner,
        len: view.rows.len(),
        selected,
        focused: true,
        row_height: 1,
    };
    let sessions = app.library.sessions();
    let picked = app.next.home.picked.as_ref();
    draw_list(f, &mut state, spec, |i| {
        let on = i == selected;
        match view.rows[i] {
            Row::Heading(text) => {
                Line::styled(format!(" {text}"), Style::default().fg(TEXT_DIM)).into()
            }
            Row::NothingHere => nothing_here(inner.width).into(),
            Row::Open => {
                let title = app.session_title();
                let title = if title.is_empty() { "waiting" } else { title };
                let kind = match &app.live_label {
                    Some(_) => "live",
                    None => agent_name(app.session.source),
                };
                let right = vec![Span::styled(
                    format!("{kind} "),
                    Style::default().fg(TEXT_DIM),
                )];
                let room = (inner.width as usize).saturating_sub(kind.len() + 4);
                let mut left = marker(on);
                left.extend(highlighted(title, room, &query, title_style(on)));
                split_line(left, right, inner.width).into()
            }
            Row::Session(s) => {
                let below_project = matches!(
                    view.rows[..i]
                        .iter()
                        .rev()
                        .find(|r| !matches!(r, Row::Session(_))),
                    Some(Row::Project(_))
                );
                {
                    let used = picked.and_then(|p| p.usage(&sessions[s]));
                    session_line(&sessions[s], used, &query, inner.width, on, below_project).into()
                }
            }
            Row::Project(p) => project_line(&view.projects[p], &query, inner.width, on).into(),
            Row::Older(_, n) => {
                let mut line = marker(on);
                let text = format!("  {n} older sessions");
                line.push(Span::styled(text, Style::default().fg(TEXT_DIM)));
                Line::from(line).into()
            }
        }
    });
    app.next.home.state = state;
}

fn draw_search(f: &mut Frame, app: &mut App, area: Rect, view: &SessionListView, query: &Query) {
    let found = match (query.is_empty(), view.shown) {
        (true, _) => String::new(),
        (false, 0) => "no matches".to_string(),
        (false, n) => format!("{n} found"),
    };
    let bar = SearchBar {
        input: &app.next.home.search,
        typing: app.next.home.typing && app.loading.is_none(),
        placeholder: "title, prompt, path, branch, model, agent",
        count: found,
        nothing_found: view.shown == 0,
        focus: ClickAction::Next(Click::Search),
        clear: ClickAction::Next(Click::ClearSearch),
    };
    draw_search_bar(f, &mut app.hit_map, area, bar);
}

fn nothing_here(width: u16) -> Line<'static> {
    let text = [
        " No sessions in this directory yet. [d] opens a demo",
        " No sessions here yet. [d] opens a demo",
        " None here yet. [d] demo",
    ]
    .into_iter()
    .find(|t| t.width() <= width as usize + 2)
    .unwrap_or(" [d] demo");
    message("", &[text.trim_start()]).pop().unwrap_or_default()
}

fn nothing_listed(app: &App, view: &SessionListView, query: &Query) -> Vec<Line<'static>> {
    if !query.is_empty() || app.next.home.picked.is_some() {
        let mut ways_out = vec!["[esc] show all sessions again"];
        if view.hidden > 0 && !app.next.home.hidden {
            ways_out.push("[t] look at subagents and empty sessions too");
        }
        return message("No session matches.", &ways_out);
    }
    if app.library.is_scanning() {
        return message("Looking for sessions…", &[]);
    }
    message(
        "No agent has left any sessions on this machine yet.",
        &[
            "Claude Code, Codex, Gemini CLI, Antigravity and OpenCode are recognised.",
            "",
            "[d] open the built-in demo session",
        ],
    )
}

/// What the list is limited to, as much as fits: the range goes first.
fn picked_title(picked: &Picked, room: usize) -> String {
    let scope = match picked.project {
        Some(_) => "this project",
        None => "everything",
    };
    let short = format!("{} · {scope}", model_name(&picked.model));
    let whole = format!("{short} · {}", picked.range);
    if whole.width() <= room { whole } else { short }
}

fn marker(selected: bool) -> Vec<Span<'static>> {
    let mark = if selected { " > " } else { "   " };
    vec![Span::styled(mark, Style::default().fg(TEXT_TITLE))]
}

fn title_style(selected: bool) -> Style {
    Style::default().fg(if selected { TEXT_TITLE } else { TEXT_MAIN })
}

/// Tokens and cost, in the same columns for sessions and projects.
fn figures(tokens: u64, cost: String) -> [Span<'static>; 2] {
    let main = Style::default().fg(TEXT_MAIN);
    [
        Span::styled(format!("{:>7}", short_tokens(tokens)), main),
        Span::styled(format!("{cost:>8} "), Style::default().fg(TEXT_DIM)),
    ]
}

fn session_line(
    s: &SessionSummary,
    used: Option<(TokenTotals, f64)>,
    query: &Query,
    width: u16,
    selected: bool,
    indented: bool,
) -> Line<'static> {
    let dim = Style::default().fg(TEXT_DIM);
    // Of all that it used, only what the list is limited to.
    let (tokens, cost) = used.unwrap_or((s.tokens, s.cost_usd));
    let right: Vec<Span> = match s.scan_state {
        ScanState::Pending if !has_figures(s) => vec![Span::styled("not read yet ", dim)],
        ScanState::MetadataOnly => vec![Span::styled("unreadable ", dim)],
        _ if s.api_calls == 0 => vec![Span::styled("no requests ", dim)],
        _ => figures(tokens.total(), model_money(cost, s.model.as_deref())).into(),
    };
    let mut left = marker(selected);
    if indented {
        left.push(Span::raw("  "));
    }
    left.push(Span::styled(format!("{:<9}", age(s.last_seen())), dim));
    if s.is_subagent {
        left.push(Span::styled("subagent ", dim));
    }
    let room = width.saturating_sub(spans_width(&left) + spans_width(&right) + 1) as usize;
    left.extend(title(&s.title, room, query, title_style(selected)));
    split_line(left, right, width)
}

/// Clipped between words, unless that would hide a match.
fn title(text: &str, room: usize, query: &Query, style: Style) -> Vec<Span<'static>> {
    let short = clip_words(text, room);
    if query.find(&fold(&short)).is_empty() {
        highlighted(text, room, query, style)
    } else {
        highlighted(&short, room, query, style)
    }
}

fn project_name(project: &SessionGroup) -> String {
    (project.root.as_deref()).map_or_else(|| "(no directory recorded)".to_string(), display_path)
}

fn project_line(p: &SessionGroup, query: &Query, width: u16, selected: bool) -> Line<'static> {
    let mut right = Vec::new();
    let dim = Style::default().fg(TEXT_DIM);
    // When it was used is what finds a project; the pane beside the list has the rest.
    let number = match width {
        72.. => format!("{:>14}", count(p.sessions as u64, "session")),
        54.. => format!("{:>5}", p.sessions),
        _ => String::new(),
    };
    right.push(Span::styled(number, dim));
    let [tokens, cost] = figures(p.tokens, money(p.cost_usd));
    right.push(tokens);
    if width >= 42 {
        right.push(cost);
    }
    let mark = if p.folded { " ▸ " } else { " ▾ " };
    let color = if selected { TEXT_TITLE } else { TEXT_DIM };
    let mut left = vec![
        Span::styled(mark, Style::default().fg(color)),
        Span::styled(format!("{:<9}", age(p.last_seen)), dim),
    ];
    let room = width.saturating_sub(spans_width(&left) + spans_width(&right) + 1) as usize;
    let name = clip_path(&project_name(p), room);
    left.extend(highlighted(&name, room, query, title_style(selected)));
    split_line(left, right, width)
}

// ── Selected session or project ──────────────────────────────────────────────

const FIELD: usize = 11;

fn field(name: &str, value: Vec<Span<'static>>) -> Line<'static> {
    let name = Span::styled(format!("{name:<FIELD$}"), Style::default().fg(TEXT_DIM));
    Line::from_iter(std::iter::once(name).chain(value)).style(Style::default().fg(TEXT_MAIN))
}

fn text(value: impl Into<String>) -> Vec<Span<'static>> {
    vec![Span::raw(value.into())]
}

fn draw_selected(f: &mut Frame, app: &App, area: Rect) {
    let row = app.selected_session_row();
    let name = match row {
        Some(Row::Project(_) | Row::Older(..)) => "selected project",
        _ => "selected session",
    };
    let block = panel(name, false);
    let inner = padded(block.inner(area));
    f.render_widget(block, area);
    let query = app.session_query();
    let lines = match row {
        Some(Row::Session(i)) => session_lines(app, &app.library.sessions()[i], &query, inner),
        Some(Row::Open) => open_lines(app, inner.width as usize),
        Some(Row::Project(p) | Row::Older(p, _)) => {
            project_lines(app, &app.session_list().projects[p], &query, inner)
        }
        _ => Vec::new(),
    };
    f.render_widget(Paragraph::new(lines), inner);
}

/// How full the window is now, as a bar and in words.
fn fill_lines(app: &App, used: u64, limit: u64, open: bool, width: usize) -> Vec<Line<'static>> {
    let budget = open.then(|| app.budget()).flatten();
    let bar = match &budget {
        Some(b) => ribbon(b, width),
        None => plain_ribbon(used, limit, width),
    };
    let share = used as f64 / limit.max(1) as f64;
    let line = Line::from(vec![
        Span::styled(
            format!("{:.0}%", share * 100.0),
            Style::default()
                .fg(thermal(share))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(
                " full now, {} of {}",
                short_tokens(used),
                window_size(limit)
            ),
            Style::default().fg(TEXT_MAIN),
        ),
    ]);
    vec![bar, line]
}

fn session_lines(app: &App, s: &SessionSummary, query: &Query, area: Rect) -> Vec<Line<'static>> {
    let width = area.width as usize;
    let dim = Style::default().fg(TEXT_DIM);
    let bold = Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD);
    let mut lines = Vec::new();
    push_wrapped(&mut lines, &s.title, width, 2, query, bold);

    let open = app.is_open(&s.path);
    if s.api_calls == 0 {
        let why = match s.scan_state {
            ScanState::Pending => "Not read yet; figures follow shortly.",
            ScanState::MetadataOnly => "This file could not be read, so there are no figures.",
            _ => "No request was made in this session.",
        };
        push_wrapped(&mut lines, why, width, 2, &Query::default(), dim);
    } else {
        if s.context_limit > 0 {
            let used = s.last_context_tokens;
            lines.extend(fill_lines(app, used, s.context_limit, open, width));
        }
        if s.size_bytes > LARGE_SESSION {
            let warning = format!("Large: opening it {}", opening_cost(s.size_bytes));
            push_wrapped(&mut lines, &warning, width, 2, &Query::default(), dim);
        }
        lines.push(Line::default());
        lines.extend(figure_lines(s, app.next.home.picked.as_ref(), width));
    }
    if let Some(prompt) = &s.first_prompt
        && lines.len() + 3 <= area.height as usize
    {
        let room = area.height as usize - lines.len() - 2;
        lines.push(Line::default());
        lines.push(Line::styled("first prompt", dim));
        let main = Style::default().fg(TEXT_MAIN);
        push_wrapped(&mut lines, prompt, width, room, query, main);
    }
    lines
}

fn figure_lines(s: &SessionSummary, picked: Option<&Picked>, width: usize) -> Vec<Line<'static>> {
    let model = s.model.as_deref().map_or("unknown", model_name);
    let agent = agent_name(s.source);
    let mut lines = vec![field(
        "model",
        text(if FIELD + model.width() + agent.len() + 3 <= width {
            format!("{model} · {agent}")
        } else {
            model.to_string()
        }),
    )];
    let mut requests = short_tokens(s.api_calls);
    if s.user_prompts > 0 {
        requests += &format!(" from {}", count(s.user_prompts, "prompt"));
    }
    lines.push(field("requests", text(requests)));
    lines.push(field(
        "tokens",
        vec![
            Span::raw(format!("{} · ", short_tokens(s.tokens.total()))),
            Span::styled(
                format!("{:.0}% cached", s.tokens.cache_hit_pct()),
                Style::default().fg(CACHED),
            ),
        ],
    ));
    let cost = model_money(s.cost_usd, s.model.as_deref());
    lines.push(field("est. cost", text(cost)));
    if let Some((picked, (tokens, _))) = picked.and_then(|p| Some((p, p.usage(s)?)))
        && tokens != s.tokens
    {
        let tokens = short_tokens(tokens.total());
        let share = format!("{tokens} by {}", model_name(&picked.model));
        lines.push(field("of these", text(clip_words(&share, width - FIELD))));
    }
    let mut peak = gauge(s.peak_context_tokens, s.context_limit, 8);
    if s.compactions > 0 && width >= FIELD + 34 {
        let times = count(s.compactions, "time");
        peak.push(Span::raw(format!(" · compacted {times}")));
    }
    lines.push(field("fullest", peak));
    if let Some(started) = s.started {
        lines.push(field("started", text(local_time(started))));
        lines.push(field("lasted", text(duration(s.last_seen() - started))));
    }
    lines
}

/// The session in memory when no list has a summary of it.
fn open_lines(app: &App, width: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let bold = Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD);
    let title = app.session_title();
    push_wrapped(&mut lines, title, width, 2, &Query::default(), bold);
    let Some(budget) = app.budget() else {
        let waiting = "Waiting for the first request.";
        lines.push(Line::styled(waiting, Style::default().fg(TEXT_DIM)));
        return lines;
    };
    let (used, limit) = (budget.used_tokens as u64, budget.limit_tokens as u64);
    lines.extend(fill_lines(app, used, limit, true, width));
    lines.push(Line::default());
    let model = model_name(&budget.model).to_string();
    lines.push(field("model", text(model)));
    let turns = app.session.turn_count().to_string();
    lines.push(field("turns", text(turns)));
    if let Some(path) = &app.session.source_path {
        let path = clip_path(&display_path(path), width.saturating_sub(FIELD));
        lines.push(field("file", text(path)));
    }
    lines
}

fn project_lines(app: &App, p: &SessionGroup, query: &Query, area: Rect) -> Vec<Line<'static>> {
    let width = area.width as usize;
    let dim = Style::default().fg(TEXT_DIM);
    let mut lines = Vec::new();
    let bold = Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD);
    push_wrapped(&mut lines, &project_name(p), width, 3, query, bold);
    lines.push(Line::default());
    lines.extend([
        field("sessions", text(p.sessions.to_string())),
        field("tokens", text(short_tokens(p.tokens))),
        field("est. cost", text(money(p.cost_usd))),
        field("fullest", text(format!("{:.0}%", p.peak_fill * 100.0))),
        field("last used", text(age(p.last_seen))),
        Line::default(),
        Line::styled("newest sessions", dim),
    ]);
    let mut newest: Vec<&SessionSummary> = (app.library.sessions().iter())
        .filter(|s| s.project_root == p.root && !s.is_subagent && !s.is_empty())
        .collect();
    newest.sort_by_key(|s| Reverse(s.last_seen()));
    let room = (area.height as usize).saturating_sub(lines.len());
    lines.extend(newest.into_iter().take(room).map(|s| {
        let title = clip_words(&s.title, width.saturating_sub(9));
        Line::from(vec![
            Span::styled(format!("{:<9}", age(s.last_seen())), dim),
            Span::styled(title, Style::default().fg(TEXT_MAIN)),
        ])
    }));
    lines
}
