use crate::model::{ContextBlock, Turn, format_tokens};
use crate::tui::app::{App, ClickAction, InspectorFilter};
use crate::tui::derived::InspectorView;
use crate::tui::text::{clip, clip_path};
use crate::tui::theme::{
    BORDER_DIM, CACHED, ERROR, MATCH_CURRENT, TEXT_DIM, TEXT_MAIN, TEXT_MUTED, TEXT_TITLE,
    cat_color, meter_spans, panel,
};
use crate::tui::widgets::preview::{draw_preview_text, preview_position};
use crate::tui::widgets::{
    BorderControl, ListSpec, SearchBar, cat_label, count, draw_list, draw_search_bar, highlighted,
    index_width, message, note_approximate, panel_with_controls,
};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use std::sync::Arc;
use unicode_width::UnicodeWidthStr;

/// View 4: searchable block list next to the selected block's metadata and content.
pub(super) fn draw_inspector(f: &mut Frame, app: &mut App, area: Rect) {
    let session = Arc::clone(&app.session);
    let Some(turn) = session.turns.get(app.active_turn_idx) else {
        return;
    };
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(46), Constraint::Percentage(54)])
        .split(area);
    draw_block_list(f, app, cols[0], turn);

    let Some(blk) = app.selected_block().map(|i| &turn.blocks[i]) else {
        let lines = if app.inspector_search.is_empty() {
            message("No blocks match this filter.", &["[f] pick another"])
        } else {
            message("No blocks match this search.", &["[esc] clear it"])
        };
        f.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .block(panel("preview", false)),
            cols[1],
        );
        return;
    };
    let right = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(5), Constraint::Min(4)])
        .split(cols[1]);
    draw_metadata(f, right[0], blk, turn.approximate);
    draw_preview(f, app, right[1], blk);
}

fn draw_block_list(f: &mut Frame, app: &mut App, area: Rect, turn: &Turn) {
    let view = app.inspector_view();
    let searching = app.search_input_active || !app.inspector_search.is_empty();
    let narrow = area.width < 56;

    let filtered = app.inspector_filter != InspectorFilter::All;
    let by_size = app.inspector_sort_by_size;
    let mut controls = vec![
        BorderControl::btn(
            "f",
            if filtered {
                app.inspector_filter.label().to_lowercase()
            } else {
                "filter".to_string()
            },
            filtered,
            ClickAction::InspectorOpenFilter,
        ),
        BorderControl::btn(
            "o",
            if by_size { "by size" } else { "in order" },
            by_size,
            ClickAction::InspectorToggleSort,
        ),
    ];
    if !searching {
        controls.push(BorderControl::btn(
            "/",
            "search",
            false,
            ClickAction::InspectorToggleSearch,
        ));
    }
    let title = format!("blocks  {} of {}", view.rows.len(), turn.blocks.len());
    let block = panel_with_controls(app, area, &title, true, controls);
    let mut list_area = block.inner(area);
    let block = note_approximate(block, turn.approximate, area.width);
    f.render_widget(block, area);

    if searching && list_area.height > 1 {
        let bar = Rect {
            height: 1,
            ..list_area
        };
        draw_block_search(f, app, bar, &view);
        list_area.y += 1;
        list_area.height -= 1;
    }
    app.hit_map.inspector_list = Some(list_area);

    let query = app.search_query();
    let max_tokens = view.max_tokens.max(1) as f64;
    let index_w = index_width(turn);
    // Labels matter more than the size bar when there is little room.
    let meter_w = if narrow { 0 } else { 7 };
    let label_w = (list_area.width as usize).saturating_sub(11 + index_w + meter_w);

    let list = ListSpec {
        area: list_area,
        len: view.visual_len(),
        selected: view.visual_row(
            app.inspector_selected
                .min(view.rows.len().saturating_sub(1)),
        ),
        focused: true,
        row_height: 1,
    };
    draw_list(f, &mut app.inspector_state, list, |line| {
        let Some(row) = view.row_at(line) else {
            let rule = Style::default().fg(BORDER_DIM);
            let label = " cached above · new below ";
            return Line::from(vec![
                Span::styled("────", rule),
                Span::styled(label, Style::default().fg(CACHED)),
                Span::styled(
                    "─".repeat((list_area.width as usize).saturating_sub(4 + label.len())),
                    rule,
                ),
            ])
            .into();
        };
        let b = &turn.blocks[view.rows[row].block];
        let mut spans = vec![
            Span::styled(
                format!(" #{:<index_w$}", b.index + 1),
                Style::default().fg(TEXT_MUTED),
            ),
            Span::styled(
                if b.cached { "▌" } else { " " },
                Style::default().fg(CACHED),
            ),
            Span::styled(
                format!("{:>6} ", format_tokens(b.tokens)),
                Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
            ),
        ];
        spans.extend(meter_spans(
            b.tokens as f64 / max_tokens,
            meter_w,
            cat_color(b.category),
        ));
        if meter_w > 0 {
            spans.push(Span::raw(" "));
        }
        let style = Style::default().fg(if b.is_error { ERROR } else { TEXT_MAIN });
        spans.extend(highlighted(&b.label, label_w, &query, style));
        Line::from(spans).into()
    });
}

