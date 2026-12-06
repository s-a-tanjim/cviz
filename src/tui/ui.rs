use crate::analysis::{DiffKind, Severity, build_waffle_grid};
use crate::cli_render::human_age;
use crate::model::{format_bytes, format_delta, format_tokens, truncate_str};
use crate::tui::app::{ActiveTab, App, ClickAction, LintDiffFocus, OverviewFocus};
use crate::tui::theme::{
    ACCENT_AMBER, ACCENT_CYAN, ACCENT_GREEN, ACCENT_KEY, ACCENT_PURPLE, ACCENT_RED, BG_ACTIVE_PILL,
    BG_BAR, BG_CANVAS, BG_HOVER, BG_PANEL, BG_SELECTED, BORDER_DIM, BORDER_FOCUS, BOX_BLOCKS,
    BOX_BUDGET, BOX_CATEGORIES, BOX_HEALTH, BrailleDirection, GradientKind, TEXT_DIM, TEXT_MAIN,
    TEXT_MUTED, TEXT_TITLE, border_btn_spans, btop_block, cat_color, gradient_meter_spans,
    pill_spans, render_braille_graph, sample_gradient, solid_meter_spans, turn_idx_to_graph_col,
};
use chrono::Utc;
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, List, ListItem, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

/// Compute total terminal cell width of a slice of `Span`s.
fn spans_width(spans: &[Span]) -> u16 {
    spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum::<usize>() as u16
}

/// Helper to assemble a right-aligned top border `Line` containing clickable buttons,
/// registering each button's exact terminal `Rect` into `app.hit_map`.
struct RightBorderBuilder {
    segments: Vec<(Vec<Span<'static>>, Option<ClickAction>)>,
}

impl RightBorderBuilder {
    fn new() -> Self {
        Self {
            segments: Vec::new(),
        }
    }

    fn text(mut self, spans: Vec<Span<'static>>) -> Self {
        self.segments.push((spans, None));
        self
    }

    fn button(
        mut self,
        key: Option<&str>,
        label: &str,
        active: bool,
        action: ClickAction,
        hovered: bool,
    ) -> Self {
        self.segments
            .push((border_btn_spans(key, label, active, hovered), Some(action)));
        self
    }

    /// Build the `Line` and register exact button hitboxes for a `Block` rendered at `block_area`.
    /// Note: Pass `hover_pass` using the precomputed positions; this helper computes positions
    /// first, then builds spans with exact hover state!
    fn finish(self, app: &mut App, block_area: Rect) -> Line<'static> {
        let mut total_w: u16 = 1; // trailing space before ╮
        for (spans, _) in &self.segments {
            total_w = total_w.saturating_add(spans_width(spans));
        }

        // Ratatui right-aligns title inside `x+1 .. x+width-1`, so title starts at `x + width - 1 - total_w`.
        let inner_right = block_area
            .x
            .saturating_add(block_area.width.saturating_sub(1));
        let start_x = inner_right
            .saturating_sub(total_w)
            .max(block_area.x.saturating_add(1));

        let mut cursor_x = start_x;
        let mut all_spans = Vec::new();
        for (spans, action_opt) in self.segments {
            let w = spans_width(&spans);
            if let Some(action) = action_opt {
                let rect = Rect {
                    x: cursor_x,
                    y: block_area.y,
                    width: w.min(inner_right.saturating_sub(cursor_x)),
                    height: 1,
                };
                app.hit_map.push_button(rect, action);
            }
            cursor_x = cursor_x.saturating_add(w);
            all_spans.extend(spans);
        }
        all_spans.push(Span::raw(" "));
        Line::from(all_spans).right_aligned()
    }
}

/// Convenience: build a right-aligned border line with exact hover highlighting AND hitbox registration.
struct BorderControl<'a> {
    key: Option<&'a str>,
    label: String,
    active: bool,
    action: Option<ClickAction>,
    raw_spans: Option<Vec<Span<'static>>>,
}

impl<'a> BorderControl<'a> {
    fn btn(
        key: Option<&'a str>,
        label: impl Into<String>,
        active: bool,
        action: ClickAction,
    ) -> Self {
        Self {
            key,
            label: label.into(),
            active,
            action: Some(action),
            raw_spans: None,
        }
    }

    fn text(spans: Vec<Span<'static>>) -> Self {
        Self {
            key: None,
            label: String::new(),
            active: false,
            action: None,
            raw_spans: Some(spans),
        }
    }

    fn sep() -> Self {
        Self::text(vec![Span::styled("─", Style::default().fg(BORDER_DIM))])
    }

    fn width(&self) -> u16 {
        if let Some(ref raw) = self.raw_spans {
            spans_width(raw)
        } else {
            let k_w = self.key.map(UnicodeWidthStr::width).unwrap_or(0);
            let l_w = UnicodeWidthStr::width(self.label.as_str());
            (2 + k_w + l_w) as u16 // "[" + key + label + "]"
        }
    }
}

fn build_right_border_controls(
    app: &mut App,
    block_area: Rect,
    controls: Vec<BorderControl<'_>>,
) -> Line<'static> {
    let total_w: u16 = 1 + controls.iter().map(|c| c.width()).sum::<u16>();
    let inner_right = block_area
        .x
        .saturating_add(block_area.width.saturating_sub(1));
    let mut cursor_x = inner_right
        .saturating_sub(total_w)
        .max(block_area.x.saturating_add(1));

    let mut builder = RightBorderBuilder::new();
    for ctrl in controls {
        let w = ctrl.width();
        let rect = Rect {
            x: cursor_x,
            y: block_area.y,
            width: w.min(inner_right.saturating_sub(cursor_x)),
            height: 1,
        };
        let hovered = ctrl.action.is_some() && app.is_hovered(rect);
        if let Some(raw) = ctrl.raw_spans {
            builder = builder.text(raw);
        } else if let Some(action) = ctrl.action {
            builder = builder.button(ctrl.key, &ctrl.label, ctrl.active, action, hovered);
        }
        cursor_x = cursor_x.saturating_add(w);
    }
    builder.finish(app, block_area)
}

pub fn draw(f: &mut Frame, app: &mut App) {
    app.hit_map.clear();
    let area = f.area();

    // Paint btop obsidian canvas background
    f.render_widget(Block::default().style(Style::default().bg(BG_CANVAS)), area);

    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // btop compact preset & command bar
            Constraint::Min(10),   // Main btop dashboard content
            Constraint::Length(1), // Bottom keyhint & status strip
        ])
        .split(area);

    draw_top_bar(f, app, outer[0]);

    if app.session.turns.is_empty() {
        draw_waiting_empty(f, app, outer[1]);
    } else {
        match app.tab {
            ActiveTab::Overview => draw_overview(f, app, outer[1]),
            ActiveTab::Tree => draw_tree(f, app, outer[1]),
            ActiveTab::Timeline => draw_timeline(f, app, outer[1]),
            ActiveTab::Inspector => draw_inspector(f, app, outer[1]),
            ActiveTab::LintDiff => draw_lint_diff(f, app, outer[1]),
        }
    }

    draw_footer(f, app, outer[2]);

    if let Some(editor) = &app.editor {
        editor.draw(f, centered_rect(90, 85, area));
    } else if app.show_session_picker {
        draw_session_picker(f, app, area);
    } else if app.show_help {
        draw_help_modal(f, app, area);
    }
}

