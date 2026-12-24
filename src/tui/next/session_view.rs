//! Drawing a session: a header that stays, the tabs, and the Context tab.

use super::context::{ContextView, Group, Row, Shown};
use super::history_view::life_story;
use super::home_view::padded;
use super::{Click, Tab, clip_words, history_view, issues_view, panel_with, strip, turns_view};
use crate::history::History;
use crate::model::{BlockCategory, ContextBlock, Turn, format_delta, format_tokens};
use crate::tui::app::{App, ClickAction};
use crate::tui::text::{Query, clip, clip_path, fold, sanitize};
use crate::tui::theme::BG_CANVAS;
use crate::tui::theme::{
    BORDER_DIM, CACHED, ERROR, KEY, MATCH_CURRENT, TEXT_DIM, TEXT_MAIN, TEXT_MUTED, TEXT_TITLE,
    button_spans, cat_color, meter_spans, panel, thermal,
};
use crate::tui::widgets::overlays::draw_waiting;
use crate::tui::widgets::preview::{draw_preview_text, preview_position};
use crate::tui::widgets::session::push_wrapped;
use crate::tui::widgets::{
    BorderControl, ListSpec, SearchBar, cat_label, count, draw_list, draw_search_bar, highlighted,
    index_width, message, model_money, model_name, ribbon, short_tokens, spans_width, split_line,
    window_size,
};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use std::sync::Arc;

pub fn draw_session(f: &mut Frame, app: &mut App, area: Rect) {
    if app.session.turns.is_empty() {
        draw_waiting(f, app, area, "[esc] look at recorded sessions meanwhile");
        return;
    }
    let strip_h = strip::strip_height(area.height, app.session.turns.len());
    let [strip, facts, tabs, content] = Layout::vertical([
        Constraint::Length(strip_h),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .areas(area);
    strip::draw_strip(f, app, padded(strip));
    f.render_widget(facts_line(app, padded(facts).width), padded(facts));
    draw_tabs(f, app, tabs);
    match app.next.tab {
        Tab::Context => draw_context(f, app, content),
        Tab::Turns => turns_view::draw_turns(f, app, content),
        Tab::History => history_view::draw_history(f, app, content),
        Tab::Issues => issues_view::draw_issues(f, app, content),
    }
}

// ── Header and tabs ──────────────────────────────────────────────────────────

/// The turn in one line, as many facts as fit.
fn facts_line(app: &App, width: u16) -> Line<'static> {
    let (Some(budget), Some(turn)) = (app.budget(), app.current_turn()) else {
        return Line::default();
    };
    let dim = Style::default().fg(TEXT_DIM);
    let bold = Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD);
    let history = app.history();
    let of_turn = &history.turns[app.active_turn_idx];
    let share = budget.used_pct / 100.0;
    let mut facts = vec![
        (
            format!(
                "{} of {}",
                short_tokens(budget.used_tokens as u64),
                window_size(budget.limit_tokens as u64)
            ),
            bold,
        ),
        (
            format!("{:.0}% full", budget.used_pct),
            bold.fg(thermal(share)),
        ),
    ];
    let newest = app.active_turn_idx + 1 == app.session.turns.len();
    if let Some(left) = History::turns_left(&app.session).filter(|_| newest) {
        let left = match left {
            0 => "full with the next turn".to_string(),
            1 => "full in ~1 turn".to_string(),
            n => format!("full in ~{n} turns"),
        };
        facts.push((left, bold.fg(KEY)));
    }
    if turn.index > 1 {
        let delta = format_delta(turn.delta_tokens);
        facts.push(if turn.compaction.is_some() {
            (format!("compacted, {delta}"), bold)
        } else {
            let unit = if width < 100 { "" } else { " this turn" };
            (format!("{delta}{unit}"), dim)
        });
    }
    let cached = format!("{:.0}% cached", budget.cache_hit_pct);
    facts.push(match &of_turn.loss {
        Some(loss) => (
            format!("cache lost: {}", strip::short_cause(&loss.cause)),
            Style::default().fg(ERROR),
        ),
        None => (cached, Style::default().fg(CACHED)),
    });
    let model = Some(budget.model.as_str());
    let so_far = history.cost_until(app.active_turn_idx);
    facts.push((
        if turn.index > 1 {
            let (cost, so_far) = (model_money(of_turn.cost, model), model_money(so_far, model));
            format!("{cost} est., {so_far} so far")
        } else {
            format!("{} est.", model_money(of_turn.cost, model))
        },
        dim,
    ));
    if budget.approximate {
        // Before the rest, as it qualifies the figures all around.
        facts.push(("total reported, split estimated".into(), dim));
    }
    facts.push((model_name(&budget.model).to_string(), dim));
    facts.push((count(budget.block_count as u64, "block"), dim));

    let mut spans = Vec::new();
    for (text, style) in facts {
        let mut item = vec![Span::styled(text, style)];
        if !spans.is_empty() {
            item.insert(0, Span::styled(" · ", Style::default().fg(TEXT_MUTED)));
        }
        if spans_width(&spans) + spans_width(&item) <= width {
            spans.extend(item);
        }
    }
    Line::from(spans)
}

