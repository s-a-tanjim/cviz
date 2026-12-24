use crate::analysis::{BudgetStats, LintReport, Severity, TimelineRow, build_waffle_grid};
use crate::model::{Turn, format_delta, format_tokens};
use crate::tui::app::{App, ClickAction, OverviewFocus};
use crate::tui::text::clip;
use crate::tui::theme::{
    CACHED, ERROR, TEXT_DIM, TEXT_MAIN, TEXT_MUTED, TEXT_TITLE, cat_color, meter_spans, thermal,
};
use crate::tui::widgets::growth::draw_dual_braille_panel;
use crate::tui::widgets::{
    BorderControl, ListSpec, cat_label, count, draw_list, index_width, model_name, money,
    note_approximate, panel_with_controls, ribbon, ribbon_legend, short_tokens, window_size,
};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use std::sync::Arc;

/// View 1: the window's contents, its history, and what stands out.
pub(super) fn draw_overview(f: &mut Frame, app: &mut App, area: Rect) {
    let session = Arc::clone(&app.session);
    let (Some(turn), Some(budget)) = (session.turns.get(app.active_turn_idx), app.budget()) else {
        return;
    };
    let lint = app.lint_report();
    let timeline = app.timeline();

    let top_h = (area.height * 42 / 100).clamp(9, 15);
    let vsplit = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(top_h), Constraint::Min(4)])
        .split(area);
    draw_context_panel(f, app, vsplit[0], &budget, turn, &timeline);

    let bot_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(46), Constraint::Percentage(54)])
        .split(vsplit[1]);
    let left_split = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(62), Constraint::Percentage(38)])
        .split(bot_cols[0]);

    if bot_cols[0].height >= 9 {
        draw_overview_categories_box(f, app, left_split[0], &budget);
        draw_overview_health_box(f, app, left_split[1], lint.as_deref());
    } else if app.overview_focus == OverviewFocus::Health {
        // Room for one of the two; `p` switches.
        draw_overview_health_box(f, app, bot_cols[0], lint.as_deref());
    } else {
        draw_overview_categories_box(f, app, bot_cols[0], &budget);
    }
    draw_overview_blocks_box(f, app, bot_cols[1], turn);
}

fn draw_context_panel(
    f: &mut Frame,
    app: &mut App,
    area: Rect,
    budget: &BudgetStats,
    turn: &Turn,
    timeline: &[TimelineRow],
) {
    let figure = format!(
        "{} of {} · {:.1}%",
        short_tokens(budget.used_tokens as u64),
        window_size(budget.limit_tokens as u64),
        budget.used_pct
    );
    let title = format!(
        "context  {}",
        clip(
            app.session_title(),
            (area.width as usize).saturating_sub(48)
        )
    );
    let block = panel_with_controls(app, area, &title, false, vec![BorderControl::text(figure)]);
    let block = note_approximate(block, budget.approximate, area.width);
    let inner = block.inner(area);
    f.render_widget(block, area);

    let [ribbon_area, legend, body] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .areas(Rect {
        x: inner.x + 1,
        width: inner.width.saturating_sub(2),
        ..inner
    });
    f.render_widget(ribbon(budget, ribbon_area.width as usize), ribbon_area);
    f.render_widget(Line::from(ribbon_legend(budget, legend.width)), legend);

    let meter_w = (body.width * 38 / 100).clamp(30, 46);
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Min(14),
            Constraint::Length(2),
            Constraint::Length(meter_w),
        ])
        .split(body);
    draw_dual_braille_panel(f, app, cols[0]);
    draw_meters(f, cols[2], budget, turn, timeline.get(app.active_turn_idx));
}