/// Row 0: btop-style ultra-compact clickable preset & command bar.
fn draw_top_bar(f: &mut Frame, app: &mut App, area: Rect) {
    f.render_widget(Block::default().style(Style::default().bg(BG_BAR)), area);

    // 1. Left side: clickable view pills (¹overview ²tree ³timeline ⁴inspector ⁵lint·diff)
    let mut left_spans: Vec<Span<'static>> = Vec::new();
    let mut x = area.x;

    for tab in ActiveTab::ALL {
        let active = app.tab == tab;
        let label = tab.short_label();
        let key = tab.key_sup();
        let w = (2 + UnicodeWidthStr::width(key) + UnicodeWidthStr::width(label)) as u16;
        let rect = Rect {
            x,
            y: area.y,
            width: w,
            height: 1,
        };
        let hovered = app.is_hovered(rect);
        app.hit_map.push_button(rect, ClickAction::SwitchTab(tab));
        left_spans.extend(pill_spans(Some(key), label, active, hovered));
        x = x.saturating_add(w);
    }

    let left_w = x.saturating_sub(area.x);

    // 2. Right side: clickable Turn [<] T4/7 [>], Live toggle, [s]ess, [?]help, [q]
    struct TopBtn {
        key: Option<&'static str>,
        label: String,
        active: bool,
        action: Option<ClickAction>,
        custom_spans: Option<Vec<Span<'static>>>,
    }
    let mut right_items: Vec<TopBtn> = Vec::new();

    if let Some(ref live) = app.live_label {
        let state_txt = if app.auto_follow { "LIVE" } else { "PAUSE" };
        let col = if app.auto_follow {
            ACCENT_GREEN
        } else {
            ACCENT_AMBER
        };
        let label = format!("● {} {state_txt}", truncate_str(live, 14));
        right_items.push(TopBtn {
            key: None,
            label: label.clone(),
            active: app.auto_follow,
            action: Some(ClickAction::ToggleFollow),
            custom_spans: Some(vec![Span::styled(
                format!(" {label} "),
                Style::default()
                    .fg(col)
                    .bg(BG_BAR)
                    .add_modifier(Modifier::BOLD),
            )]),
        });
    }

    if !app.session.turns.is_empty() {
        right_items.push(TopBtn {
            key: None,
            label: "◀".to_string(),
            active: false,
            action: Some(ClickAction::PrevTurn),
            custom_spans: None,
        });
        let turn_lbl = format!("T{}/{}", app.active_turn_idx + 1, app.session.turn_count());
        right_items.push(TopBtn {
            key: None,
            label: turn_lbl.clone(),
            active: false,
            action: None,
            custom_spans: Some(vec![Span::styled(
                format!(" {turn_lbl} "),
                Style::default()
                    .fg(ACCENT_AMBER)
                    .bg(BG_BAR)
                    .add_modifier(Modifier::BOLD),
            )]),
        });
        right_items.push(TopBtn {
            key: None,
            label: "▶".to_string(),
            active: false,
            action: Some(ClickAction::NextTurn),
            custom_spans: None,
        });
    }

    right_items.push(TopBtn {
        key: Some("s"),
        label: "ess".to_string(),
        active: app.show_session_picker,
        action: Some(ClickAction::OpenSessions),
        custom_spans: None,
    });
    right_items.push(TopBtn {
        key: Some("?"),
        label: "help".to_string(),
        active: app.show_help,
        action: Some(ClickAction::ToggleHelp),
        custom_spans: None,
    });
    right_items.push(TopBtn {
        key: Some("q"),
        label: "".to_string(),
        active: false,
        action: Some(ClickAction::Quit),
        custom_spans: None,
    });

    let item_width = |it: &TopBtn| -> u16 {
        if let Some(ref cs) = it.custom_spans {
            spans_width(cs)
        } else {
            let k = it.key.map(UnicodeWidthStr::width).unwrap_or(0);
            (2 + k + UnicodeWidthStr::width(it.label.as_str())) as u16
        }
    };

    let right_total_w: u16 = right_items.iter().map(item_width).sum();
    let right_start_x = area
        .x
        .saturating_add(area.width)
        .saturating_sub(right_total_w);

    let mut right_spans: Vec<Span<'static>> = Vec::new();
    let mut rx = right_start_x;
    for it in right_items {
        let w = item_width(&it);
        let rect = Rect {
            x: rx,
            y: area.y,
            width: w,
            height: 1,
        };
        let hovered = it.action.is_some() && app.is_hovered(rect);
        if let Some(action) = it.action {
            app.hit_map.push_button(rect, action);
        }
        if let Some(mut cs) = it.custom_spans {
            if hovered {
                for s in &mut cs {
                    s.style = s.style.bg(BG_HOVER);
                }
            }
            right_spans.extend(cs);
        } else {
            right_spans.extend(pill_spans(it.key, &it.label, it.active, hovered));
        }
        rx = rx.saturating_add(w);
    }

    // 3. Center metadata (source badge + session title + model), clipped gracefully to remaining space
    let center_avail = right_start_x.saturating_sub(area.x.saturating_add(left_w)) as usize;
    let mut full_spans = left_spans;

    if center_avail >= 16 {
        let src = format!("[{}]", app.session.source.short_label());
        let model = truncate_str(&app.session.model, 22);
        let overhead = src.len()
            + 4
            + if center_avail > 42 {
                model.len() + 3
            } else {
                0
            };
        let title_budget = center_avail.saturating_sub(overhead).clamp(4, 34);
        let title = truncate_str(&app.session.title, title_budget);

        let mut center_spans = vec![
            Span::styled(" │ ", Style::default().fg(BORDER_DIM).bg(BG_BAR)),
            Span::styled(
                src,
                Style::default()
                    .fg(ACCENT_CYAN)
                    .bg(BG_BAR)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" ", Style::default().bg(BG_BAR)),
            Span::styled(title, Style::default().fg(TEXT_MAIN).bg(BG_BAR)),
        ];
        if center_avail > 42 {
            center_spans.push(Span::styled(
                " · ",
                Style::default().fg(TEXT_MUTED).bg(BG_BAR),
            ));
            center_spans.push(Span::styled(
                model,
                Style::default().fg(TEXT_DIM).bg(BG_BAR),
            ));
        }
        let used = spans_width(&center_spans) as usize;
        let pad = center_avail.saturating_sub(used);
        full_spans.extend(center_spans);
        if pad > 0 {
            full_spans.push(Span::styled(" ".repeat(pad), Style::default().bg(BG_BAR)));
        }
    } else if center_avail > 0 {
        full_spans.push(Span::styled(
            " ".repeat(center_avail),
            Style::default().bg(BG_BAR),
        ));
    }

    full_spans.extend(right_spans);
    f.render_widget(Paragraph::new(Line::from(full_spans)), area);
}

fn draw_waiting_empty(f: &mut Frame, app: &mut App, area: Rect) {
    let text = vec![
        Line::from(""),
        Line::from(Span::styled(
            "  Waiting for first LLM agent request...",
            Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "  Point your coding agent at the proxy endpoint to inspect every context window live:",
            Style::default().fg(TEXT_DIM),
        )),
        Line::from(""),
        Line::from(Span::styled(
            format!(
                "    ANTHROPIC_BASE_URL=http://{}   (Claude Code / Anthropic SDK)",
                app.live_label.as_deref().unwrap_or("127.0.0.1:8787")
            ),
            Style::default().fg(ACCENT_CYAN),
        )),
        Line::from(Span::styled(
            format!(
                "    OPENAI_BASE_URL=http://{}/v1    (Codex / OpenAI SDK)",
                app.live_label.as_deref().unwrap_or("127.0.0.1:8787")
            ),
            Style::default().fg(ACCENT_GREEN),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "  Or press `s` (or click [sess] above) to open the local session switcher / built-in demo.",
            Style::default().fg(ACCENT_AMBER),
        )),
    ];
    let block = btop_block(Some("●"), "live capture", BOX_BUDGET, true);
    let p = Paragraph::new(text).block(block).wrap(Wrap { trim: false });
    f.render_widget(p, area);
}

/// Tab 1: btop-style Multi-Box Telemetry Dashboard.
fn draw_overview(f: &mut Frame, app: &mut App, area: Rect) {
    let Some(budget) = app.current_budget() else {
        return;
    };
    let Some(turn) = app.current_turn().cloned() else {
        return;
    };
    let lint = app.current_lint_report();
    let timeline = app.current_timeline_rows();

    let top_h = (area.height * 38 / 100).clamp(9, 13);
    let vsplit = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(top_h), Constraint::Min(10)])
        .split(area);

    // ── Box 1 (Top Full-Width, btop CPU-box style): Context Trajectory Braille Graph + Live Meters
    draw_overview_top_context_box(f, app, vsplit[0], &budget, &turn, &timeline);

    // ── Bottom Split: Left (Categories + Health) | Right (Selectable Heavy Hitters `proc` table)
    let bot_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(46), Constraint::Percentage(54)])
        .split(vsplit[1]);

    let left_split = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(62), Constraint::Percentage(38)])
        .split(bot_cols[0]);

    draw_overview_categories_box(f, app, left_split[0], &budget);
    draw_overview_health_box(f, app, left_split[1], lint.as_ref());
    draw_overview_blocks_box(f, app, bot_cols[1], &turn);
}