fn draw_tabs(f: &mut Frame, app: &mut App, area: Rect) {
    let issues = app.issue_count();
    let mut spans = vec![Span::raw(" ")];
    for (tab, key) in Tab::ALL.into_iter().zip(["1", "2", "3", "4"]) {
        let label = match tab {
            Tab::Issues => format!("{} ({issues})", tab.label()),
            _ => tab.label().to_string(),
        };
        let active = app.next.tab == tab;
        let mut button = button_spans(Some(key), &label, active, false, BG_CANVAS);
        let rect = Rect {
            x: area.x + spans_width(&spans),
            width: spans_width(&button),
            ..area
        };
        if app.is_hovered(rect) {
            button = button_spans(Some(key), &label, active, true, BG_CANVAS);
        }
        if active {
            for span in &mut button {
                span.style = span.style.add_modifier(Modifier::BOLD);
            }
        }
        app.hit_map
            .push_button(rect, ClickAction::Next(Click::Tab(tab)));
        spans.extend(button);
        spans.push(Span::raw("  "));
    }
    let marked = app.hit_map.next.strip.is_some();
    let right = if marked {
        strip::marks_legend()
    } else {
        Vec::new()
    };
    f.render_widget(split_line(spans, right, area.width), area);
}

// ── Context ──────────────────────────────────────────────────────────────────

fn draw_context(f: &mut Frame, app: &mut App, area: Rect) {
    let session = Arc::clone(&app.session);
    let Some(turn) = session.turns.get(app.active_turn_idx) else {
        return;
    };
    let mut area = area;
    if area.height >= 14
        && !app.context_zoomed()
        && let Some(budget) = app.budget()
    {
        let bar = padded(Rect { height: 1, ..area });
        f.render_widget(ribbon(&budget, bar.width as usize), bar);
        area.y += 1;
        area.height -= 1;
    }
    let block = app.context_block().map(|i| &turn.blocks[i]);
    if let Some(block) = block.filter(|_| app.context_zoomed()) {
        app.hit_map.next.filter_anchor = Some(area);
        draw_block(f, app, area, block);
        return;
    }
    // Too narrow for both: Enter shows the block on its own.
    if area.width < 76 {
        draw_blocks(f, app, area, turn);
        return;
    }
    let [list, detail] =
        Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(area);
    draw_blocks(f, app, list, turn);
    match block {
        Some(block) => draw_block(f, app, detail, block),
        None => draw_group(f, app, detail, turn),
    }
}

