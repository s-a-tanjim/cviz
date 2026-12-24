use crate::analysis::{
    APPROXIMATE, DiffKind, Severity, all_expanded_ids, build_timeline, build_token_tree,
    build_waffle_grid, compute_budget, diff_turns, flatten_tree, lint_session,
};
use crate::model::{
    BlockCategory, DiscoveredSession, Session, Turn, format_bytes, format_delta, format_tokens,
    truncate_str,
};
use crate::usage::project::display_path;
use crate::usage::stats::{DayStat, Scope, UsageStats};
use chrono::{Datelike, Utc};
use owo_colors::OwoColorize;
use std::io::IsTerminal;

#[derive(Debug, Clone, Copy)]
pub struct RenderOpts {
    pub color: bool,
    pub width: usize,
}

impl RenderOpts {
    pub fn detect(no_color: bool) -> Self {
        let env_no_color = std::env::var_os("NO_COLOR").is_some();
        let is_tty = std::io::stdout().is_terminal();
        let color = !no_color && !env_no_color && is_tty;
        let width = crossterm::terminal::size()
            .map(|(w, _)| (w as usize).clamp(72, 140))
            .unwrap_or(100);
        Self { color, width }
    }
}

fn paint_cat(s: &str, cat: BlockCategory, color: bool) -> String {
    if !color {
        return s.to_string();
    }
    let (r, g, b) = cat.rgb();
    format!("{}", s.truecolor(r, g, b))
}

fn paint_dim(s: &str, color: bool) -> String {
    if !color {
        return s.to_string();
    }
    format!("{}", s.truecolor(110, 118, 129))
}

fn paint_bold(s: &str, color: bool) -> String {
    if !color {
        return s.to_string();
    }
    format!("{}", s.bold())
}

fn paint_rgb(s: &str, rgb: (u8, u8, u8), color: bool) -> String {
    if !color {
        return s.to_string();
    }
    format!("{}", s.truecolor(rgb.0, rgb.1, rgb.2))
}