fn draw_overview_top_context_box(
    f: &mut Frame,
    app: &mut App,
    area: Rect,
    budget: &crate::analysis::BudgetStats,
    turn: &crate::model::Turn,
    timeline: &[crate::analysis::TimelineRow],
) {
    let pct_col = sample_gradient(GradientKind::Thermal, budget.used_pct / 100.0);
    let right_title = build_right_border_controls(
        app,
        area,
        vec![
            BorderControl::text(vec![
                Span::styled(" ", Style::default()),
                Span::styled(
                    format!(
                        "{}/{}",
                        format_tokens(budget.used_tokens),
                        format_tokens(budget.limit_tokens)
                    ),
                    Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(" ({:.1}%)", budget.used_pct),
                    Style::default().fg(pct_col).add_modifier(Modifier::BOLD),
                ),
                Span::styled(" ", Style::default()),
            ]),
            BorderControl::sep(),
            BorderControl::text(vec![
                Span::styled(" ✦ ", Style::default().fg(ACCENT_CYAN)),
                Span::styled(
                    format!("{:.0}% cached ", budget.cache_hit_pct),
                    Style::default()
                        .fg(ACCENT_CYAN)
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            BorderControl::sep(),
            BorderControl::text(vec![Span::styled(
                format!(" ${:.4}/t ", budget.estimated_cost_usd),
                Style::default().fg(ACCENT_AMBER),
            )]),
        ],
    );

    let block = btop_block(Some("¹"), "context", BOX_BUDGET, false).title_top(right_title);
    let inner = block.inner(area);
    f.render_widget(block, area);

    if inner.height < 3 || inner.width < 20 {
        return;
    }

    let meter_w = (inner.width * 38 / 100)
        .clamp(32, 46)
        .min(inner.width.saturating_sub(14));
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Min(14),
            Constraint::Length(1),
            Constraint::Length(meter_w),
        ])
        .split(inner);

    // Left: btop Dual Braille Graph (Upper = Token Utilization, Lower = Cache Hit %)
    draw_dual_braille_panel(f, app, cols[0], timeline, turn, budget.limit_tokens);

    // Subtle vertical divider between graph and meters (just like btop CPU panel!)
    let div_lines: Vec<Line> = (0..cols[1].height)
        .map(|_| Line::from(Span::styled("│", Style::default().fg(BORDER_DIM))))
        .collect();
    f.render_widget(Paragraph::new(div_lines), cols[1]);

    // Right: btop-style Live Telemetry Meters
    let m_area = cols[2];
    let bar_w = (m_area.width as usize).saturating_sub(24).clamp(6, 20);
    let used_ratio = (budget.used_pct / 100.0).clamp(0.0, 1.0);
    let cache_ratio = (budget.cache_hit_pct / 100.0).clamp(0.0, 1.0);
    let uncached_ratio = if budget.used_tokens > 0 {
        (budget.uncached_tokens as f64 / budget.used_tokens as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let free_ratio =
        (budget.free_tokens as f64 / budget.limit_tokens.max(1) as f64).clamp(0.0, 1.0);

    let mut meter_lines: Vec<Line<'static>> = Vec::with_capacity(8);

    // Row 1: Window meter
    let mut l1 = vec![
        Span::styled(
            " Window ",
            Style::default().fg(TEXT_MAIN).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("{:>5.1}% ", budget.used_pct),
            Style::default().fg(pct_col).add_modifier(Modifier::BOLD),
        ),
    ];
    l1.extend(gradient_meter_spans(
        used_ratio,
        bar_w,
        GradientKind::Thermal,
    ));
    l1.push(Span::styled(
        format!(" {:>6}", format_tokens(budget.used_tokens)),
        Style::default().fg(TEXT_TITLE),
    ));
    meter_lines.push(Line::from(l1));

    // Row 2: Cached meter
    let mut l2 = vec![
        Span::styled(" Cached ", Style::default().fg(ACCENT_CYAN)),
        Span::styled(
            format!("{:>5.1}% ", budget.cache_hit_pct),
            Style::default()
                .fg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    l2.extend(gradient_meter_spans(
        cache_ratio,
        bar_w,
        GradientKind::Cache,
    ));
    l2.push(Span::styled(
        format!(" {:>6}", format_tokens(budget.cache_hit_tokens)),
        Style::default().fg(TEXT_MAIN),
    ));
    meter_lines.push(Line::from(l2));

    // Row 3: Uncached meter
    let mut l3 = vec![
        Span::styled(" Fresh  ", Style::default().fg(ACCENT_AMBER)),
        Span::styled(
            format!("{:>5.1}% ", uncached_ratio * 100.0),
            Style::default().fg(ACCENT_AMBER),
        ),
    ];
    l3.extend(gradient_meter_spans(
        uncached_ratio,
        bar_w,
        GradientKind::Warning,
    ));
    l3.push(Span::styled(
        format!(" {:>6}", format_tokens(budget.uncached_tokens)),
        Style::default().fg(TEXT_MAIN),
    ));
    meter_lines.push(Line::from(l3));

    // Row 4: Free headroom meter
    let mut l4 = vec![
        Span::styled(" Free   ", Style::default().fg(ACCENT_GREEN)),
        Span::styled(
            format!("{:>5.1}% ", free_ratio * 100.0),
            Style::default().fg(ACCENT_GREEN),
        ),
    ];
    l4.extend(solid_meter_spans(free_ratio, bar_w, ACCENT_GREEN));
    l4.push(Span::styled(
        format!(" {:>6}", format_tokens(budget.free_tokens)),
        Style::default().fg(TEXT_DIM),
    ));
    meter_lines.push(Line::from(l4));

    // Row 5: Stacked full-window composition bar
    let comp_w = (m_area.width as usize).saturating_sub(10).clamp(8, 34);
    let cells = build_waffle_grid(budget, comp_w);
    let mut comp_spans = vec![Span::styled(" Mix    ", Style::default().fg(TEXT_DIM))];
    for c in cells {
        match c {
            Some(cat) => comp_spans.push(Span::styled("█", Style::default().fg(cat_color(cat)))),
            None => comp_spans.push(Span::styled("·", Style::default().fg(TEXT_MUTED))),
        }
    }
    meter_lines.push(Line::from(comp_spans));

    // Row 6: Turn delta & density stats
    let delta_col = if turn.delta_tokens < 0 {
        ACCENT_GREEN
    } else if turn.delta_tokens > 20_000 {
        ACCENT_RED
    } else {
        ACCENT_AMBER
    };
    meter_lines.push(Line::from(vec![
        Span::styled(" Delta  ", Style::default().fg(TEXT_DIM)),
        Span::styled(
            format!("{:<8}", format_delta(turn.delta_tokens)),
            Style::default().fg(delta_col).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(
                "{} blk · {:.2} ch/t",
                budget.block_count, budget.chars_per_token
            ),
            Style::default().fg(TEXT_DIM),
        ),
    ]));

    // Row 7: Active event badge (compaction / cache buster / model)
    if let Some(ref comp) = turn.compaction {
        meter_lines.push(Line::from(vec![
            Span::styled(" Event  ", Style::default().fg(TEXT_DIM)),
            Span::styled(
                format!("✂ compacted (-{})", format_tokens(comp.tokens_freed)),
                Style::default()
                    .fg(ACCENT_GREEN)
                    .add_modifier(Modifier::BOLD),
            ),
        ]));
    } else if let Some(row) = timeline.get(app.active_turn_idx)
        && let Some(ref buster) = row.cache_buster
    {
        meter_lines.push(Line::from(vec![
            Span::styled(
                " Alert  ",
                Style::default().fg(ACCENT_RED).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                truncate_str(buster, m_area.width.saturating_sub(9) as usize),
                Style::default().fg(ACCENT_RED),
            ),
        ]));
    } else {
        meter_lines.push(Line::from(vec![
            Span::styled(" Model  ", Style::default().fg(TEXT_DIM)),
            Span::styled(
                truncate_str(&budget.model, m_area.width.saturating_sub(9) as usize),
                Style::default().fg(ACCENT_PURPLE),
            ),
        ]));
    }

    f.render_widget(Paragraph::new(meter_lines), m_area);
}

/// Shared btop Dual Braille Graph (used in both Overview and Timeline!).
/// Registers `app.hit_map.graph_area` so clicking anywhere scrubs to that turn!
fn draw_dual_braille_panel(
    f: &mut Frame,
    app: &mut App,
    area: Rect,
    timeline: &[crate::analysis::TimelineRow],
    turn: &crate::model::Turn,
    limit_tokens: usize,
) {
    if area.width < 8 || area.height < 3 {
        return;
    }

    app.hit_map.graph_area = Some(area);

    let w = area.width as usize;
    let total_h = area.height as usize;
    let upper_h = ((total_h.saturating_sub(1)) * 60 / 100).max(1);
    let lower_h = total_h.saturating_sub(upper_h + 1);

    let (upper_vals, lower_vals, hl_col, axis_label) = if timeline.len() > 1 {
        let lim = limit_tokens.max(1) as f64;
        let up: Vec<f64> = timeline
            .iter()
            .map(|r| (r.total_tokens as f64 / lim).clamp(0.0, 1.0))
            .collect();
        let dn: Vec<f64> = timeline
            .iter()
            .map(|r| (r.cache_hit_pct / 100.0).clamp(0.0, 1.0))
            .collect();
        let hl = turn_idx_to_graph_col(app.active_turn_idx, timeline.len(), w);
        let lbl = format!(
            "▲ usage (T1..T{}, click graph to scrub)  ▼ cache hit %",
            timeline.len()
        );
        (up, dn, hl, lbl)
    } else {
        // Single-turn snapshot: render per-block token profile + cache coverage!
        let max_b = turn
            .blocks
            .iter()
            .map(|b| b.tokens)
            .max()
            .unwrap_or(1)
            .max(1) as f64;
        let up: Vec<f64> = if turn.blocks.is_empty() {
            vec![0.0]
        } else {
            turn.blocks
                .iter()
                .map(|b| b.tokens as f64 / max_b)
                .collect()
        };
        let dn: Vec<f64> = if turn.blocks.is_empty() {
            vec![0.0]
        } else {
            turn.blocks
                .iter()
                .map(|b| if b.cached { 0.85 } else { 0.12 })
                .collect()
        };
        let lbl = format!(
            "▲ block token profile ({} blocks)  ▼ cached prefix",
            turn.blocks.len()
        );
        (up, dn, None, lbl)
    };

    let mut lines = render_braille_graph(
        &upper_vals,
        w,
        upper_h,
        BrailleDirection::Up,
        GradientKind::Thermal,
        hl_col,
    );

    // Crisp middle zero-axis line with embedded legend
    let trimmed_lbl = truncate_str(&axis_label, w.saturating_sub(4));
    let dash_rem = w.saturating_sub(UnicodeWidthStr::width(trimmed_lbl.as_str()) + 3);
    lines.push(Line::from(vec![
        Span::styled("─ ", Style::default().fg(BORDER_DIM)),
        Span::styled(trimmed_lbl, Style::default().fg(TEXT_DIM)),
        Span::styled(" ", Style::default()),
        Span::styled("─".repeat(dash_rem), Style::default().fg(BORDER_DIM)),
    ]));

    if lower_h > 0 {
        lines.extend(render_braille_graph(
            &lower_vals,
            w,
            lower_h,
            BrailleDirection::Down,
            GradientKind::Cache,
            hl_col,
        ));
    }

    f.render_widget(Paragraph::new(lines), area);
}

fn draw_overview_categories_box(
    f: &mut Frame,
    app: &mut App,
    area: Rect,
    budget: &crate::analysis::BudgetStats,
) {
    let focused = app.overview_focus == OverviewFocus::Categories;
    let right_title = build_right_border_controls(
        app,
        area,
        vec![
            BorderControl::btn(
                Some("w"),
                if app.overview_show_waffle {
                    ":waffle●"
                } else {
                    ":waffle○"
                },
                app.overview_show_waffle,
                ClickAction::OverviewToggleWaffle,
            ),
            BorderControl::sep(),
            BorderControl::text(vec![Span::styled(
                format!(" {} cats ", budget.categories.len()),
                Style::default().fg(TEXT_DIM),
            )]),
        ],
    );

    let block = btop_block(Some("²"), "categories", BOX_CATEGORIES, focused).title_top(right_title);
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

        // Compact 25x4 (100-cell = 1%/cell) btop sector waffle map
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
                " {} cells · 1 cell = {:.1}% ({})  2×click cat to filter",
                cols * 4,
                100.0 / (cols * 4) as f64,
                format_tokens(budget.limit_tokens / (cols * 4))
            ),
            Style::default().fg(TEXT_MUTED),
        )));
        f.render_widget(Paragraph::new(w_lines), split[0]);
        split[1]
    } else {
        inner
    };

    app.hit_map.overview_cat_list = Some(list_area);

    let bar_w = (list_area.width as usize).saturating_sub(36).clamp(5, 18);
    let mut items: Vec<ListItem> = budget
        .categories
        .iter()
        .map(|c| {
            let mut spans = vec![
                Span::styled(
                    format!(" {} ", c.category.glyph()),
                    Style::default().fg(cat_color(c.category)),
                ),
                Span::styled(
                    format!("{:<11} ", truncate_str(c.category.label(), 11)),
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
            spans.extend(solid_meter_spans(
                c.pct_of_used / 100.0,
                bar_w,
                cat_color(c.category),
            ));
            spans.push(Span::styled(
                format!(" {:>2}b", c.block_count),
                Style::default().fg(TEXT_MUTED),
            ));
            ListItem::new(Line::from(spans))
        })
        .collect();

    // Free space summary row (non-selectable visual footer inside list)
    items.push(ListItem::new(Line::from(vec![
        Span::styled(" · ", Style::default().fg(TEXT_MUTED)),
        Span::styled(
            format!("{:<11} ", "Free Space"),
            Style::default().fg(TEXT_DIM),
        ),
        Span::styled(
            format!("{:>6} ", format_tokens(budget.free_tokens)),
            Style::default().fg(ACCENT_GREEN),
        ),
        Span::styled(
            format!(
                "{:>4.1}% ",
                (budget.free_tokens as f64 / budget.limit_tokens.max(1) as f64) * 100.0
            ),
            Style::default().fg(TEXT_DIM),
        ),
    ])));

    if !budget.categories.is_empty() && focused {
        app.overview_cat_state.select(Some(
            app.overview_cat_selected.min(budget.categories.len() - 1),
        ));
    } else {
        app.overview_cat_state.select(None);
    }

    let list = List::new(items).highlight_style(
        Style::default()
            .bg(BG_SELECTED)
            .add_modifier(Modifier::BOLD),
    );
    f.render_stateful_widget(list, list_area, &mut app.overview_cat_state);
}

fn draw_overview_health_box(
    f: &mut Frame,
    app: &mut App,
    area: Rect,
    lint: Option<&crate::analysis::LintReport>,
) {
    let focused = app.overview_focus == OverviewFocus::Health;
    let right_badge = lint
        .map(|r| {
            let col = if r.findings.is_empty() {
                ACCENT_GREEN
            } else {
                ACCENT_AMBER
            };
            vec![Span::styled(
                format!(
                    " {} alerts · ~{} waste ",
                    r.findings.len(),
                    format_tokens(r.total_reclaimable_tokens)
                ),
                Style::default().fg(col).add_modifier(Modifier::BOLD),
            )]
        })
        .unwrap_or_default();

    let block = btop_block(Some("³"), "health", BOX_HEALTH, focused)
        .title_top(Line::from(right_badge).right_aligned());
    let inner = block.inner(area);
    f.render_widget(block, area);

    app.hit_map.overview_health_list = Some(inner);

    let mut items = Vec::new();
    let mut count = 0usize;
    if let Some(rep) = lint {
        count = rep.findings.len();
        if rep.findings.is_empty() {
            items.push(ListItem::new(Line::from(Span::styled(
                " ✓ Clean context — no bloat or cache busters.",
                Style::default().fg(ACCENT_GREEN),
            ))));
        } else {
            let w = (inner.width as usize).saturating_sub(18).clamp(12, 56);
            for fnd in &rep.findings {
                let col = match fnd.severity {
                    Severity::Error => ACCENT_RED,
                    Severity::Warning => ACCENT_AMBER,
                    Severity::Info => BORDER_FOCUS,
                };
                let waste = if fnd.wasted_tokens > 0 {
                    format!(" -{}", format_tokens(fnd.wasted_tokens))
                } else {
                    String::new()
                };
                items.push(ListItem::new(Line::from(vec![
                    Span::styled(
                        format!(" {:<4} ", fnd.severity.label()),
                        Style::default().fg(col).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(truncate_str(&fnd.title, w), Style::default().fg(TEXT_MAIN)),
                    Span::styled(waste, Style::default().fg(ACCENT_RED)),
                ])));
            }
        }
    }

    if count > 0 && focused {
        app.overview_health_state
            .select(Some(app.overview_health_selected.min(count - 1)));
    } else {
        app.overview_health_state.select(None);
    }

    let list = List::new(items).highlight_style(
        Style::default()
            .bg(BG_SELECTED)
            .add_modifier(Modifier::BOLD),
    );
    f.render_stateful_widget(list, inner, &mut app.overview_health_state);
}

fn draw_overview_blocks_box(f: &mut Frame, app: &mut App, area: Rect, turn: &crate::model::Turn) {
    let focused = app.overview_focus == OverviewFocus::HeavyHitters;
    let sort_lbl = if app.overview_heavy_sort_size {
        ":size↓"
    } else {
        ":order"
    };
    let right_title = build_right_border_controls(
        app,
        area,
        vec![
            BorderControl::btn(
                Some("o"),
                sort_lbl,
                app.overview_heavy_sort_size,
                ClickAction::OverviewToggleSort,
            ),
            BorderControl::sep(),
            BorderControl::text(vec![Span::styled(
                format!(" {} blks · 2×click inspect ", turn.blocks.len()),
                Style::default().fg(TEXT_DIM),
            )]),
        ],
    );

    let block = btop_block(Some("⁴"), "blocks", BOX_BLOCKS, focused).title_top(right_title);
    let inner = block.inner(area);
    f.render_widget(block, area);

    if inner.height < 2 || inner.width < 16 {
        return;
    }

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(1)])
        .split(inner);

    // btop `proc`-style column header
    let header = Line::from(vec![Span::styled(
        "  #   Tokens  Share   C  Cat         Block / Tool",
        Style::default()
            .fg(ACCENT_CYAN)
            .add_modifier(Modifier::BOLD),
    )]);
    f.render_widget(Paragraph::new(header), rows[0]);

    app.hit_map.overview_heavy_list = Some(rows[1]);

    let blocks = app.overview_blocks();
    let total = turn.total_tokens.max(1) as f64;
    let label_w = (rows[1].width as usize).saturating_sub(38).clamp(10, 56);

    let items: Vec<ListItem> = blocks
        .iter()
        .map(|b| {
            let pct = (b.tokens as f64 / total) * 100.0;
            let pct_col = sample_gradient(GradientKind::Thermal, (pct / 35.0).clamp(0.0, 1.0));
            ListItem::new(Line::from(vec![
                Span::styled(
                    format!(" #{:<3}", b.index + 1),
                    Style::default().fg(TEXT_MUTED),
                ),
                Span::styled(
                    format!("{:>7} ", format_tokens(b.tokens)),
                    Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("{:>5.1}% ", pct), Style::default().fg(pct_col)),
                Span::styled(
                    if b.cached { " ✦ " } else { " · " },
                    Style::default().fg(if b.cached { ACCENT_CYAN } else { TEXT_MUTED }),
                ),
                Span::styled(
                    format!("{:<11} ", truncate_str(b.category.label(), 11)),
                    Style::default().fg(cat_color(b.category)),
                ),
                Span::styled(
                    truncate_str(&b.label, label_w),
                    Style::default().fg(if b.is_error { ACCENT_RED } else { TEXT_MAIN }),
                ),
            ]))
        })
        .collect();

    if !blocks.is_empty() && focused {
        app.overview_heavy_state
            .select(Some(app.overview_heavy_selected.min(blocks.len() - 1)));
    } else {
        app.overview_heavy_state.select(None);
    }

    let list = List::new(items).highlight_style(
        Style::default()
            .bg(BG_SELECTED)
            .add_modifier(Modifier::BOLD),
    );
    f.render_stateful_widget(list, rows[1], &mut app.overview_heavy_state);
}

/// Tab 2: btop-styled Interactive Token Tree (+ Detail Sidebar on wide screens).
fn draw_tree(f: &mut Frame, app: &mut App, area: Rect) {
    let rows = app.current_tree_rows();
    let show_sidebar = area.width >= 104;
    let (tree_area, side_area) = if show_sidebar {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(70), Constraint::Percentage(30)])
            .split(area);
        (cols[0], Some(cols[1]))
    } else {
        (area, None)
    };

    let right_title = build_right_border_controls(
        app,
        tree_area,
        vec![
            BorderControl::btn(Some("+"), "all", false, ClickAction::TreeExpandAll),
            BorderControl::sep(),
            BorderControl::btn(Some("-"), "all", false, ClickAction::TreeCollapseAll),
            BorderControl::sep(),
            BorderControl::text(vec![Span::styled(
                format!(" {} rows ", rows.len()),
                Style::default().fg(TEXT_DIM),
            )]),
        ],
    );

    let block = btop_block(Some("²"), "token tree", BOX_CATEGORIES, true).title_top(right_title);
    let inner = block.inner(tree_area);
    f.render_widget(block, tree_area);

    app.hit_map.tree_list = Some(inner);

    let bar_w = 16usize;
    let label_budget = (inner.width as usize).saturating_sub(46).clamp(16, 76);

    let items: Vec<ListItem> = rows
        .iter()
        .map(|r| {
            let mut prefix = String::new();
            if r.depth > 0 {
                for &cont in &r.ancestor_continues {
                    prefix.push_str(if cont { "│  " } else { "   " });
                }
                prefix.push_str(if r.is_last_sibling {
                    "╰─ "
                } else {
                    "├─ "
                });
            }
            let fold = if r.has_children {
                if r.is_expanded { "▾ " } else { "▸ " }
            } else {
                "  "
            };

            let bar_col = r.category.map(cat_color).unwrap_or(BORDER_FOCUS);
            let mut spans = vec![
                Span::styled(
                    format!(" {:>7} ", format_tokens(r.tokens)),
                    Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{:>5.1}% ", r.pct_of_total),
                    Style::default().fg(TEXT_DIM),
                ),
            ];
            spans.extend(solid_meter_spans(r.pct_of_total / 100.0, bar_w, bar_col));
            spans.push(Span::raw("  "));
            spans.push(Span::styled(prefix, Style::default().fg(BORDER_DIM)));
            spans.push(Span::styled(fold, Style::default().fg(ACCENT_CYAN)));
            spans.push(Span::styled(
                truncate_str(&r.label, label_budget),
                Style::default().fg(if r.depth <= 1 { bar_col } else { TEXT_MAIN }),
            ));

            if let Some(ref b) = r.badge {
                let badge_col = if b.contains("dup") || b.contains("error") {
                    ACCENT_RED
                } else if b.contains("unused") || b.contains("0 used") {
                    ACCENT_AMBER
                } else {
                    TEXT_DIM
                };
                spans.push(Span::styled(
                    format!("  [{b}]"),
                    Style::default().fg(badge_col),
                ));
            }

            ListItem::new(Line::from(spans))
        })
        .collect();

    if !rows.is_empty() {
        app.tree_state
            .select(Some(app.tree_selected.min(rows.len() - 1)));
    } else {
        app.tree_state.select(None);
    }

    let list = List::new(items).highlight_style(
        Style::default()
            .bg(BG_SELECTED)
            .add_modifier(Modifier::BOLD),
    );
    f.render_stateful_widget(list, inner, &mut app.tree_state);

    // Optional right-side Node Details panel
    if let Some(s_area) = side_area {
        let side_block = btop_block(None, "node detail", BOX_BLOCKS, false);
        let s_inner = side_block.inner(s_area);
        f.render_widget(side_block, s_area);

        let mut lines = Vec::new();
        if let Some(sel) = rows.get(app.tree_selected) {
            let col = sel.category.map(cat_color).unwrap_or(BORDER_FOCUS);
            lines.push(Line::from(Span::styled(
                format!(" {}", sel.label),
                Style::default().fg(col).add_modifier(Modifier::BOLD),
            )));
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::styled(" Tokens : ", Style::default().fg(TEXT_DIM)),
                Span::styled(
                    format!("{} ({:.1}%)", format_tokens(sel.tokens), sel.pct_of_total),
                    Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
                ),
            ]));
            let mut m = vec![Span::styled(" Share  : ", Style::default().fg(TEXT_DIM))];
            m.extend(gradient_meter_spans(
                (sel.pct_of_total / 100.0).clamp(0.0, 1.0),
                (s_inner.width as usize).saturating_sub(12).clamp(6, 20),
                GradientKind::Thermal,
            ));
            lines.push(Line::from(m));
            if let Some(ref b) = sel.badge {
                lines.push(Line::from(vec![
                    Span::styled(" Status : ", Style::default().fg(TEXT_DIM)),
                    Span::styled(b.clone(), Style::default().fg(ACCENT_AMBER)),
                ]));
            }
            lines.push(Line::from(""));
            if let Some(blk_idx) = sel.block_index
                && let Some(turn) = app.current_turn()
                && let Some(blk) = turn.blocks.get(blk_idx)
            {
                lines.push(Line::from(vec![
                    Span::styled(" Block  : ", Style::default().fg(TEXT_DIM)),
                    Span::styled(
                        format!(
                            "#{} · {} · Turn {}",
                            blk.index + 1,
                            blk.role,
                            blk.turn_added
                        ),
                        Style::default().fg(TEXT_MAIN),
                    ),
                ]));
                lines.push(Line::from(vec![
                    Span::styled(" Cache  : ", Style::default().fg(TEXT_DIM)),
                    Span::styled(
                        if blk.cached {
                            "✦ Cached Prefix"
                        } else {
                            "Uncached"
                        },
                        Style::default().fg(if blk.cached { ACCENT_CYAN } else { TEXT_DIM }),
                    ),
                ]));
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    " Preview (2×click/Enter to open):",
                    Style::default().fg(ACCENT_CYAN),
                )));
                for line in blk.content.lines().take(12) {
                    lines.push(Line::from(Span::styled(
                        format!(
                            " {}",
                            truncate_str(line, s_inner.width.saturating_sub(2) as usize)
                        ),
                        Style::default().fg(TEXT_DIM),
                    )));
                }
            } else {
                lines.push(Line::from(Span::styled(
                    " Click selected node again or press Enter/l/h to expand or collapse.",
                    Style::default().fg(TEXT_DIM),
                )));
            }
        }
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), s_inner);
    }
}