fn draw_blocks(f: &mut Frame, app: &mut App, area: Rect, turn: &Turn) {
    let view = app.context_view();
    let searching = app.search_input_active || !app.inspector_search.is_empty();
    let filter = app.block_filter();
    let grouped = app.inspector_grouped;
    let layout = if grouped { "grouped" } else { "flat" };
    let order = if app.inspector_sort_by_size {
        "largest first"
    } else {
        "in order"
    };
    let mut controls = Vec::new();
    if !searching {
        let action = ClickAction::InspectorToggleSearch;
        controls.push(BorderControl::btn("/", "search", false, action));
    }
    controls.extend([
        BorderControl::btn("g", layout, false, ClickAction::Next(Click::Grouping)),
        BorderControl::btn("o", order, false, ClickAction::Next(Click::BlockSort)),
    ]);
    if filter.is_none() {
        let action = ClickAction::InspectorOpenFilter;
        controls.push(BorderControl::btn("f", "filter", false, action));
    }
    let title = match filter {
        Some(filter) => format!("only {}", filter.label().to_lowercase()),
        None => "in the window".to_string(),
    };
    let block = panel_with(app, area, &title, true, controls);
    let mut inner = block.inner(area);
    f.render_widget(block, area);
    if searching {
        let bar = Rect { height: 1, ..inner };
        draw_search(f, app, bar, &view);
        inner.y += 1;
        inner.height = inner.height.saturating_sub(1);
    }
    app.hit_map.next.list = Some(inner);
    app.hit_map.next.filter_anchor = Some(inner);
    if view.rows.is_empty() {
        let lines = if app.inspector_search.is_empty() {
            message(
                "No blocks of this kind in this turn.",
                &["[esc] all blocks"],
            )
        } else {
            message("No blocks match this search.", &["[esc] clear it"])
        };
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        return;
    }

    let query = app.search_query();
    let selected = app.context_row();
    let spec = ListSpec {
        area: inner,
        len: view.rows.len(),
        selected,
        focused: true,
        row_height: 1,
    };
    let total = turn.total_tokens.max(1);
    let index_w = index_width(turn);
    draw_list(f, &mut app.next.context.state, spec, |i| {
        let on = i == selected;
        match view.rows[i] {
            Row::Group(g) => group_line(&view.groups[g], total, inner.width, on).into(),
            Row::More(g) => more_line(&view, turn, g, total, inner.width, on).into(),
            Row::Boundary => boundary_line(inner.width as usize).into(),
            Row::Block(row) => {
                let block = &turn.blocks[view.blocks.rows[row].block];
                let remark = view.remarks.get(&block.index).map(String::as_str);
                let mut left = vec![Span::styled(
                    if on { " > " } else { "   " },
                    Style::default().fg(TEXT_TITLE),
                )];
                if grouped {
                    // Deeper below a server than below a category.
                    let above = view.rows[..i].iter().rev().find_map(|r| match r {
                        Row::Group(g) => Some(&view.groups[*g].key),
                        _ => None,
                    });
                    let depth = 1 + usize::from(above.is_some_and(|k| k.1.is_some()));
                    left.push(Span::raw("  ".repeat(depth)));
                } else {
                    let index = format!("#{:<index_w$}", block.index + 1);
                    left.push(Span::styled(index, Style::default().fg(TEXT_MUTED)));
                    let color = cat_color(block.category);
                    left.push(Span::styled("■ ", Style::default().fg(color)));
                }
                block_line(left, block, remark, &query, inner.width).into()
            }
        }
    });
}

fn draw_search(f: &mut Frame, app: &mut App, area: Rect, view: &ContextView) {
    let (blocks, hits) = (view.blocks.rows.len(), view.blocks.total_hits);
    let found = match (blocks, hits) {
        _ if app.search_query().is_empty() => String::new(),
        (0, _) => "no matches".to_string(),
        (n, 0) => format!("{} by name", count(n as u64, "block")),
        (n, hits) if area.width >= 52 => {
            let matches = if hits == 1 { "match" } else { "matches" };
            format!("{hits} {matches} in {}", count(n as u64, "block"))
        }
        (_, 1) => "1 match".to_string(),
        (_, hits) => format!("{hits} matches"),
    };
    let bar = SearchBar {
        input: &app.inspector_search,
        typing: app.search_input_active && app.loading.is_none(),
        placeholder: "name, tool, path, content",
        count: found,
        nothing_found: blocks == 0,
        focus: ClickAction::InspectorToggleSearch,
        clear: ClickAction::InspectorClearSearch,
    };
    draw_search_bar(f, &mut app.hit_map, area, bar);
}