/// Render the Summary view: Header + Budget Bar + 100-cell Waffle Grid + Category Table + Heavy Hitters + Quick Lint.
pub fn render_summary(session: &Session, turn: &Turn, opts: RenderOpts) -> String {
    let budget = compute_budget(session, turn);
    let lint = lint_session(session, turn);
    let mut out = String::new();

    // Header
    out.push_str(&format!(
        "{}  {}  {}\n",
        paint_bold("CVIZ", opts.color),
        paint_rgb(
            &format!("[{}]", session.source.short_label()),
            (95, 175, 255),
            opts.color
        ),
        paint_bold(&session.title, opts.color),
    ));
    out.push_str(&format!(
        "{}\n\n",
        paint_dim(
            &format!(
                "Model: {}  |  Turn {}/{}  |  {} blocks  |  {:.2} chars/tok  |  Est. turn cost: ${:.4}",
                budget.model,
                turn.index,
                session.turn_count(),
                budget.block_count,
                budget.chars_per_token,
                budget.estimated_cost_usd
            ),
            opts.color
        )
    ));

    // Proportional Stacked Budget Bar
    let bar_width = opts.width.saturating_sub(28).clamp(32, 64);
    let bar_cells = build_waffle_grid(&budget, bar_width);
    let mut bar = String::new();
    for cell in bar_cells {
        match cell {
            Some(cat) => bar.push_str(&paint_cat(&cat.glyph().to_string(), cat, opts.color)),
            None => bar.push_str(&paint_dim("·", opts.color)),
        }
    }

    let pct_color = if budget.used_pct >= 90.0 {
        (255, 100, 100)
    } else if budget.used_pct >= 75.0 {
        (255, 195, 85)
    } else {
        (95, 215, 135)
    };

    out.push_str(&format!(
        "Budget: {} / {} ({})   Cache: {} ({:.0}%)\n",
        paint_bold(&format_tokens(budget.used_tokens), opts.color),
        format_tokens(budget.limit_tokens),
        paint_rgb(&format!("{:.1}%", budget.used_pct), pct_color, opts.color),
        paint_rgb(
            &format_tokens(budget.cache_hit_tokens),
            (95, 215, 215),
            opts.color
        ),
        budget.cache_hit_pct,
    ));
    if budget.approximate {
        out.push_str(&format!("{APPROXIMATE}\n"));
    }
    out.push_str(&format!("[{bar}]\n\n"));

    // 100-Cell Waffle Grid (20 cols x 5 rows, 1% per cell) side-by-side with Category Breakdown
    out.push_str(&format!(
        "{:<44} {}\n",
        paint_bold("Context Waffle (1 cell = 1% of window)", opts.color),
        paint_bold("Category Breakdown", opts.color)
    ));

    let waffle = build_waffle_grid(&budget, 100);
    let mut cat_lines: Vec<String> = budget
        .categories
        .iter()
        .map(|c| {
            let swatch = paint_cat(&format!("{} ", c.category.glyph()), c.category, opts.color);
            format!(
                "{swatch}{:<13} {:>7}  {:>5.1}%  ({})",
                c.category.label(),
                format_tokens(c.tokens),
                c.pct_of_limit,
                paint_dim(&format!("{} blk", c.block_count), opts.color),
            )
        })
        .collect();
    cat_lines.push(format!(
        "{} {:<13} {:>7}  {:>5.1}%",
        paint_dim("·", opts.color),
        "Free Space",
        format_tokens(budget.free_tokens),
        (budget.free_tokens as f64 / budget.limit_tokens as f64) * 100.0,
    ));

    let rows = 5usize.max(cat_lines.len());
    for r in 0..rows {
        let mut left = String::new();
        if r < 5 {
            for c in 0..20 {
                let cell = waffle[r * 20 + c];
                match cell {
                    Some(cat) => {
                        left.push_str(&paint_cat("■ ", cat, opts.color));
                    }
                    None => {
                        left.push_str(&paint_dim("· ", opts.color));
                    }
                }
            }
        } else {
            left.push_str(&" ".repeat(40));
        }

        let right = cat_lines.get(r).map(String::as_str).unwrap_or("");
        out.push_str(&format!("  {left}  {right}\n"));
    }

    // Top 6 Heavy Hitters
    out.push_str(&format!(
        "\n{}\n",
        paint_bold("Top Heavy Hitters", opts.color)
    ));
    let mut sorted_blocks = turn.blocks.clone();
    sorted_blocks.sort_by_key(|a| std::cmp::Reverse(a.tokens));
    let total = turn.total_tokens.max(1);
    for (rank, b) in sorted_blocks.iter().take(6).enumerate() {
        let pct = (b.tokens as f64 / total as f64) * 100.0;
        let mini_w = ((pct / 100.0) * 16.0).round() as usize;
        let mini_bar = format!(
            "{}{}",
            paint_cat(&"█".repeat(mini_w.clamp(1, 16)), b.category, opts.color),
            paint_dim(
                &"░".repeat(16usize.saturating_sub(mini_w.clamp(1, 16))),
                opts.color
            )
        );
        let cache_tag = if b.cached {
            paint_rgb("⚡", (95, 215, 215), opts.color)
        } else {
            " ".to_string()
        };
        out.push_str(&format!(
            "  {}. {} ({:>4.1}%)  {}  {}  {} {}\n",
            rank + 1,
            paint_bold(&format!("{:>7}", format_tokens(b.tokens)), opts.color),
            pct,
            mini_bar,
            cache_tag,
            paint_cat(
                &format!("{:<14}", format!("[{}]", b.category.label())),
                b.category,
                opts.color
            ),
            truncate_str(&b.label, opts.width.saturating_sub(56).max(20)),
        ));
    }

    // Quick Lint Alerts
    if !lint.findings.is_empty() {
        out.push_str(&format!(
            "\n{} {}\n",
            paint_bold("Health Diagnostics", opts.color),
            paint_dim(
                &format!(
                    "({} findings, ~{} potentially reclaimable)",
                    lint.findings.len(),
                    format_tokens(lint.total_reclaimable_tokens)
                ),
                opts.color
            )
        ));
        for f in lint.findings.iter().take(5) {
            let sev_rgb = match f.severity {
                Severity::Error => (255, 100, 100),
                Severity::Warning => (255, 195, 85),
                Severity::Info => (95, 175, 255),
            };
            out.push_str(&format!(
                "  {}  {}\n",
                paint_rgb(&format!("{:<5}", f.severity.label()), sev_rgb, opts.color),
                f.title
            ));
        }
    }

    out
}