fn draw_meters(
    f: &mut Frame,
    area: Rect,
    budget: &BudgetStats,
    turn: &Turn,
    row: Option<&TimelineRow>,
) {
    const NAME: usize = 11;
    let dim = Style::default().fg(TEXT_DIM);
    let text_w = (area.width as usize).saturating_sub(NAME);
    let bar_w = text_w.saturating_sub(12).clamp(6, 24);
    let share = |tokens: usize, of: usize| tokens as f64 / of.max(1) as f64;
    let meter = |name: &str, ratio: f64, tokens: usize, color: Color| {
        let mut spans = vec![
            Span::styled(format!("{name:<NAME$}"), dim),
            Span::styled(
                format!("{:>3.0}% ", ratio * 100.0),
                Style::default().fg(TEXT_TITLE),
            ),
        ];
        spans.extend(meter_spans(ratio, bar_w, color));
        spans.push(Span::styled(
            format!("{:>7}", short_tokens(tokens as u64)),
            Style::default().fg(TEXT_MAIN),
        ));
        Line::from(spans)
    };
    let text = |name: &str, value: String, style: Style| {
        Line::from(vec![
            Span::styled(format!("{name:<NAME$}"), dim),
            Span::styled(clip(&value, text_w), style),
        ])
    };
    let main = Style::default().fg(TEXT_MAIN);

    let used = share(budget.used_tokens, budget.limit_tokens);
    // Shares of what is in the window, unlike the first meter.
    let cached = share(budget.cache_hit_tokens, budget.used_tokens);
    let fresh = share(budget.uncached_tokens, budget.used_tokens);
    let mut lines = vec![
        meter("used", used, budget.used_tokens, thermal(used)),
        meter("  cached", cached, budget.cache_hit_tokens, CACHED),
        meter("  new", fresh, budget.uncached_tokens, TEXT_DIM),
    ];
    let event = match (&turn.compaction, row.and_then(|r| r.cache_buster.as_ref())) {
        (Some(c), _) => Some(text(
            "compacted",
            format!("{} freed", short_tokens(c.tokens_freed as u64)),
            main,
        )),
        (None, Some(cause)) => Some(text(
            "cache lost",
            cause.clone(),
            Style::default().fg(ERROR),
        )),
        (None, None) => None,
    };
    lines.extend(event);
    lines.push(text(
        "this turn",
        format!(
            "{} tokens · {} est.",
            format_delta(turn.delta_tokens),
            money(budget.estimated_cost_usd)
        ),
        main,
    ));
    lines.push(text("model", model_name(&budget.model).to_string(), main));
    lines.push(text(
        "contents",
        format!(
            "{} · {}",
            count(budget.block_count as u64, "block"),
            format_args!("{:.1} chars/token", budget.chars_per_token)
        ),
        main,
    ));
    f.render_widget(Paragraph::new(lines), area);
}

fn draw_overview_categories_box(f: &mut Frame, app: &mut App, area: Rect, budget: &BudgetStats) {
    let focused = app.overview_focus == OverviewFocus::Categories;
    let controls = vec![BorderControl::btn(
        "w",
        "waffle",
        app.overview_show_waffle,
        ClickAction::OverviewToggleWaffle,
    )];
    let block = panel_with_controls(app, area, "categories", focused, controls);
    let inner = block.inner(area);
    f.render_widget(block, area);

    if inner.height == 0 || inner.width < 10 {
        return;
    }

    let show_waffle = app.overview_show_waffle && inner.height >= 9 && inner.width >= 30;
    let list_area = if show_waffle {
        let split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(5), Constraint::Min(3)])
            .split(inner);

        // Compact 25x4 waffle: 100 cells, 1% each
        let cols = if split[0].width >= 52 { 25 } else { 20 };
        let cells = build_waffle_grid(budget, cols * 4);
        let mut w_lines = Vec::with_capacity(5);
        for r in 0..4 {
            let mut spans = vec![Span::raw(" ")];
            for c in 0..cols {
                match cells[r * cols + c] {
                    Some(cat) => {
                        spans.push(Span::styled("■ ", Style::default().fg(cat_color(cat))))
                    }
                    None => spans.push(Span::styled("· ", Style::default().fg(TEXT_MUTED))),
                }
            }
            w_lines.push(Line::from(spans));
        }
        w_lines.push(Line::from(Span::styled(
            format!(
                " one cell is {} tokens",
                short_tokens((budget.limit_tokens / (cols * 4)) as u64)
            ),
            Style::default().fg(TEXT_MUTED),
        )));
        f.render_widget(Paragraph::new(w_lines), split[0]);
        split[1]
    } else {
        inner
    };

    app.hit_map.overview_cat_list = Some(list_area);

    let bar_w = (list_area.width as usize).saturating_sub(40).clamp(5, 18);
    let list = ListSpec {
        area: list_area,
        len: budget.categories.len() + 1,
        selected: app.overview_cat_selected,
        focused,
        row_height: 1,
    };
    draw_list(f, &mut app.overview_cat_state, list, |i| {
        let Some(c) = budget.categories.get(i) else {
            // Free space summary row below the (selectable) categories
            return Line::from(vec![
                Span::styled(" · ", Style::default().fg(TEXT_MUTED)),
                Span::styled(format!("{:<12} ", "Free"), Style::default().fg(TEXT_DIM)),
                Span::styled(
                    format!("{:>6} ", format_tokens(budget.free_tokens)),
                    Style::default().fg(TEXT_DIM),
                ),
                Span::styled(
                    format!(
                        "{:>4.1}% ",
                        (budget.free_tokens as f64 / budget.limit_tokens.max(1) as f64) * 100.0
                    ),
                    Style::default().fg(TEXT_DIM),
                ),
            ])
            .into();
        };
        let mut spans = vec![
            Span::styled(" ■ ", Style::default().fg(cat_color(c.category))),
            Span::styled(
                format!("{:<12} ", cat_label(c.category)),
                Style::default().fg(TEXT_MAIN),
            ),
            Span::styled(
                format!("{:>6} ", format_tokens(c.tokens)),
                Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{:>4.1}% ", c.pct_of_limit),
                Style::default().fg(TEXT_DIM),
            ),
        ];
        spans.extend(meter_spans(
            c.pct_of_used / 100.0,
            bar_w,
            cat_color(c.category),
        ));
        spans.push(Span::styled(
            format!(" {:>5}", format!("x{}", c.block_count)),
            Style::default().fg(TEXT_MUTED),
        ));
        Line::from(spans).into()
    });
}

