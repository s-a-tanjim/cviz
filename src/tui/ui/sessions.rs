//! The Sessions browser: every session on this machine, with a preview.

use crate::model::format_bytes;
use crate::tui::app::{App, ClickAction};
use crate::tui::browser::{BrowserRow, agent_key};
use crate::tui::library::{LARGE_SESSION, has_figures, opening_cost};
use crate::tui::listing::SessionGroup;
use crate::tui::text::{Query, clip, wrap};
use crate::tui::theme::{CACHED, KEY, TEXT_DIM, TEXT_MAIN, TEXT_MUTED, TEXT_TITLE, panel};
use crate::tui::widgets::session::{FIELD, duration, field, local_time, push_wrapped};
use crate::tui::widgets::{
    BorderControl, ListSpec, SearchBar, age, agent_name, count, draw_list, draw_search_bar, gauge,
    highlighted, message, model_money, model_name, money, option_popup, panel_with_controls,
    short_tokens, spans_width, split_line, window_size,
};
use crate::usage::project::{display_path, project_label};
use crate::usage::{ScanState, SessionSummary};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{ListState, Paragraph, Wrap};

pub(super) fn draw_sessions(f: &mut Frame, app: &mut App, area: Rect) {
    let (list, preview) = if area.width >= 104 {
        let side = (area.width * 32 / 100).clamp(40, 64);
        let [list, preview] =
            Layout::horizontal([Constraint::Min(1), Constraint::Length(side)]).areas(area);
        (list, Some(preview))
    } else if area.height >= 26 {
        let [list, preview] =
            Layout::vertical([Constraint::Min(1), Constraint::Length(13)]).areas(area);
        (list, Some(preview))
    } else {
        (area, None)
    };
    draw_browser_list(f, app, list);
    if let Some(preview) = preview {
        draw_preview(f, app, preview);
    }
}

fn draw_browser_list(f: &mut Frame, app: &mut App, area: Rect) {
    let view = app.browser_view();
    let listing = app.browser.listing.clone();
    let scope = match &listing.project {
        None => "everything".to_string(),
        Some(None) => "no directory".to_string(),
        Some(Some(root)) => clip(&project_label(root), 24),
    };
    let agent = listing.agent.map_or("all agents", agent_name);
    let narrowed = listing.project.is_some();
    let controls = vec![
        BorderControl::btn("a", scope, narrowed, ClickAction::BrowserScope),
        BorderControl::btn("o", listing.sort.label(), false, ClickAction::BrowserSort),
        BorderControl::btn(
            "g",
            if listing.grouped { "grouped" } else { "flat" },
            false,
            ClickAction::BrowserGroup,
        ),
        BorderControl::btn(
            "f",
            agent,
            listing.agent.is_some(),
            ClickAction::BrowserOpenAgents,
        ),
        BorderControl::btn("t", "hidden", listing.hidden, ClickAction::BrowserHidden),
    ];
    let mut title = format!("sessions  {} of {}", view.shown, view.total);
    if view.hidden > 0 {
        title += &format!(" · {} hidden", view.hidden);
    }
    let block = panel_with_controls(app, area, &title, true, controls);
    let inner = block.inner(area);
    f.render_widget(block, area);
    let [search, header, list] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .areas(inner);

    let query = app.browser_query();
    let count = match (query.is_empty(), view.shown) {
        (true, _) => String::new(),
        (false, 0) => "no matches".to_string(),
        (false, n) => format!("{n} of {}", view.total),
    };
    let bar = SearchBar {
        input: &app.browser.search,
        typing: app.browser.typing && app.loading.is_none(),
        placeholder: "title, prompt, path, branch, model, agent, id",
        count,
        nothing_found: view.shown == 0,
        focus: ClickAction::BrowserSearch,
        clear: ClickAction::BrowserClearSearch,
    };
    draw_search_bar(f, &mut app.hit_map, search, bar);
    app.hit_map.browser_list = Some(list);

    if view.rows.is_empty() {
        draw_nothing_listed(f, app, list, &query);
        return;
    }
    let columns = Columns::for_width(list.width, listing.grouped);
    f.render_widget(columns.header(), header);

    let selected = app.browser_selected();
    let sessions = app.library.sessions();
    let spec = ListSpec {
        area: list,
        len: view.rows.len(),
        selected,
        focused: true,
        row_height: 1,
    };
    draw_list(f, &mut app.browser.state, spec, |row| {
        let on = row == selected;
        match view.rows[row] {
            BrowserRow::Group(g) => group_row(&view.groups[g], &query, list.width, on).into(),
            BrowserRow::Session(i) => columns.session(&sessions[i], &query, on).into(),
        }
    });
}