/// Render the `dust`/`ncdu`-style hierarchical Token Tree.
pub fn render_tree(
    session: &Session,
    turn: &Turn,
    max_depth: usize,
    min_tokens: usize,
    opts: RenderOpts,
) -> String {
    let root = build_token_tree(session, turn);
    let expanded = all_expanded_ids(&root);
    let rows = flatten_tree(&root, &expanded, min_tokens, max_depth);

    let mut out = String::new();
    out.push_str(&format!(
        "{}  {}\n\n",
        paint_bold("TOKEN TREE", opts.color),
        paint_dim(
            &format!(
                "Turn {}/{} · {} ({} blocks)",
                turn.index,
                session.turn_count(),
                session.model,
                turn.blocks.len()
            ),
            opts.color
        )
    ));

    let bar_w = 18usize;
    for row in rows {
        let mut prefix = String::new();
        if row.depth > 0 {
            for &cont in &row.ancestor_continues {
                prefix.push_str(if cont { "│  " } else { "   " });
            }
            prefix.push_str(if row.is_last_sibling {
                "└─ "
            } else {
                "├─ "
            });
        }

        let filled = ((row.pct_of_total / 100.0) * bar_w as f64).round() as usize;
        let filled = filled.clamp(usize::from(row.tokens > 0), bar_w);
        let bar_str = match row.category {
            Some(cat) => format!(
                "{}{}",
                paint_cat(&"█".repeat(filled), cat, opts.color),
                paint_dim(&"·".repeat(bar_w - filled), opts.color)
            ),
            None => format!(
                "{}{}",
                paint_rgb(&"█".repeat(filled), (130, 170, 255), opts.color),
                paint_dim(&"·".repeat(bar_w - filled), opts.color)
            ),
        };

        let label_styled = match row.category {
            Some(cat) if row.depth == 1 => paint_cat(&row.label, cat, opts.color),
            _ if row.depth == 0 => paint_bold(&row.label, opts.color),
            _ => row.label.clone(),
        };

        let badge = row
            .badge
            .as_ref()
            .map(|b| {
                let rgb = if b.contains("dup") || b.contains("error") {
                    (255, 110, 110)
                } else if b.contains("unused") || b.contains("0 used") {
                    (255, 195, 85)
                } else {
                    (120, 130, 145)
                };
                format!(" {}", paint_rgb(&format!("[{b}]"), rgb, opts.color))
            })
            .unwrap_or_default();

        out.push_str(&format!(
            "{} {:>5.1}%  {}  {}{}{}\n",
            paint_bold(&format!("{:>7}", format_tokens(row.tokens)), opts.color),
            row.pct_of_total,
            bar_str,
            paint_dim(&prefix, opts.color),
            label_styled,
            badge,
        ));
    }

    out
}