/// Tab 3: btop Dual Braille Trajectory Graph + Interactive Turn-by-Turn Waterfall.
fn draw_timeline(f: &mut Frame, app: &mut App, area: Rect) {
    let rows = app.current_timeline_rows();
    let turn_opt = app.current_turn().cloned();
    let graph_h = (area.height * 30 / 100).clamp(7, 11);

    let vsplit = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(graph_h),
            Constraint::Min(6),
            Constraint::Length(6),
        ])
        .split(area);

    // Top: Full-width btop Dual Braille Graph
    let graph_block = btop_block(Some("³"), "trajectory", BOX_BUDGET, false).title_top(
        Line::from(vec![
            Span::styled(" ▲ tokens ", Style::default().fg(ACCENT_GREEN)),
            Span::styled("│", Style::default().fg(BORDER_DIM)),
            Span::styled(" ▼ cache % ", Style::default().fg(ACCENT_CYAN)),
            Span::styled("│", Style::default().fg(BORDER_DIM)),
            Span::styled(" click graph to jump ", Style::default().fg(TEXT_DIM)),
        ])
        .right_aligned(),
    );
    let g_inner = graph_block.inner(vsplit[0]);
    f.render_widget(graph_block, vsplit[0]);
    if let Some(ref turn) = turn_opt {
        draw_dual_braille_panel(f, app, g_inner, &rows, turn, app.session.context_limit);
    }

    // Middle: Turn-by-Turn Stacked Waterfall list
    let list_block = btop_block(None, "turn waterfall", BOX_BLOCKS, true).title_top(
        Line::from(vec![Span::styled(
            format!(" {} turns · click select · 2×click overview ", rows.len()),
            Style::default().fg(TEXT_DIM),
        )])
        .right_aligned(),
    );
    let l_inner = list_block.inner(vsplit[1]);
    f.render_widget(list_block, vsplit[1]);
    app.hit_map.timeline_list = Some(l_inner);

    let max_tok = rows
        .iter()
        .map(|r| r.total_tokens)
        .max()
        .unwrap_or(1)
        .max(app.session.context_limit / 4)
        .max(1);
    let bar_w = (l_inner.width as usize).saturating_sub(66).clamp(14, 54);

    let items: Vec<ListItem> = rows
        .iter()
        .map(|row| {
            let mut spans = vec![Span::styled(
                format!(" T{:<2} │", row.turn_index),
                Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
            )];

            let mut used_cols = 0usize;
            for &(cat, toks) in &row.category_tokens {
                let w = ((toks as f64 / max_tok as f64) * bar_w as f64).round() as usize;
                let w = w.min(bar_w.saturating_sub(used_cols));
                if w > 0 {
                    spans.push(Span::styled(
                        "█".repeat(w),
                        Style::default().fg(cat_color(cat)),
                    ));
                    used_cols += w;
                }
            }
            if used_cols < bar_w {
                spans.push(Span::styled(
                    "·".repeat(bar_w - used_cols),
                    Style::default().fg(TEXT_MUTED),
                ));
            }

            let delta_col = if row.delta_tokens < 0 {
                ACCENT_GREEN
            } else if row.delta_tokens > 20_000 {
                ACCENT_RED
            } else {
                TEXT_DIM
            };

            spans.push(Span::styled("│ ", Style::default().fg(BORDER_DIM)));
            spans.push(Span::styled(
                format!("{:>7} ", format_tokens(row.total_tokens)),
                Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(
                format!("{:>7}  ", format_delta(row.delta_tokens)),
                Style::default().fg(delta_col),
            ));

            if row.turn_index == 1 {
                spans.push(Span::styled("cache write ", Style::default().fg(TEXT_DIM)));
            } else {
                let ccol = sample_gradient(GradientKind::Cache, row.cache_hit_pct / 100.0);
                spans.push(Span::styled(
                    format!("✦ {:>3.0}% hit ", row.cache_hit_pct),
                    Style::default().fg(ccol),
                ));
            }

            if let Some(ref c) = row.compaction {
                spans.push(Span::styled(
                    format!(" ✂ compacted (-{})", format_tokens(c.tokens_freed)),
                    Style::default().fg(ACCENT_GREEN),
                ));
            } else if let Some(ref buster) = row.cache_buster {
                spans.push(Span::styled(
                    format!(" ! {}", truncate_str(buster, 30)),
                    Style::default().fg(ACCENT_RED),
                ));
            } else if let Some(ref drv) = row.top_driver {
                spans.push(Span::styled(
                    format!(" ▲ {}", truncate_str(drv, 30)),
                    Style::default().fg(ACCENT_AMBER),
                ));
            }

            ListItem::new(Line::from(spans))
        })
        .collect();

    if !rows.is_empty() {
        app.timeline_state
            .select(Some(app.timeline_selected.min(rows.len() - 1)));
    } else {
        app.timeline_state.select(None);
    }

    let list = List::new(items).highlight_style(
        Style::default()
            .bg(BG_SELECTED)
            .add_modifier(Modifier::BOLD),
    );
    f.render_stateful_widget(list, l_inner, &mut app.timeline_state);

    // Bottom: Selected Turn Insights with clickable border actions
    let insight_right = build_right_border_controls(
        app,
        vsplit[2],
        vec![
            BorderControl::btn(
                Some("↵"),
                "overview",
                false,
                ClickAction::TimelineOpenOverview,
            ),
            BorderControl::sep(),
            BorderControl::btn(Some("d"), "iff prev", false, ClickAction::TimelineOpenDiff),
        ],
    );
    let insight_block =
        btop_block(None, "turn insights", BOX_CATEGORIES, false).title_top(insight_right);
    let i_inner = insight_block.inner(vsplit[2]);
    f.render_widget(insight_block, vsplit[2]);

    let detail_lines = if let Some(row) = rows.get(app.timeline_selected) {
        let mut lines = vec![Line::from(vec![
            Span::styled(
                format!(" Turn {} ", row.turn_index),
                Style::default()
                    .fg(ACCENT_AMBER)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    "{} total ({}) · {} cached ({:.1}%)",
                    format_tokens(row.total_tokens),
                    format_delta(row.delta_tokens),
                    format_tokens(row.cache_hit_tokens),
                    row.cache_hit_pct
                ),
                Style::default().fg(TEXT_MAIN),
            ),
        ])];
        if let Some(ref c) = row.compaction {
            lines.push(Line::from(Span::styled(
                format!(
                    " ✂ Compaction: {} → {} (-{} freed) — {}",
                    format_tokens(c.tokens_before),
                    format_tokens(c.tokens_after),
                    format_tokens(c.tokens_freed),
                    c.reason
                ),
                Style::default().fg(ACCENT_GREEN),
            )));
        }
        if let Some(ref b) = row.cache_buster {
            lines.push(Line::from(Span::styled(
                format!(" ! Cache Buster: {b}"),
                Style::default().fg(ACCENT_RED),
            )));
        }
        if let Some(ref d) = row.top_driver {
            lines.push(Line::from(Span::styled(
                format!(" ▲ Biggest Turn Addition: {d}"),
                Style::default().fg(ACCENT_AMBER),
            )));
        }
        lines
    } else {
        vec![Line::from(" Select a turn above.")]
    };

    f.render_widget(
        Paragraph::new(detail_lines).wrap(Wrap { trim: false }),
        i_inner,
    );
}