fn draw_nothing_listed(f: &mut Frame, app: &App, area: Rect, query: &Query) {
    let listing = &app.browser.listing;
    let mut ways_out: Vec<&str> = vec![""];
    if !query.is_empty() {
        ways_out.push(if app.browser.typing {
            "[ctrl-u] clear the search"
        } else {
            "[esc] clear the search"
        });
    }
    if listing.project.is_some() {
        ways_out.push("[a] search everything");
    }
    if listing.agent.is_some() {
        ways_out.push("[f] another agent");
    }
    if !listing.hidden {
        ways_out.push("[t] include subagents and empty sessions");
    }
    let lines = if app.library.is_scanning() && app.library.sessions().is_empty() {
        message("Looking for sessions…", &[])
    } else if app.library.sessions().is_empty() {
        message(
            "No agent has left any sessions on this machine yet.",
            &["Claude Code, Codex, Gemini CLI, Antigravity and OpenCode are recognised."],
        )
    } else {
        message("No session matches.", &ways_out)
    };
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

/// Which columns fit, decided once per frame.
struct Columns {
    width: u16,
    indent: &'static str,
    requests: bool,
    gauge: usize,
}

impl Columns {
    const AGE: usize = 9;
    const AGENT: usize = 9;

    fn for_width(width: u16, grouped: bool) -> Self {
        Self {
            width,
            indent: if grouped { "  " } else { "" },
            requests: width >= 104,
            gauge: if width >= 74 { 6 } else { 0 },
        }
    }

    fn header(&self) -> Line<'static> {
        let style = Style::default().fg(TEXT_MUTED);
        let requests = if self.requests { "    requests" } else { "" };
        let peak = match self.gauge {
            0 => "".to_string(),
            w => format!("{:>w$}", "peak context", w = w + 9),
        };
        split_line(
            vec![Span::styled(
                format!(
                    "  {}{:<age$}{:<agent$}title",
                    self.indent,
                    "active",
                    "agent",
                    age = Self::AGE,
                    agent = Self::AGENT
                ),
                style,
            )],
            vec![Span::styled(
                format!("{requests}{:>8}{:>10}{peak} ", "tokens", "est. cost"),
                style,
            )],
            self.width,
        )
    }

    fn session(&self, s: &SessionSummary, query: &Query, selected: bool) -> Line<'static> {
        let dim = Style::default().fg(TEXT_DIM);
        let main = Style::default().fg(TEXT_MAIN);
        let mut right = Vec::new();
        match s.scan_state {
            ScanState::Pending if !has_figures(s) => {
                right.push(Span::styled("  not read yet ", dim));
            }
            ScanState::MetadataOnly => right.push(Span::styled(
                format!("  {} on disk ", format_bytes(s.size_bytes)),
                dim,
            )),
            _ if s.api_calls == 0 => right.push(Span::styled("  no requests ", dim)),
            _ => {
                if self.requests {
                    right.push(Span::styled(
                        format!("{:>12}", short_tokens(s.api_calls)),
                        dim,
                    ));
                }
                right.push(Span::styled(
                    format!("{:>8}", short_tokens(s.tokens.total())),
                    main,
                ));
                let cost = model_money(s.cost_usd, s.model.as_deref());
                right.push(Span::styled(format!("{cost:>10}"), main));
                if self.gauge > 0 {
                    right.push(Span::raw("  "));
                    right.extend(gauge(s.peak_context_tokens, s.context_limit, self.gauge));
                }
                right.push(Span::raw(" "));
            }
        }
        let mut left = vec![
            Span::styled(
                format!("{}{}", if selected { "> " } else { "  " }, self.indent),
                Style::default().fg(TEXT_TITLE),
            ),
            Span::styled(format!("{:<w$}", age(s.last_seen()), w = Self::AGE), dim),
        ];
        let agent = clip(agent_name(s.source), Self::AGENT - 1);
        let pad = " ".repeat(Self::AGENT - agent.chars().count());
        left.extend(highlighted(&agent, Self::AGENT, query, dim));
        left.push(Span::raw(pad));
        if s.is_subagent {
            left.push(Span::styled("subagent ", dim));
        }
        let room = self
            .width
            .saturating_sub(spans_width(&left) + spans_width(&right) + 1);
        let style = Style::default().fg(if selected { TEXT_TITLE } else { TEXT_MAIN });
        left.extend(highlighted(&s.title, room as usize, query, style));
        split_line(left, right, self.width)
    }
}

fn group_name(group: &SessionGroup) -> String {
    group
        .root
        .as_deref()
        .map_or_else(|| "(no directory recorded)".to_string(), display_path)
}