/// Render Turn-by-Turn Stacked Waterfall Timeline.
pub fn render_timeline(session: &Session, opts: RenderOpts) -> String {
    let rows = build_timeline(session);
    let max_tok = rows
        .iter()
        .map(|r| r.total_tokens)
        .max()
        .unwrap_or(1)
        .max(session.context_limit / 4)
        .max(1);

    let bar_width = opts.width.saturating_sub(62).clamp(24, 48);
    let mut out = String::new();
    out.push_str(&format!(
        "{}  {}\n",
        paint_bold("TURN WATERFALL TIMELINE", opts.color),
        paint_dim(
            &format!(
                "{} turns · limit {} · scale max {}",
                rows.len(),
                format_tokens(session.context_limit),
                format_tokens(max_tok)
            ),
            opts.color
        )
    ));

    // Compact legend
    let legend: Vec<String> = [
        BlockCategory::System,
        BlockCategory::ToolDefs,
        BlockCategory::ToolResult,
        BlockCategory::User,
        BlockCategory::Assistant,
        BlockCategory::Thinking,
    ]
    .iter()
    .map(|&c| {
        format!(
            "{} {}",
            paint_cat(&c.glyph().to_string(), c, opts.color),
            c.label()
        )
    })
    .collect();
    out.push_str(&format!("{}\n\n", legend.join("  ")));

    for row in &rows {
        let mut bar = String::new();
        let mut used_cols = 0usize;
        for &(cat, toks) in &row.category_tokens {
            let w = ((toks as f64 / max_tok as f64) * bar_width as f64).round() as usize;
            let w = w.min(bar_width.saturating_sub(used_cols));
            if w > 0 {
                bar.push_str(&paint_cat(
                    &cat.glyph().to_string().repeat(w),
                    cat,
                    opts.color,
                ));
                used_cols += w;
            }
        }
        if used_cols < bar_width {
            bar.push_str(&paint_dim(&" ".repeat(bar_width - used_cols), opts.color));
        }

        let delta_col = if row.delta_tokens < 0 {
            paint_rgb(
                &format!("{:>7}", format_delta(row.delta_tokens)),
                (95, 215, 135),
                opts.color,
            )
        } else if row.delta_tokens > 20_000 {
            paint_rgb(
                &format!("{:>7}", format_delta(row.delta_tokens)),
                (255, 110, 110),
                opts.color,
            )
        } else {
            paint_dim(
                &format!("{:>7}", format_delta(row.delta_tokens)),
                opts.color,
            )
        };

        let cache_str = if row.turn_index == 1 {
            paint_dim("cache write", opts.color)
        } else {
            let col = if row.cache_hit_pct >= 70.0 {
                (95, 215, 215)
            } else if row.cache_hit_pct >= 35.0 {
                (255, 195, 85)
            } else {
                (255, 100, 100)
            };
            paint_rgb(
                &format!("⚡ {:>3.0}% hit", row.cache_hit_pct),
                col,
                opts.color,
            )
        };

        let mut note = String::new();
        if let Some(ref c) = row.compaction {
            note = paint_rgb(
                &format!("  ✂ compacted (-{})", format_tokens(c.tokens_freed)),
                (95, 215, 135),
                opts.color,
            );
        } else if let Some(ref buster) = row.cache_buster {
            note = paint_rgb(&format!("  ! {buster}"), (255, 100, 100), opts.color);
        } else if let Some(ref drv) = row.top_driver {
            note = paint_rgb(
                &format!("  ▲ {}", truncate_str(drv, 34)),
                (255, 195, 85),
                opts.color,
            );
        }

        out.push_str(&format!(
            "Turn {:>2} |{bar}| {} {}  {}{}\n",
            row.turn_index,
            paint_bold(
                &format!("{:>7}", format_tokens(row.total_tokens)),
                opts.color
            ),
            delta_col,
            cache_str,
            note,
        ));
    }

    out
}