fn draw_overview_health_box(f: &mut Frame, app: &mut App, area: Rect, lint: Option<&LintReport>) {
    let focused = app.overview_focus == OverviewFocus::Health;
    let figure = lint.filter(|r| r.total_reclaimable_tokens > 0).map(|r| {
        let tokens = short_tokens(r.total_reclaimable_tokens as u64);
        BorderControl::text(format!("~{tokens} reclaimable"))
    });
    let controls = figure.into_iter().collect();
    let block = panel_with_controls(app, area, "health", focused, controls);
    let inner = block.inner(area);
    f.render_widget(block, area);

    app.hit_map.overview_health_list = Some(inner);

    let Some(rep) = lint else {
        return;
    };
    if rep.findings.is_empty() {
        f.render_widget(
            Line::styled(
                " Nothing wasteful found in this turn.",
                Style::default().fg(TEXT_DIM),
            ),
            inner,
        );
        return;
    }
    let list = ListSpec {
        area: inner,
        len: rep.findings.len(),
        selected: app.overview_health_selected,
        focused,
        row_height: 1,
    };
    draw_list(f, &mut app.overview_health_state, list, |i| {
        let fnd = &rep.findings[i];
        let col = match fnd.severity {
            Severity::Error => ERROR,
            Severity::Warning => TEXT_TITLE,
            Severity::Info => TEXT_DIM,
        };
        let waste = if fnd.wasted_tokens > 0 {
            format!(" ~{}", format_tokens(fnd.wasted_tokens))
        } else {
            String::new()
        };
        let title_w = (inner.width as usize).saturating_sub(10 + waste.len());
        Line::from(vec![
            Span::styled(
                format!(" {:<7} ", fnd.severity.label().to_lowercase()),
                Style::default().fg(col).add_modifier(Modifier::BOLD),
            ),
            Span::styled(clip(&fnd.title, title_w), Style::default().fg(TEXT_MAIN)),
            Span::styled(waste, Style::default().fg(TEXT_DIM)),
        ])
        .into()
    });
}

fn draw_overview_blocks_box(f: &mut Frame, app: &mut App, area: Rect, turn: &Turn) {
    let focused = app.overview_focus == OverviewFocus::HeavyHitters;
    let by_size = app.overview_heavy_sort_size;
    let controls = vec![
        BorderControl::text(turn.blocks.len().to_string()),
        BorderControl::btn(
            "o",
            if by_size { "largest first" } else { "in order" },
            by_size,
            ClickAction::OverviewToggleSort,
        ),
    ];
    let block = panel_with_controls(app, area, "blocks", focused, controls);
    let inner = block.inner(area);
    f.render_widget(block, area);

    if inner.height < 2 || inner.width < 16 {
        return;
    }

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(1)])
        .split(inner);

    let index_w = index_width(turn);
    // Names need the room more than shares do, and the category's colour is legend enough.
    let wide = inner.width >= 60;
    let columns = if wide { "share   category     " } else { "  " };
    let header = format!("  {:index_w$} {:>6}  {columns}block", "", "tokens");
    f.render_widget(
        Line::styled(header, Style::default().fg(TEXT_MUTED)),
        rows[0],
    );

    app.hit_map.overview_heavy_list = Some(rows[1]);

    let order = app.overview_order();
    let total = turn.total_tokens.max(1) as f64;
    let label_w = (rows[1].width as usize).saturating_sub(index_w + if wide { 31 } else { 13 });

    let list = ListSpec {
        area: rows[1],
        len: order.len(),
        selected: app.overview_heavy_selected,
        focused,
        row_height: 1,
    };
    draw_list(f, &mut app.overview_heavy_state, list, |i| {
        let b = &turn.blocks[order[i]];
        let share = format!("{:>5.1}% ", b.tokens as f64 / total * 100.0);
        let category = if wide {
            format!("{:<12} ", cat_label(b.category))
        } else {
            "■ ".to_string()
        };
        Line::from(vec![
            Span::styled(
                format!(" #{:<index_w$}", b.index + 1),
                Style::default().fg(TEXT_MUTED),
            ),
            Span::styled(
                format!("{:>7} ", format_tokens(b.tokens)),
                Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                if wide { share } else { String::new() },
                Style::default().fg(TEXT_DIM),
            ),
            Span::styled(
                if b.cached { "▌" } else { " " },
                Style::default().fg(CACHED),
            ),
            Span::styled(category, Style::default().fg(cat_color(b.category))),
            Span::styled(
                clip(&b.label, label_w),
                Style::default().fg(if b.is_error { ERROR } else { TEXT_MAIN }),
            ),
        ])
        .into()
    });
}