fn group_row(group: &SessionGroup, query: &Query, width: u16, selected: bool) -> Line<'static> {
    let figures = format!(
        "{} · {} · {} · {} ",
        count(group.sessions as u64, "session"),
        short_tokens(group.tokens),
        money(group.cost_usd),
        age(group.last_seen)
    );
    let right = vec![Span::styled(figures, Style::default().fg(TEXT_DIM))];
    let mut left = vec![Span::styled(
        match (selected, group.folded) {
            (true, true) => ">▸ ",
            (true, false) => ">▾ ",
            (false, true) => " ▸ ",
            (false, false) => " ▾ ",
        },
        Style::default().fg(TEXT_DIM),
    )];
    let room = width.saturating_sub(spans_width(&right) + 4) as usize;
    let style = Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD);
    left.extend(highlighted(&group_name(group), room, query, style));
    split_line(left, right, width)
}

// ── Preview ──────────────────────────────────────────────────────────────────

fn draw_preview(f: &mut Frame, app: &App, area: Rect) {
    let block = panel("preview", false);
    let inner = block.inner(area);
    f.render_widget(block, area);
    let inner = Rect {
        x: inner.x + 1,
        width: inner.width.saturating_sub(2),
        ..inner
    };
    let query = app.browser_query();
    let view = app.browser_view();
    match app.browser_row() {
        Some(BrowserRow::Session(i)) => {
            draw_session_preview(f, &app.library.sessions()[i], &query, inner);
        }
        Some(BrowserRow::Group(g)) => {
            let group = &view.groups[g];
            let mut lines = vec![Line::styled(
                clip(&group_name(group), inner.width as usize),
                Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
            )];
            lines.push(Line::default());
            let peak = format!("{:.0}%", group.peak_fill * 100.0);
            for (name, value) in [
                ("sessions", group.sessions.to_string()),
                ("tokens", short_tokens(group.tokens)),
                ("est. cost", money(group.cost_usd)),
                ("peak context", peak),
                ("last active", age(group.last_seen)),
            ] {
                lines.push(field(name, vec![Span::raw(value)]));
            }
            lines.push(Line::default());
            let action = if group.folded { "unfold" } else { "fold" };
            lines.extend(message("", &[&format!("[enter] {action}")]).pop());
            f.render_widget(Paragraph::new(lines), inner);
        }
        None => {}
    }
}

fn draw_session_preview(f: &mut Frame, s: &SessionSummary, query: &Query, area: Rect) {
    // Below the list there is width to spare, beside it there is height.
    if area.width >= 70 {
        let [text, figures] =
            Layout::horizontal([Constraint::Min(1), Constraint::Length(FIELD as u16 + 26)])
                .spacing(2)
                .areas(area);
        let mut lines = what_and_where(s, query, text.width as usize);
        push_prompt_and_path(&mut lines, s, query, text);
        f.render_widget(Paragraph::new(lines), text);
        f.render_widget(Paragraph::new(figure_lines(s, 26)), figures);
    } else {
        let width = area.width as usize;
        let mut lines = what_and_where(s, query, width);
        lines.extend(figure_lines(s, width.saturating_sub(FIELD)));
        push_prompt_and_path(&mut lines, s, query, area);
        f.render_widget(Paragraph::new(lines), area);
    }
}

fn what_and_where(s: &SessionSummary, query: &Query, width: usize) -> Vec<Line<'static>> {
    let main = Style::default().fg(TEXT_MAIN);
    let mut lines = Vec::new();
    let title = clip(&s.title, width * 2);
    let title_style = Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD);
    push_wrapped(&mut lines, &title, width, 2, query, title_style);

    let place = match (&s.project_root, &s.git_branch) {
        (Some(root), Some(branch)) => format!("{} · {branch}", display_path(root)),
        (Some(root), None) => display_path(root),
        (None, _) => "no directory recorded".to_string(),
    };
    lines.push(Line::from(highlighted(&place, width, query, main)));
    let mut agent = s.source.display_name().to_string();
    if let Some(model) = &s.model {
        agent = format!("{agent} · {}", model_name(model));
    }
    if s.is_subagent {
        agent += " · subagent";
    }
    lines.push(Line::from(highlighted(&agent, width, query, main)));
    if s.size_bytes > LARGE_SESSION {
        lines.push(Line::styled(
            format!("large, {}", opening_cost(s.size_bytes)),
            Style::default().fg(TEXT_TITLE),
        ));
    }
    lines
}