/// Render Chronological or Size-sorted Block Stream Inspector.
#[allow(clippy::too_many_arguments)]
pub fn render_inspect(
    session: &Session,
    turn: &Turn,
    category_filter: Option<BlockCategory>,
    search: Option<&str>,
    min_tokens: usize,
    sort_by_size: bool,
    show_preview: bool,
    opts: RenderOpts,
) -> String {
    let mut blocks: Vec<&crate::model::ContextBlock> = turn
        .blocks
        .iter()
        .filter(|b| category_filter.is_none_or(|c| b.category == c))
        .filter(|b| b.tokens >= min_tokens)
        .filter(|b| {
            search.is_none_or(|q| {
                let ql = q.to_lowercase();
                b.label.to_lowercase().contains(&ql)
                    || b.content.to_lowercase().contains(&ql)
                    || b.tool_name
                        .as_deref()
                        .is_some_and(|t| t.to_lowercase().contains(&ql))
            })
        })
        .collect();

    if sort_by_size {
        blocks.sort_by_key(|a| std::cmp::Reverse(a.tokens));
    }

    let max_blk = blocks.iter().map(|b| b.tokens).max().unwrap_or(1).max(1);
    let mut out = String::new();
    out.push_str(&format!(
        "{}  {}\n\n",
        paint_bold("CONTEXT STREAM INSPECTOR", opts.color),
        paint_dim(
            &format!(
                "Turn {}/{} · showing {}/{} blocks · sort: {}",
                turn.index,
                session.turn_count(),
                blocks.len(),
                turn.blocks.len(),
                if sort_by_size {
                    "largest"
                } else {
                    "chronological"
                }
            ),
            opts.color
        )
    ));

    let mut boundary_printed = false;
    for b in blocks {
        if !sort_by_size
            && !boundary_printed
            && let Some(boundary_idx) = turn.cache_boundary_block
            && b.index > boundary_idx
        {
            boundary_printed = true;
            out.push_str(&format!(
                "{}\n",
                paint_rgb(
                    &format!(
                        "──────── ⚡ PROMPT CACHE BOUNDARY ({} cached above, {} uncached below) ────────",
                        format_tokens(turn.cache_prefix_tokens),
                        format_tokens(turn.total_tokens.saturating_sub(turn.cache_prefix_tokens))
                    ),
                    (95, 215, 215),
                    opts.color
                )
            ));
        }

        let bar_len = ((b.tokens as f64 / max_blk as f64) * 12.0).round() as usize;
        let bar = format!(
            "{}{}",
            paint_cat(&"█".repeat(bar_len.max(1)), b.category, opts.color),
            paint_dim(
                &" ".repeat(12usize.saturating_sub(bar_len.max(1))),
                opts.color
            )
        );
        let cache_icon = if b.cached {
            paint_rgb("⚡", (95, 215, 215), opts.color)
        } else {
            paint_dim("·", opts.color)
        };
        let err_tag = if b.is_error {
            format!(" {}", paint_rgb("[ERR]", (255, 100, 100), opts.color))
        } else {
            String::new()
        };

        out.push_str(&format!(
            "#{:>3} {} {}  {}  {} {}{}\n",
            b.index + 1,
            cache_icon,
            paint_bold(&format!("{:>7}", format_tokens(b.tokens)), opts.color),
            bar,
            paint_cat(
                &format!("{:<14}", format!("[{}]", b.category.label())),
                b.category,
                opts.color
            ),
            truncate_str(&b.label, opts.width.saturating_sub(48).max(24)),
            err_tag,
        ));

        if show_preview {
            let preview = truncate_str(b.content.trim(), opts.width.saturating_sub(12).max(40));
            if !preview.is_empty() {
                out.push_str(&format!("      {}\n", paint_dim(&preview, opts.color)));
            }
        }
    }

    out
}