pub fn share(tokens: usize, total: usize) -> String {
    match tokens as f64 / total.max(1) as f64 * 100.0 {
        p if p > 0.0 && p < 0.5 => "<1%".to_string(),
        p => format!("{p:.0}%"),
    }
}

fn group_line(group: &Group, total: usize, width: u16, selected: bool) -> Line<'static> {
    let dim = Style::default().fg(TEXT_DIM);
    let title = if group.tokens > 0 {
        Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD)
    } else {
        dim
    };
    let mark = if group.shown == Shown::Nothing {
        "▸ "
    } else {
        "▾ "
    };
    let color = if selected { TEXT_TITLE } else { TEXT_DIM };
    let is_server = group.key.1.is_some();
    let mut left = vec![
        Span::raw(if is_server { "   " } else { " " }),
        Span::styled(mark, Style::default().fg(color)),
    ];
    if !is_server {
        let swatch = Style::default().fg(cat_color(group.key.0));
        left.push(Span::styled("■ ", swatch));
    }
    let right = if group.tokens == 0 {
        vec![Span::styled("size unknown ", dim)]
    } else {
        let mut right = Vec::new();
        if width >= 50 && !is_server {
            let ratio = group.tokens as f64 / total.max(1) as f64;
            right = meter_spans(ratio, 10, cat_color(group.key.0));
        }
        right.extend([
            Span::styled(format!("{:>8}", format_tokens(group.tokens)), title),
            Span::styled(format!("{:>5} ", share(group.tokens, total)), dim),
        ]);
        right
    };
    let members = group.members.len();
    let what = match group.used {
        Some(used) => format!("  {used} of {members} used"),
        None => format!("  {members}"),
    };
    let room = width.saturating_sub(spans_width(&left) + spans_width(&right) + 1) as usize;
    let name = clip(group.name(), room);
    let fits = name.chars().count() + what.len() <= room;
    left.push(Span::styled(name, title));
    if fits {
        left.push(Span::styled(what, dim));
    }
    split_line(left, right, width)
}

/// What a group holds besides its largest blocks.
fn more_line(
    view: &ContextView,
    turn: &Turn,
    group: usize,
    total: usize,
    width: u16,
    selected: bool,
) -> Line<'static> {
    let members = view.groups[group].members.clone();
    let shown = |i: &usize| view.rows.contains(&Row::Block(*i));
    let hidden: Vec<usize> = members.filter(|i| !shown(i)).collect();
    let tokens: usize = (hidden.iter())
        .map(|i| turn.blocks[view.blocks.rows[*i].block].tokens)
        .sum();
    let dim = Style::default().fg(TEXT_DIM);
    let left = vec![
        Span::styled(
            if selected { " > " } else { "   " },
            Style::default().fg(TEXT_TITLE),
        ),
        Span::styled(format!("  … {} smaller ones", hidden.len()), dim),
    ];
    let right = vec![
        Span::styled(format!("{:>7}", format_tokens(tokens)), dim),
        Span::styled(
            format!("{:>5} ", share(tokens, total)),
            Style::default().fg(TEXT_MUTED),
        ),
    ];
    split_line(left, right, width)
}

fn block_line(
    mut left: Vec<Span<'static>>,
    block: &ContextBlock,
    remark: Option<&str>,
    query: &Query,
    width: u16,
) -> Line<'static> {
    let mut right = Vec::new();
    if let Some(remark) = remark.filter(|_| width >= 40) {
        let color = if block.is_error { ERROR } else { TEXT_DIM };
        right.push(Span::styled(
            format!("  {remark}"),
            Style::default().fg(color),
        ));
    }
    right.push(Span::styled(
        format!("{:>7}", format_tokens(block.tokens)),
        Style::default().fg(TEXT_MAIN),
    ));
    right.push(Span::styled(
        if block.cached { " ▌" } else { "  " },
        Style::default().fg(CACHED),
    ));
    let room = width.saturating_sub(spans_width(&left) + spans_width(&right) + 1) as usize;
    let style = Style::default().fg(if block.is_error { ERROR } else { TEXT_MAIN });
    let whole = describe(block);
    let label = clip_words(&whole, room);
    let hidden = !query.is_empty() && query.find(&fold(&label)).is_empty();
    let label = if hidden { &whole } else { &label };
    left.extend(highlighted(label, room, query, style));
    split_line(left, right, width)
}