fn figure_lines(s: &SessionSummary, value_w: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let note = |text: &str| -> Vec<Line<'static>> {
        let rows = wrap(text, FIELD + value_w);
        rows.iter()
            .map(|r| {
                let row = text[r.start..r.end].to_string();
                Line::styled(row, Style::default().fg(TEXT_DIM))
            })
            .collect()
    };
    match s.scan_state {
        ScanState::Pending if !has_figures(s) => {
            lines.extend(note("Not read yet; figures follow shortly."));
        }
        ScanState::MetadataOnly => lines.extend(note(
            "This file could not be read, so there are no figures.",
        )),
        _ if s.api_calls == 0 => lines.extend(note("No request was made in this session.")),
        _ => push_figures(&mut lines, s, value_w),
    }
    let size = vec![Span::raw(format_bytes(s.size_bytes))];
    lines.push(field("file", size));
    lines
}

fn push_prompt_and_path(
    lines: &mut Vec<Line<'static>>,
    s: &SessionSummary,
    query: &Query,
    area: Rect,
) {
    let width = area.width as usize;
    let path = display_path(&s.path);
    let path_rows = wrap(&path, width).len().min(3);
    let prompt_room = (area.height as usize).saturating_sub(lines.len() + path_rows + 3);
    if let Some(prompt) = &s.first_prompt
        && prompt_room >= 1
    {
        lines.push(Line::default());
        lines.push(Line::styled("first prompt", Style::default().fg(TEXT_DIM)));
        let main = Style::default().fg(TEXT_MAIN);
        push_wrapped(lines, prompt, width, prompt_room, query, main);
    }
    if lines.len() + 1 + path_rows <= area.height as usize {
        lines.push(Line::default());
        let muted = Style::default().fg(TEXT_MUTED);
        push_wrapped(lines, &path, width, path_rows, query, muted);
    }
}

fn push_figures(lines: &mut Vec<Line<'static>>, s: &SessionSummary, value_w: usize) {
    let text = |s: String| vec![Span::raw(clip(&s, value_w))];
    if let Some(started) = s.started {
        let lasted = s.last_seen() - started;
        lines.push(field("started", text(local_time(started))));
        lines.push(field("lasted", text(duration(lasted))));
    }
    let mut requests = count(s.api_calls, "request");
    if s.user_prompts > 0 {
        requests += &format!(" · {}", count(s.user_prompts, "prompt"));
    }
    lines.push(field("requests", text(requests)));
    let t = &s.tokens;
    lines.push(field("tokens", text(short_tokens(t.total()))));
    lines.push(field(
        "  input",
        text(format!(
            "{} · output {}",
            short_tokens(t.input),
            short_tokens(t.output)
        )),
    ));
    lines.push(field(
        "  cache",
        vec![
            Span::raw(format!("write {} · read ", short_tokens(t.cache_write))),
            Span::styled(short_tokens(t.cache_read), Style::default().fg(CACHED)),
        ],
    ));
    lines.push(field(
        "est. cost",
        text(model_money(s.cost_usd, s.model.as_deref())),
    ));
    let mut peak = gauge(s.peak_context_tokens, s.context_limit, 8);
    if s.context_limit > 0 {
        peak.push(Span::raw(format!(" of {}", window_size(s.context_limit))));
    }
    lines.push(field("peak context", peak));
    if s.compactions > 0 {
        lines.push(field("compacted", text(count(s.compactions, "time"))));
    }
}

// ── Agent popup ──────────────────────────────────────────────────────────────

pub(super) fn draw_agent_picker(f: &mut Frame, app: &mut App, area: Rect) {
    let Some(selected) = app.browser.agent_picker else {
        return;
    };
    let choices = app.agent_choices();
    let anchor = app.hit_map.browser_list.unwrap_or(area);
    let inner = option_popup(f, app, area, anchor, "agent", choices.len());
    app.hit_map.agent_list = Some(inner);
    let spec = ListSpec {
        area: inner,
        len: choices.len(),
        selected,
        focused: true,
        row_height: 1,
    };
    let current = app.browser.listing.agent;
    draw_list(f, &mut ListState::default(), spec, |i| {
        let (agent, sessions) = choices[i];
        Line::from(vec![
            Span::styled(
                format!(" {} ", agent_key(agent)),
                Style::default().fg(KEY).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                if agent == current { "> " } else { "  " },
                Style::default().fg(TEXT_TITLE),
            ),
            Span::styled(
                format!("{:<16}", agent.map_or("All agents", |a| a.display_name())),
                Style::default().fg(TEXT_MAIN),
            ),
            Span::styled(
                format!("{:>14}", count(sessions as u64, "session")),
                Style::default().fg(TEXT_DIM),
            ),
        ])
        .into()
    });
}