/// Render Context Linter Diagnostics.
pub fn render_lint(session: &Session, turn: &Turn, opts: RenderOpts) -> String {
    let report = lint_session(session, turn);
    let mut out = String::new();
    out.push_str(&format!(
        "{}  {}\n\n",
        paint_bold("CONTEXT HEALTH LINTER", opts.color),
        paint_dim(
            &format!(
                "Turn {}/{} · {} findings · ~{} potentially reclaimable",
                turn.index,
                session.turn_count(),
                report.findings.len(),
                format_tokens(report.total_reclaimable_tokens)
            ),
            opts.color
        )
    ));

    if report.findings.is_empty() {
        out.push_str(&format!(
            "{}\n",
            paint_rgb(
                "✓ No context bloat or cache issues detected.",
                (95, 215, 135),
                opts.color
            )
        ));
        return out;
    }

    for f in &report.findings {
        let sev_rgb = match f.severity {
            Severity::Error => (255, 100, 100),
            Severity::Warning => (255, 195, 85),
            Severity::Info => (95, 175, 255),
        };
        let wasted = if f.wasted_tokens > 0 {
            format!(
                "  {}",
                paint_rgb(
                    &format!("(~{} waste)", format_tokens(f.wasted_tokens)),
                    (255, 140, 120),
                    opts.color
                )
            )
        } else {
            String::new()
        };

        out.push_str(&format!(
            "{} [{}] {}{}\n",
            paint_rgb(&format!("{:<5}", f.severity.label()), sev_rgb, opts.color),
            paint_dim(&f.rule, opts.color),
            paint_bold(&f.title, opts.color),
            wasted
        ));
        out.push_str(&format!("      {}\n", f.detail));
        out.push_str(&format!(
            "      {} {}\n\n",
            paint_rgb("Fix:", (95, 215, 135), opts.color),
            f.recommendation
        ));
    }

    out
}

/// Render Turn A -> Turn B Context Diff.
pub fn render_diff(from: &Turn, to: &Turn, opts: RenderOpts) -> String {
    let diff = diff_turns(from, to);
    let mut out = String::new();
    out.push_str(&format!(
        "{}  Turn {} → Turn {}\n",
        paint_bold("CONTEXT DIFF", opts.color),
        diff.from_turn,
        diff.to_turn
    ));
    out.push_str(&format!(
        "Tokens: {} → {} ({})  |  Unchanged: {} ({} blocks)  |  +{} added  |  -{} removed  |  {} changed\n\n",
        format_tokens(diff.tokens_before),
        paint_bold(&format_tokens(diff.tokens_after), opts.color),
        paint_rgb(
            &format_delta(diff.net_delta),
            if diff.net_delta < 0 {
                (95, 215, 135)
            } else {
                (255, 175, 95)
            },
            opts.color
        ),
        paint_rgb(
            &format_tokens(diff.unchanged_tokens),
            (95, 215, 215),
            opts.color
        ),
        diff.unchanged_blocks,
        format_tokens(diff.added_tokens),
        format_tokens(diff.removed_tokens),
        format_delta(diff.mutated_delta),
    ));

    if diff.entries.is_empty() {
        out.push_str(&format!(
            "{}\n",
            paint_dim("No differences between selected turns.", opts.color)
        ));
        return out;
    }

    for e in &diff.entries {
        let (sym, rgb, tok_label) = match e.kind {
            DiffKind::Added => (
                "+",
                (95, 215, 135),
                format!("+{}", format_tokens(e.tokens_after)),
            ),
            DiffKind::Removed => (
                "-",
                (255, 110, 110),
                format!("-{}", format_tokens(e.tokens_before)),
            ),
            DiffKind::Mutated => (
                "~",
                (255, 195, 85),
                format!(
                    "{}→{}",
                    format_tokens(e.tokens_before),
                    format_tokens(e.tokens_after)
                ),
            ),
            DiffKind::Unchanged => ("=", (120, 128, 140), format_tokens(e.tokens_after)),
        };

        let buster_tag = if e.cache_buster {
            format!(
                " {}",
                paint_rgb("[CACHE BUSTER]", (255, 90, 90), opts.color)
            )
        } else {
            String::new()
        };

        out.push_str(&format!(
            "  {} {}  {} {}{}\n",
            paint_rgb(sym, rgb, opts.color),
            paint_rgb(&format!("{:>11}", tok_label), rgb, opts.color),
            paint_cat(
                &format!("{:<14}", format!("[{}]", e.category.label())),
                e.category,
                opts.color
            ),
            truncate_str(&e.label, opts.width.saturating_sub(42).max(24)),
            buster_tag
        ));
    }

    out
}