/// Tab 4: btop-styled Split-Pane Stream Inspector with Border-Embedded Controls.
fn draw_inspector(f: &mut Frame, app: &mut App, area: Rect) {
    let Some(turn) = app.current_turn().cloned() else {
        return;
    };

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(46), Constraint::Percentage(54)])
        .split(area);

    let blocks: Vec<crate::model::ContextBlock> = app
        .filtered_inspector_blocks()
        .into_iter()
        .cloned()
        .collect();

    // Left pane top border controls: [f:Filter] [o:Sort] [/ search] [✕]
    let sort_lbl = if app.inspector_sort_by_size {
        ":size↓"
    } else {
        ":order"
    };
    let search_lbl = if app.search_input_active {
        format!("{}█", truncate_str(&app.inspector_search, 14))
    } else if !app.inspector_search.is_empty() {
        truncate_str(&app.inspector_search, 14)
    } else {
        "search".to_string()
    };

    let mut left_ctrls = vec![
        BorderControl::btn(
            Some("f"),
            format!(":{}", app.inspector_filter.label()),
            app.inspector_filter != crate::tui::app::InspectorFilter::All,
            ClickAction::InspectorCycleFilter,
        ),
        BorderControl::sep(),
        BorderControl::btn(
            Some("o"),
            sort_lbl,
            app.inspector_sort_by_size,
            ClickAction::InspectorToggleSort,
        ),
        BorderControl::sep(),
        BorderControl::btn(
            Some("/"),
            search_lbl,
            app.search_input_active || !app.inspector_search.is_empty(),
            ClickAction::InspectorToggleSearch,
        ),
    ];
    if !app.inspector_search.is_empty() {
        left_ctrls.push(BorderControl::btn(
            None,
            "✕",
            false,
            ClickAction::InspectorClearSearch,
        ));
    }

    let left_title = format!("blocks {}/{}", blocks.len(), turn.blocks.len());
    let left_right = build_right_border_controls(app, cols[0], left_ctrls);
    let left_block = btop_block(Some("⁴"), &left_title, BOX_BLOCKS, true).title_top(left_right);
    let left_inner = left_block.inner(cols[0]);
    f.render_widget(left_block, cols[0]);

    app.hit_map.inspector_list = Some(left_inner);

    let max_tok = blocks.iter().map(|b| b.tokens).max().unwrap_or(1).max(1);
    let label_w = (left_inner.width as usize).saturating_sub(28).clamp(10, 48);

    let mut list_items = Vec::with_capacity(blocks.len() + 1);
    let mut selected_visual_row = 0usize;
    let selected_idx = app.inspector_selected.min(blocks.len().saturating_sub(1));

    let mut boundary_inserted = false;
    let mut boundary_visual_row = None;

    for (i, b) in blocks.iter().enumerate() {
        if !app.inspector_sort_by_size
            && !boundary_inserted
            && let Some(boundary_idx) = turn.cache_boundary_block
            && b.index > boundary_idx
        {
            boundary_inserted = true;
            boundary_visual_row = Some(list_items.len());
            list_items.push(ListItem::new(Line::from(Span::styled(
                "──── ✦ CACHE PREFIX BOUNDARY ────",
                Style::default()
                    .fg(ACCENT_CYAN)
                    .add_modifier(Modifier::BOLD),
            ))));
        }

        if i == selected_idx {
            selected_visual_row = list_items.len();
        }

        let mut spans = vec![
            Span::styled(
                format!(" #{:<3}", b.index + 1),
                Style::default().fg(TEXT_MUTED),
            ),
            Span::styled(
                if b.cached { "✦" } else { "·" },
                Style::default().fg(if b.cached { ACCENT_CYAN } else { TEXT_MUTED }),
            ),
            Span::styled(
                format!("{:>6} ", format_tokens(b.tokens)),
                Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
            ),
        ];
        spans.extend(solid_meter_spans(
            b.tokens as f64 / max_tok as f64,
            7,
            cat_color(b.category),
        ));
        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            truncate_str(&b.label, label_w),
            Style::default().fg(if b.is_error { ACCENT_RED } else { TEXT_MAIN }),
        ));
        list_items.push(ListItem::new(Line::from(spans)));
    }

    app.hit_map.inspector_boundary_visual_row = boundary_visual_row;

    if !blocks.is_empty() {
        app.inspector_state.select(Some(selected_visual_row));
    } else {
        app.inspector_state.select(None);
    }

    let list = List::new(list_items).highlight_style(
        Style::default()
            .bg(BG_SELECTED)
            .add_modifier(Modifier::BOLD),
    );
    f.render_stateful_widget(list, left_inner, &mut app.inspector_state);

    // Right pane: Metadata box + Scrollable Content Preview box
    let right_split = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(5), Constraint::Min(4)])
        .split(cols[1]);

    if let Some(blk) = blocks.get(selected_idx) {
        let meta_title = format!("block #{} metadata", blk.index + 1);
        let meta_block = btop_block(None, &meta_title, BOX_BUDGET, false).title_top(
            Line::from(vec![Span::styled(
                format!(" {} ", blk.category.label()),
                Style::default()
                    .fg(cat_color(blk.category))
                    .add_modifier(Modifier::BOLD),
            )])
            .right_aligned(),
        );
        let meta_inner = meta_block.inner(right_split[0]);
        f.render_widget(meta_block, right_split[0]);

        let meta_lines = vec![
            Line::from(vec![
                Span::styled(" Role   ", Style::default().fg(TEXT_DIM)),
                Span::styled(format!("{:<10}", blk.role), Style::default().fg(TEXT_MAIN)),
                Span::styled(" Added ", Style::default().fg(TEXT_DIM)),
                Span::styled(
                    format!("T{:<4}", blk.turn_added),
                    Style::default().fg(ACCENT_AMBER),
                ),
                Span::styled(" Cache ", Style::default().fg(TEXT_DIM)),
                Span::styled(
                    if blk.cached {
                        "✦ Cached Prefix"
                    } else {
                        "Uncached"
                    },
                    Style::default().fg(if blk.cached { ACCENT_CYAN } else { TEXT_DIM }),
                ),
            ]),
            Line::from(vec![
                Span::styled(" Tokens ", Style::default().fg(TEXT_DIM)),
                Span::styled(
                    format!(
                        "{} ({} chars · {:.2} ch/tok)",
                        blk.tokens,
                        blk.chars,
                        blk.chars_per_token()
                    ),
                    Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::from(vec![
                Span::styled(" Group  ", Style::default().fg(TEXT_DIM)),
                Span::styled(
                    blk.source_group.as_deref().unwrap_or("-"),
                    Style::default().fg(TEXT_MAIN),
                ),
                Span::styled("   File ", Style::default().fg(TEXT_DIM)),
                Span::styled(
                    blk.file_path.as_deref().unwrap_or("-"),
                    Style::default().fg(ACCENT_AMBER),
                ),
            ]),
        ];
        f.render_widget(Paragraph::new(meta_lines), meta_inner);

        let content_preview: String = blk.content.chars().take(16_000).collect();
        let line_count = content_preview.lines().count().max(1);

        let prev_right = build_right_border_controls(
            app,
            right_split[1],
            vec![
                BorderControl::btn(Some("e"), " edit", false, ClickAction::InspectorEdit),
                BorderControl::btn(Some("x"), " remove", false, ClickAction::InspectorRemove),
                BorderControl::text(vec![Span::styled(
                    format!(
                        " L{}/{} ",
                        usize::from(app.inspector_scroll) + 1,
                        line_count
                    ),
                    Style::default().fg(TEXT_DIM),
                )]),
                BorderControl::sep(),
                BorderControl::btn(None, "▲", false, ClickAction::InspectorScrollUp),
                BorderControl::btn(None, "▼", false, ClickAction::InspectorScrollDown),
            ],
        );
        let mut prev_block =
            btop_block(None, "content preview", BOX_CATEGORIES, false).title_top(prev_right);
        if let (Some(edits), Some(target)) = (&app.proxy_edits, &blk.live_target)
            && edits.has_override(target)
        {
            prev_block = prev_block.title_bottom(" Future override active · e to review ");
        }
        let prev_inner = prev_block.inner(right_split[1]);
        f.render_widget(prev_block, right_split[1]);

        app.hit_map.inspector_preview = Some(prev_inner);

        f.render_widget(
            Paragraph::new(content_preview)
                .scroll((app.inspector_scroll, 0))
                .wrap(Wrap { trim: false })
                .style(Style::default().fg(TEXT_MAIN)),
            prev_inner,
        );
    } else {
        let empty_block = btop_block(None, "preview", BOX_CATEGORIES, false);
        let e_inner = empty_block.inner(cols[1]);
        f.render_widget(empty_block, cols[1]);
        f.render_widget(
            Paragraph::new(" No blocks match current filter/search.")
                .style(Style::default().fg(TEXT_DIM)),
            e_inner,
        );
    }
}

/// Tab 5: btop-styled Context Health Linter + Turn-to-Turn Diff.
fn draw_lint_diff(f: &mut Frame, app: &mut App, area: Rect) {
    let vsplit = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(48), Constraint::Percentage(52)])
        .split(area);

    // Top: Linter findings
    if let Some(rep) = app.current_lint_report() {
        let focused = app.lint_diff_focus == LintDiffFocus::Lint;
        let lint_right = Line::from(vec![Span::styled(
            format!(
                " {} findings · ~{} reclaimable · d:switch · 2×click inspect ",
                rep.findings.len(),
                format_tokens(rep.total_reclaimable_tokens)
            ),
            Style::default().fg(if rep.findings.is_empty() {
                ACCENT_GREEN
            } else {
                ACCENT_AMBER
            }),
        )])
        .right_aligned();

        let block =
            btop_block(Some("⁵"), "context linter", BOX_HEALTH, focused).title_top(lint_right);
        let inner = block.inner(vsplit[0]);
        f.render_widget(block, vsplit[0]);
        app.hit_map.lint_list = Some(inner);

        let items: Vec<ListItem> = if rep.findings.is_empty() {
            vec![ListItem::new(Line::from(Span::styled(
                " ✓ Clean context! No bloat, duplicates, dead schemas, or cache busters detected.",
                Style::default().fg(ACCENT_GREEN),
            )))]
        } else {
            rep.findings
                .iter()
                .map(|fnd| {
                    let col = match fnd.severity {
                        Severity::Error => ACCENT_RED,
                        Severity::Warning => ACCENT_AMBER,
                        Severity::Info => BORDER_FOCUS,
                    };
                    let waste = if fnd.wasted_tokens > 0 {
                        format!(" (~{} waste)", format_tokens(fnd.wasted_tokens))
                    } else {
                        String::new()
                    };
                    ListItem::new(vec![
                        Line::from(vec![
                            Span::styled(
                                format!(" {:<5} ", fnd.severity.label()),
                                Style::default().fg(col).add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                format!("[{}] ", fnd.rule),
                                Style::default().fg(TEXT_MUTED),
                            ),
                            Span::styled(
                                fnd.title.clone(),
                                Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(waste, Style::default().fg(ACCENT_RED)),
                        ]),
                        Line::from(vec![
                            Span::raw("         "),
                            Span::styled(fnd.recommendation.clone(), Style::default().fg(TEXT_DIM)),
                        ]),
                    ])
                })
                .collect()
        };

        if !rep.findings.is_empty() && focused {
            app.lint_state
                .select(Some(app.lint_selected.min(rep.findings.len() - 1)));
        } else {
            app.lint_state.select(None);
        }

        let list = List::new(items).highlight_style(Style::default().bg(BG_SELECTED));
        f.render_stateful_widget(list, inner, &mut app.lint_state);
    }

    // Bottom: Turn-to-Turn Diff with clickable [<] [>] baseline controls
    if let Some(diff) = app.current_diff() {
        let focused = app.lint_diff_focus == LintDiffFocus::Diff;
        let diff_right = build_right_border_controls(
            app,
            vsplit[1],
            vec![
                BorderControl::btn(None, "◀", false, ClickAction::DiffFromPrev),
                BorderControl::text(vec![Span::styled(
                    format!(" T{} ", diff.from_turn),
                    Style::default()
                        .fg(ACCENT_AMBER)
                        .add_modifier(Modifier::BOLD),
                )]),
                BorderControl::btn(None, "▶", false, ClickAction::DiffFromNext),
                BorderControl::text(vec![Span::styled(
                    format!(
                        " → T{} ({} net · {} kept) ",
                        diff.to_turn,
                        format_delta(diff.net_delta),
                        format_tokens(diff.unchanged_tokens)
                    ),
                    Style::default().fg(TEXT_DIM),
                )]),
            ],
        );

        let block = btop_block(None, "turn diff", BOX_BLOCKS, focused).title_top(diff_right);
        let inner = block.inner(vsplit[1]);
        f.render_widget(block, vsplit[1]);
        app.hit_map.diff_list = Some(inner);

        let items: Vec<ListItem> = if diff.entries.is_empty() {
            vec![ListItem::new(Line::from(Span::styled(
                " No block differences (click ◀ / ▶ or press < / > to change baseline turn).",
                Style::default().fg(TEXT_DIM),
            )))]
        } else {
            diff.entries
                .iter()
                .map(|e| {
                    let (sym, col, tok) = match e.kind {
                        DiffKind::Added => (
                            "+",
                            ACCENT_GREEN,
                            format!("+{}", format_tokens(e.tokens_after)),
                        ),
                        DiffKind::Removed => (
                            "-",
                            ACCENT_RED,
                            format!("-{}", format_tokens(e.tokens_before)),
                        ),
                        DiffKind::Mutated => (
                            "~",
                            ACCENT_AMBER,
                            format!(
                                "{}→{}",
                                format_tokens(e.tokens_before),
                                format_tokens(e.tokens_after)
                            ),
                        ),
                        DiffKind::Unchanged => ("=", TEXT_DIM, format_tokens(e.tokens_after)),
                    };
                    let mut spans = vec![
                        Span::styled(
                            format!(" {sym} {:>11}  ", tok),
                            Style::default().fg(col).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("{:<12} ", e.category.label()),
                            Style::default().fg(cat_color(e.category)),
                        ),
                        Span::styled(e.label.clone(), Style::default().fg(TEXT_MAIN)),
                    ];
                    if e.cache_buster {
                        spans.push(Span::styled(
                            "  [CACHE BUSTER]",
                            Style::default().fg(ACCENT_RED).add_modifier(Modifier::BOLD),
                        ));
                    }
                    ListItem::new(Line::from(spans))
                })
                .collect()
        };

        if !diff.entries.is_empty() && focused {
            app.diff_state
                .select(Some(app.diff_selected.min(diff.entries.len() - 1)));
        } else {
            app.diff_state.select(None);
        }

        let list = List::new(items).highlight_style(
            Style::default()
                .bg(BG_SELECTED)
                .add_modifier(Modifier::BOLD),
        );
        f.render_stateful_widget(list, inner, &mut app.diff_state);
    }
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    f.render_widget(Block::default().style(Style::default().bg(BG_BAR)), area);

    let mut spans = vec![
        Span::styled(
            " 1-5",
            Style::default().fg(ACCENT_KEY).add_modifier(Modifier::BOLD),
        ),
        Span::styled(":views  ", Style::default().fg(TEXT_DIM)),
        Span::styled(
            "[/]",
            Style::default().fg(ACCENT_KEY).add_modifier(Modifier::BOLD),
        ),
        Span::styled(":turn  ", Style::default().fg(TEXT_DIM)),
        Span::styled(
            "j/k",
            Style::default().fg(ACCENT_KEY).add_modifier(Modifier::BOLD),
        ),
        Span::styled(":nav  ", Style::default().fg(TEXT_DIM)),
        Span::styled("click", Style::default().fg(ACCENT_CYAN)),
        Span::styled(":select  ", Style::default().fg(TEXT_DIM)),
        Span::styled("2×click", Style::default().fg(ACCENT_CYAN)),
        Span::styled(":open  ", Style::default().fg(TEXT_DIM)),
        Span::styled("scroll", Style::default().fg(ACCENT_CYAN)),
        Span::styled(":pan", Style::default().fg(TEXT_DIM)),
    ];

    if let Some(ref msg) = app.status_message {
        spans.clear();
        spans.push(Span::styled(
            msg.clone(),
            Style::default()
                .fg(ACCENT_GREEN)
                .add_modifier(Modifier::BOLD),
        ));
    }

    if app.edited_turns.contains(&app.active_turn_idx) {
        spans.insert(
            0,
            Span::styled(" Edited in memory │ ", Style::default().fg(ACCENT_AMBER)),
        );
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_session_picker(f: &mut Frame, app: &mut App, area: Rect) {
    let popup = centered_rect(76, 70, area);
    f.render_widget(Clear, popup);
    app.hit_map.modal_bounds = Some(popup);

    let right_title = build_right_border_controls(
        app,
        popup,
        vec![
            BorderControl::btn(Some("↵"), "load", true, ClickAction::PickerLoadSelected),
            BorderControl::sep(),
            BorderControl::btn(None, "✕", false, ClickAction::CloseModal),
        ],
    );

    let title = format!("sessions ({} local)", app.discovered_sessions.len());
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(BORDER_FOCUS))
        .style(Style::default().bg(BG_PANEL))
        .title_top(
            Line::from(vec![
                Span::raw(" "),
                Span::styled(
                    "s",
                    Style::default().fg(ACCENT_KEY).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(" {title} "),
                    Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
                ),
            ])
            .left_aligned(),
        )
        .title_top(right_title);

    let inner = block.inner(popup);
    f.render_widget(block, popup);
    app.hit_map.picker_list = Some(inner);

    let now = Utc::now();
    let mut items = vec![ListItem::new(Line::from(vec![
        Span::styled(
            " [DEMO]        ",
            Style::default()
                .fg(ACCENT_AMBER)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "Built-in 7-turn demo session (bloat, cache-buster, compaction)",
            Style::default().fg(TEXT_MAIN),
        ),
    ]))];

    let title_w = (inner.width as usize).saturating_sub(36).clamp(16, 54);
    for s in &app.discovered_sessions {
        let age = s
            .modified
            .map(|m| human_age((now - m).num_seconds().max(0)))
            .unwrap_or_else(|| "?".to_string());
        items.push(ListItem::new(Line::from(vec![
            Span::styled(
                format!(" {:<13} ", format!("[{}]", s.source.short_label())),
                Style::default().fg(ACCENT_CYAN),
            ),
            Span::styled(format!("{:>7}  ", age), Style::default().fg(TEXT_DIM)),
            Span::styled(
                format!("{:>8}  ", format_bytes(s.size_bytes)),
                Style::default().fg(TEXT_DIM),
            ),
            Span::styled(
                truncate_str(&s.title, title_w),
                Style::default().fg(TEXT_MAIN),
            ),
        ])));
    }

    app.picker_state.select(Some(app.picker_selected));

    let list = List::new(items).highlight_style(
        Style::default()
            .bg(BG_ACTIVE_PILL)
            .add_modifier(Modifier::BOLD),
    );
    f.render_stateful_widget(list, inner, &mut app.picker_state);
}

fn draw_help_modal(f: &mut Frame, app: &mut App, area: Rect) {
    let popup = centered_rect(68, 70, area);
    f.render_widget(Clear, popup);
    app.hit_map.modal_bounds = Some(popup);

    let right_title = build_right_border_controls(
        app,
        popup,
        vec![BorderControl::btn(
            None,
            "✕",
            false,
            ClickAction::CloseModal,
        )],
    );

    let block = btop_block(Some("?"), "shortcuts & mouse controls", BORDER_FOCUS, true)
        .title_top(right_title);
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    let lines = vec![
        Line::from(Span::styled(
            " Mouse Controls (btop-style)",
            Style::default()
                .fg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(
            "  Click top bar pills     Switch views, step turns ◀/▶, open sessions/help/quit",
        ),
        Line::from("  Click Braille graph     Scrub directly to any turn along the trajectory"),
        Line::from(
            "  Click / 2×Click rows    Select panel/row; 2×click opens block or toggles tree",
        ),
        Line::from(
            "  Click border [buttons]  Toggle waffle, sort, filters, search, expand/collapse",
        ),
        Line::from("  Scroll wheel            Scrolls whichever pane the cursor hovers over"),
        Line::from(""),
        Line::from(Span::styled(
            " Keyboard Navigation",
            Style::default()
                .fg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(
            "  1..5 / Tab / Shift+Tab  Switch views (Overview, Tree, Timeline, Inspector, Lint/Diff)",
        ),
        Line::from("  [ / ]                   Previous / Next Turn"),
        Line::from("  j / k / ↑ / ↓           Move selection down / up"),
        Line::from(
            "  p / w / o               Overview: cycle focused box / toggle waffle / toggle sort",
        ),
        Line::from(
            "  Enter / l / h           Expand/collapse tree node or jump to block in Inspector",
        ),
        Line::from(""),
        Line::from(Span::styled(
            " Inspector, Diff & Live Mode",
            Style::default()
                .fg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from("  /  f  o  J/K            Search, cycle filter, toggle sort, scroll preview"),
        Line::from("  e / x                   Edit or remove selected Inspector block"),
        Line::from("  d  < / >                Switch Lint/Diff pane; change Diff baseline turn"),
        Line::from("  s  F  ?  q              Sessions switcher, toggle LIVE follow, Help, Quit"),
    ];

    f.render_widget(
        Paragraph::new(lines)
            .style(Style::default().fg(TEXT_MAIN))
            .wrap(Wrap { trim: false }),
        inner,
    );
}

fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let popup_layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(r);

    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(popup_layout[1])[1]
}