/// A block's label, and how its content starts if the label alone hardly tells blocks apart.
pub fn describe(block: &ContextBlock) -> String {
    const TELLING: usize = 16;
    let label = block.label.trim();
    if block.content.is_empty() && label.ends_with(':') {
        return format!("{label} not recorded");
    }
    if let Some(command) = command_after_cd(block) {
        let tool = block.tool_name.as_deref().unwrap_or("call");
        return format!("call: {tool} {command}");
    }
    if let Some((tool, command)) = label.split_once(": ")
        && block.category == BlockCategory::ToolResult
        && let Some(command) = after_cd(command)
    {
        return format!("{tool}: {command}");
    }
    if label.chars().count() >= TELLING || block.file_path.is_some() {
        return label.to_string();
    }
    let start: String = block.content.trim_start().chars().take(200).collect();
    let start = sanitize(&start);
    // Codex puts a status and the run time before what a command printed.
    let printed = start.split_once("\nOutput:\n").map(|(_, rest)| rest);
    let mut lines = printed
        .into_iter()
        .chain([start.as_ref()])
        .flat_map(str::lines);
    match lines.find(|l| l.contains(char::is_alphanumeric)) {
        Some(line) => format!("{label} · {}", line.trim()),
        None => label.to_string(),
    }
}

fn command_after_cd(block: &ContextBlock) -> Option<String> {
    if block.category != BlockCategory::ToolCall || !block.content.contains("\"cd ") {
        return None;
    }
    let input: serde_json::Value = serde_json::from_str(&block.content).ok()?;
    after_cd(input.get("command")?.as_str()?).map(String::from)
}

/// What a command does after changing the directory: many start with that, and all of those
/// would look the same.
fn after_cd(command: &str) -> Option<&str> {
    let (_, rest) = command.strip_prefix("cd ")?.split_once([';', '&', '\n'])?;
    let rest = rest.trim_start_matches(['&', ';', ' ', '\n']);
    rest.lines().next().filter(|l| !l.is_empty())
}

/// A label for where the category is shown already.
pub fn without_category(category: BlockCategory, label: &str) -> &str {
    if category == BlockCategory::Unitemised {
        return label.strip_prefix("not itemised ").unwrap_or(label);
    }
    let names: &[&str] = match category {
        BlockCategory::System => &["system: "],
        BlockCategory::User => &["user: "],
        BlockCategory::Assistant => &["assistant: "],
        BlockCategory::Thinking => &["thinking: ", "reasoning: ", "thought: "],
        BlockCategory::ToolCall => &["call: "],
        BlockCategory::ToolDefs => &["schema: ", "tool: "],
        _ => &[],
    };
    let rest = names.iter().find_map(|n| label.strip_prefix(n));
    rest.filter(|r| !r.trim().is_empty()).unwrap_or(label)
}

fn boundary_line(width: usize) -> Line<'static> {
    let rule = Style::default().fg(BORDER_DIM);
    let label = " cached above · new below ";
    Line::from(vec![
        Span::styled("────", rule),
        Span::styled(label, Style::default().fg(CACHED)),
        Span::styled(
            "─".repeat(width.saturating_sub(4 + label.chars().count())),
            rule,
        ),
    ])
}