/// Render list of locally discovered agent sessions.
pub fn render_sessions(sessions: &[DiscoveredSession], opts: RenderOpts) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "{}  {}\n\n",
        paint_bold("DISCOVERED LOCAL AGENT SESSIONS", opts.color),
        paint_dim(&format!("({} found)", sessions.len()), opts.color)
    ));

    if sessions.is_empty() {
        out.push_str("No local agent session logs found in standard directories (~/.claude, ~/.codex, ~/.gemini, ~/.local/share/opencode).\n");
        out.push_str("Tip: try `cviz --demo` or `cviz proxy --tui` to capture live traffic.\n");
        return out;
    }

    let now = Utc::now();
    for (i, s) in sessions.iter().enumerate() {
        let age = s
            .modified
            .map(|m| human_age((now - m).num_seconds().max(0)))
            .unwrap_or_else(|| "?".to_string());
        out.push_str(&format!(
            "  {:>2}. {:<13} {:>8}  {:>7}  {}\n      {}\n",
            i + 1,
            paint_rgb(
                &format!("[{}]", s.source.short_label()),
                (95, 175, 255),
                opts.color
            ),
            paint_dim(&age, opts.color),
            format_bytes(s.size_bytes),
            paint_bold(&truncate_str(&s.title, 48), opts.color),
            paint_dim(&s.path.display().to_string(), opts.color),
        ));
    }

    out
}

pub fn human_age(secs: i64) -> String {
    if secs < 60 {
        format!("{secs}s ago")
    } else if secs < 3_600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("{}h ago", secs / 3_600)
    } else {
        format!("{}d ago", secs / 86_400)
    }
}

/// Render `cviz usage`: totals, daily bar chart, then top projects, models and agents.
pub fn render_usage(stats: &UsageStats, opts: RenderOpts) -> String {
    let c = opts.color;
    let tok = |n: u64| format_tokens(n as usize);
    let scope = match &stats.filter.scope {
        Scope::All => "all projects".to_string(),
        Scope::Project(root) => display_path(root),
    };
    let mut out = format!(
        "{}  {}\n\n",
        paint_bold("USAGE", c),
        paint_dim(&format!("{scope}  |  {} to {}", stats.from, stats.to), c)
    );
    if stats.totals.api_calls == 0 && stats.totals.sessions == 0 {
        out.push_str(match stats.filter.scope {
            Scope::Project(_) => {
                "No agent activity in this range. Try `--all-time` or drop `--here`.\n"
            }
            Scope::All => "No agent activity in this range. Try `--all-time`.\n",
        });
        return out;
    }

    let t = &stats.totals;
    out.push_str(&format!(
        "Tokens: {}   Est. cost: {}   Sessions: {}   Requests: {}   Prompts: {}   Active days: {}/{}\n",
        paint_bold(&tok(t.tokens.total()), c),
        paint_rgb(&format!("${:.2}", t.cost_usd), (95, 215, 135), c),
        t.sessions,
        t.api_calls,
        t.user_prompts,
        stats.active_days,
        stats.daily.len(),
    ));
    out.push_str(&format!(
        "{}\n\n",
        paint_dim(
            &format!(
                "input {}  |  cache write {}  |  cache read {}  |  output {}  |  cache hit {:.1}%",
                tok(t.tokens.input),
                tok(t.tokens.cache_write),
                tok(t.tokens.cache_read),
                tok(t.tokens.output),
                t.tokens.cache_hit_pct(),
            ),
            c
        )
    ));

    out.push_str(&usage_chart(&stats.daily, opts));

    let name_width = opts.width.saturating_sub(44).clamp(24, 48);
    let mut table = |title: &str, rows: Vec<(String, &crate::usage::stats::Totals, String)>| {
        out.push_str(&format!(
            "\n{} {}\n",
            paint_bold(&format!("{title:<name_width$}"), c),
            paint_dim(
                &format!("{:>9} {:>10} {:>8}", "tokens", "cost", "sessions"),
                c
            )
        ));
        for (name, t, note) in rows {
            let name = truncate_str(&name, name_width - 2);
            let row = format!(
                "  {:<w$} {:>9} {:>10} {:>8}  {}",
                name,
                tok(t.tokens.total()),
                format!("${:.2}", t.cost_usd),
                t.sessions,
                paint_dim(&note, c),
                w = name_width - 2,
            );
            out.push_str(row.trim_end());
            out.push('\n');
        }
    };
    if stats.filter.scope == Scope::All {
        let now = Utc::now();
        let rows = stats.projects.iter().take(10).map(|p| {
            let age = human_age((now - p.last_active).num_seconds().max(0));
            (p.label.clone(), &p.totals, age)
        });
        table("Top projects", rows.collect());
    }
    let rows = stats.models.iter();
    table(
        "By model",
        rows.map(|m| (m.model.clone(), &m.totals, String::new()))
            .collect(),
    );
    let rows = stats.sources.iter();
    table(
        "By agent",
        rows.map(|s| (s.source.to_string(), &s.totals, String::new()))
            .collect(),
    );

    let mut highlights = Vec::new();
    if let Some(d) = &stats.busiest_day {
        highlights.push(format!(
            "Busiest day      {}  {} tokens, ${:.2}",
            d.date,
            tok(d.tokens.total()),
            d.cost_usd
        ));
    }
    if let Some(s) = &stats.costliest_session {
        highlights.push(format!(
            "Costliest        ${:.2}  {}",
            s.cost_usd,
            truncate_str(&s.title, 60)
        ));
    }
    if let Some(s) = &stats.largest_context {
        highlights.push(format!(
            "Largest context  {}  {}",
            tok(s.peak_context_tokens),
            truncate_str(&s.title, 60)
        ));
    }
    out.push_str(&format!("\n{}\n", paint_bold("Highlights", c)));
    for h in highlights {
        out.push_str(&format!("  {h}\n"));
    }
    out
}