fn draw_block_search(f: &mut Frame, app: &mut App, area: Rect, view: &InspectorView) {
    let (blocks, hits) = (view.rows.len(), view.total_hits);
    let matches = if hits == 1 { "match" } else { "matches" };
    let found = if app.search_query().is_empty() {
        String::new()
    } else if blocks == 0 {
        "no matches".to_string()
    } else if area.width < 48 {
        format!("{hits} {matches}")
    } else if hits == 0 {
        format!("{} · by name only", count(blocks as u64, "block"))
    } else {
        format!("{} · {hits} {matches}", count(blocks as u64, "block"))
    };
    let bar = SearchBar {
        input: &app.inspector_search,
        typing: app.search_input_active && app.loading.is_none(),
        placeholder: "label, tool, path, content",
        count: found,
        nothing_found: blocks == 0,
        focus: ClickAction::InspectorToggleSearch,
        clear: ClickAction::InspectorClearSearch,
    };
    draw_search_bar(f, &mut app.hit_map, area, bar);
}

fn draw_metadata(f: &mut Frame, area: Rect, blk: &ContextBlock, approximate: bool) {
    let block = panel(&format!("block #{}", blk.index + 1), false).title_top(
        Line::styled(
            format!(" {} ", cat_label(blk.category)),
            Style::default().fg(cat_color(blk.category)),
        )
        .right_aligned(),
    );
    let inner = block.inner(area);
    f.render_widget(block, area);

    let name = |s: &'static str| Span::styled(s, Style::default().fg(TEXT_DIM));
    let main = Style::default().fg(TEXT_MAIN);
    let tokens = format!("{} ", blk.tokens);
    let width = inner.width as usize;
    let room = width.saturating_sub(9);
    // The first wording that fits next to the number.
    let explain = |wordings: [&'static str; 2]| {
        let fits = |w: &&str| tokens.len() + w.len() <= room;
        name(wordings.into_iter().find(fits).unwrap_or(wordings[1]))
    };
    // The content of an inferred block is our explanation, so its length says nothing.
    let origin = if blk.is_inferred() {
        explain(["inferred, not in the transcript", "inferred"])
    } else if approximate {
        explain(["estimated share of the reported total", "estimated share"])
    } else {
        Span::styled(format!("from {} characters", blk.chars), main)
    };
    let group = blk.source_group.as_deref().unwrap_or("-");
    let value = |text: String| Span::styled(text, main);
    let origins = match blk.file_path.as_deref() {
        Some(file) if group.width() + 8 + file.width() <= room => vec![
            name(" group   "),
            value(clip(group, room)),
            name("   file "),
            value(clip(file, room)),
        ],
        // The label names the tool already, but may not have room for the path.
        Some(file) => vec![name(" file    "), value(clip_path(file, room))],
        None => vec![name(" group   "), value(clip(group, room))],
    };
    let lines = vec![
        Line::from(vec![
            name(" tokens  "),
            Span::styled(
                tokens.clone(),
                Style::default().fg(TEXT_TITLE).add_modifier(Modifier::BOLD),
            ),
            origin,
        ]),
        Line::from(vec![
            name(" role    "),
            Span::styled(format!("{:<9} ", clip(&blk.role, 9)), main),
            name("since turn "),
            Span::styled(format!("{:<4} ", blk.turn_added), main),
            if blk.cached {
                Span::styled("cached", Style::default().fg(CACHED))
            } else {
                name(if width >= 46 { "not cached" } else { "new" })
            },
        ]),
        Line::from(origins),
    ];

    f.render_widget(Paragraph::new(lines), inner);
}

fn draw_preview(f: &mut Frame, app: &mut App, area: Rect, blk: &ContextBlock) {
    let inner = Rect {
        x: area.x + 1,
        y: area.y + 1,
        width: area.width.saturating_sub(2),
        height: area.height.saturating_sub(2),
    };
    let position = preview_position(app, inner, blk.index);
    let hits = app.preview_hits(blk.index);
    let mut controls = vec![
        BorderControl::text(position),
        BorderControl::btn("e", "edit", false, ClickAction::InspectorEdit),
        BorderControl::btn("x", "remove", false, ClickAction::InspectorRemove),
    ];
    // Without room for these, two named buttons say more than four bare keys.
    if area.width >= 44 {
        controls.extend([
            BorderControl::btn("K", "↑", false, ClickAction::InspectorScrollUp),
            BorderControl::btn("J", "↓", false, ClickAction::InspectorScrollDown),
        ]);
    }
    let mut block = panel_with_controls(app, area, "content", false, controls);
    if !hits.is_empty() {
        let at = app.preview_match.min(hits.len() - 1) + 1;
        block = block.title_bottom(Line::styled(
            format!(" match {at} of {} ", hits.len()),
            Style::default().fg(MATCH_CURRENT),
        ));
    }
    if let (Some(edits), Some(target)) = (&app.proxy_edits, &blk.live_target)
        && edits.has_override(target)
    {
        block = block.title_bottom(Line::from(" replaced in future requests ").right_aligned());
    }
    f.render_widget(block, area);

    draw_preview_text(f, app, inner, blk.index);
}