fn draw_block(f: &mut Frame, app: &mut App, area: Rect, block: &ContextBlock) {
    let title = format!("block #{}", block.index + 1);
    // Two borders, two blanks, one line of what the block is, maybe one of its path.
    let width = area.width.saturating_sub(4) as usize;
    let about = about_block(app, block, width);
    let text = Rect {
        x: area.x + 2,
        y: area.y + 2 + about.len() as u16,
        width: width as u16,
        height: area.height.saturating_sub(3 + about.len() as u16),
    };
    let position = preview_position(app, text, block.index);
    let controls = vec![
        BorderControl::text(position),
        BorderControl::btn("y", "copy", false, ClickAction::Next(Click::Copy)),
        BorderControl::btn("e", "edit", false, ClickAction::InspectorEdit),
        BorderControl::btn("x", "remove", false, ClickAction::InspectorRemove),
    ];
    let mut frame = panel_with(app, area, &title, false, controls);
    let hits = app.preview_hits(block.index).len();
    if hits > 0 {
        let at = app.preview_match.min(hits - 1) + 1;
        frame = frame.title_bottom(Line::styled(
            format!(" match {at} of {hits} "),
            Style::default().fg(MATCH_CURRENT),
        ));
    }
    if let (Some(edits), Some(target)) = (&app.proxy_edits, &block.live_target)
        && edits.has_override(target)
    {
        let note = Line::from(" replaced in future requests ");
        frame = frame.title_bottom(note.right_aligned());
    }
    f.render_widget(frame, area);
    let head = Rect {
        y: area.y + 1,
        height: about.len() as u16,
        ..text
    };
    f.render_widget(Paragraph::new(about), head);
    draw_preview_text(f, app, text, block.index);
}

/// What a block is, before its content.
fn about_block(app: &App, block: &ContextBlock, width: usize) -> Vec<Line<'static>> {
    let dim = Style::default().fg(TEXT_DIM);
    let mut facts = vec![
        (
            cat_label(block.category).to_string(),
            Style::default().fg(cat_color(block.category)),
        ),
        (
            count(block.tokens as u64, "token"),
            Style::default().fg(TEXT_TITLE),
        ),
        if block.cached {
            ("cached".into(), Style::default().fg(CACHED))
        } else {
            ("not cached".into(), dim)
        },
    ];
    if block.is_inferred() {
        facts.push(("inferred, not in the transcript".into(), dim));
    }
    if let Some(remark) = app.context_view().remarks.get(&block.index) {
        facts.push((remark.clone(), dim));
    }
    let mut spans: Vec<Span> = Vec::new();
    for (text, style) in facts {
        let mut item = vec![Span::styled(text, style)];
        if !spans.is_empty() {
            item.insert(0, Span::styled(" · ", Style::default().fg(TEXT_MUTED)));
        }
        if (spans_width(&spans) + spans_width(&item)) as usize <= width {
            spans.extend(item);
        }
    }
    let mut lines = vec![Line::from(spans)];
    let history = app.history();
    if let Some(life) = history.life_of(app.active_turn_idx, block.index)
        && app.session.turns.len() > 1
    {
        let story = life_story(&app.session, life);
        let cost = model_money(life.cost, Some(&app.session.model));
        let story = format!("{story} {cost} est.");
        lines.push(Line::styled(clip_words(&story, width), dim));
    }
    if let Some(path) = &block.file_path {
        lines.push(Line::styled(clip_path(path, width), dim));
    } else if block.category != BlockCategory::Unitemised {
        lines.push(Line::styled(clip_words(&block.label, width), dim));
    }
    lines
}