/// Horizontal bars, one per day, or per ISO week / month once the range gets long.
fn usage_chart(daily: &[DayStat], opts: RenderOpts) -> String {
    let (unit, key): (&str, fn(chrono::NaiveDate) -> String) = match daily.len() {
        0..=31 => ("day", |d| d.format("%a %m-%d").to_string()),
        32..=190 => ("week", |d| {
            let monday = d - chrono::Days::new(d.weekday().num_days_from_monday().into());
            monday.format("wk %m-%d").to_string()
        }),
        _ => ("month", |d| d.format("%Y-%m").to_string()),
    };
    let mut rows: Vec<(String, u64, f64)> = Vec::new();
    for d in daily {
        let label = key(d.date);
        match rows.last_mut() {
            Some(row) if row.0 == label => {
                row.1 += d.tokens.total();
                row.2 += d.cost_usd;
            }
            _ => rows.push((label, d.tokens.total(), d.cost_usd)),
        }
    }

    let width = opts.width.saturating_sub(36).clamp(24, 60);
    let max = rows.iter().map(|r| r.1).max().unwrap_or(0).max(1);
    let mut out = format!(
        "{}\n",
        paint_bold(&format!("Tokens per {unit}"), opts.color)
    );
    for (label, tokens, cost) in rows {
        // Any activity gets at least one cell.
        let cells = (tokens as f64 / max as f64 * width as f64).ceil() as usize;
        let bar = paint_rgb(&"█".repeat(cells), (95, 175, 255), opts.color);
        let text = if tokens == 0 {
            paint_dim("·", opts.color)
        } else {
            let pad = " ".repeat(width - cells);
            let figures = format!(
                "{:>9} {:>9}",
                format_tokens(tokens as usize),
                format!("${cost:.2}")
            );
            format!("{bar}{pad} {}", paint_dim(&figures, opts.color))
        };
        out.push_str(&format!("  {label:<9} {text}\n"));
    }
    out
}