fn draw_group(f: &mut Frame, app: &App, area: Rect, turn: &Turn) {
    let view = app.context_view();
    let group = match view.rows.get(app.context_row()) {
        Some(Row::Group(g)) => &view.groups[*g],
        _ => {
            f.render_widget(panel("", false), area);
            return;
        }
    };
    let title = group.name().to_lowercase();
    let frame = panel(&title, false);
    let inner = padded(frame.inner(area));
    f.render_widget(frame, area);
    let dim = Style::default().fg(TEXT_DIM);
    let members = group.members.len();
    let one = if group.used.is_some() {
        "tool"
    } else {
        "block"
    };
    let cached = group.cached as f64 / group.tokens.max(1) as f64 * 100.0;
    let mut lines = vec![
        Line::from(vec![
            Span::styled(
                format!("{} tokens", format_tokens(group.tokens)),
                Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" · {} of this turn", share(group.tokens, turn.total_tokens)),
                dim,
            ),
        ]),
        Line::from(vec![
            Span::styled(format!("{} · ", count(members as u64, one)), dim),
            Span::styled(format!("{cached:.0}% cached"), Style::default().fg(CACHED)),
        ]),
    ];
    if let Some(used) = group.used {
        lines.push(Line::styled(
            format!("{used} called in this session, {} never", members - used),
            dim,
        ));
    }
    lines.push(Line::default());
    let turns = app.session.turns.len();
    if turns > 1 && group.key.1.is_none() && group.tokens > 0 && inner.height >= 14 {
        let values: Vec<usize> = (app.timeline().iter())
            .map(|r| {
                let of = |(c, n): &(BlockCategory, usize)| (*c == group.key.0).then_some(*n);
                r.category_tokens.iter().find_map(of).unwrap_or(0)
            })
            .collect();
        let peak = values.iter().copied().max().unwrap_or(0);
        lines.push(Line::styled(
            format!("over the session, {} at most", format_tokens(peak)),
            dim,
        ));
        let chart = Rect {
            y: inner.y + lines.len() as u16,
            height: 3,
            ..inner
        };
        strip::draw_series(f, chart, &values, group.key.0, app.active_turn_idx);
        lines.extend(std::iter::repeat_n(Line::default(), 4));
        // Text is drawn around the chart, not over it.
        let above = lines.len() - 4;
        f.render_widget(
            Paragraph::new(lines[..above].to_vec()),
            Rect {
                height: above as u16,
                ..inner
            },
        );
        let below = Rect {
            y: inner.y + lines.len() as u16,
            height: inner.height - lines.len() as u16,
            ..inner
        };
        return draw_members(f, app, below, turn, &view, group, Vec::new());
    }
    draw_members(f, app, inner, turn, &view, group, lines);
}

/// The blocks of a group, or the content of its only one, below `lines`.
fn draw_members(
    f: &mut Frame,
    app: &App,
    inner: Rect,
    turn: &Turn,
    view: &ContextView,
    group: &Group,
    mut lines: Vec<Line<'static>>,
) {
    let dim = Style::default().fg(TEXT_DIM);
    let members = group.members.len();
    if group.tokens == 0 {
        let why = match group.key.0 {
            BlockCategory::Thinking => {
                "The content is encrypted or was not recorded, so its size is unknown. What the \
                 API counted for it is under \"not itemised\"."
            }
            _ => "Nothing was recorded that could be counted.",
        };
        let (width, rows) = (inner.width as usize, inner.height as usize);
        push_wrapped(&mut lines, why, width, rows, &Query::default(), dim);
        f.render_widget(Paragraph::new(lines), inner);
        return;
    }
    if members == 1 {
        // Nothing to compare, so show what it is.
        let only = &turn.blocks[view.blocks.rows[group.members.start].block];
        let text = app.preview_text(only.index);
        let (width, rows) = (inner.width as usize, inner.height as usize);
        let room = rows.saturating_sub(lines.len());
        // No more than can be seen: the content may be megabytes.
        let end = text.char_indices().nth(width * room + 1);
        let start = &text[..end.map_or(text.len(), |(at, _)| at)];
        let main = Style::default().fg(TEXT_MAIN);
        push_wrapped(&mut lines, start, width, room, &Query::default(), main);
        f.render_widget(Paragraph::new(lines), inner);
        return;
    }
    lines.push(Line::styled("largest", dim));
    let mut largest: Vec<&ContextBlock> = (view.blocks.rows[group.members.clone()].iter())
        .map(|r| &turn.blocks[r.block])
        .collect();
    largest.sort_by_key(|b| std::cmp::Reverse(b.tokens));
    let room = (inner.height as usize).saturating_sub(lines.len() + 2);
    let shown = largest.len().min(room);
    for block in &largest[..shown] {
        let label_w = (inner.width as usize).saturating_sub(9);
        lines.push(Line::from(vec![
            Span::styled(
                format!("{:>7}  ", format_tokens(block.tokens)),
                Style::default().fg(TEXT_MAIN),
            ),
            Span::styled(
                clip_words(without_category(block.category, &describe(block)), label_w),
                Style::default().fg(TEXT_DIM),
            ),
        ]));
    }
    if largest.len() > shown {
        let more = format!("{:>7}  and {} more", "", largest.len() - shown);
        lines.push(Line::styled(more, Style::default().fg(TEXT_MUTED)));
    }
    f.render_widget(Paragraph::new(lines), inner);
}
