//! Building blocks shared by all views of either layout.

pub mod bars;
pub mod growth;
pub mod overlays;
pub mod preview;
pub mod session;
pub mod usage;

use crate::analysis::{APPROXIMATE, BudgetStats, build_waffle_grid};
use crate::model::{BlockCategory, SourceKind, Turn};
use crate::tui::app::{App, ClickAction};
use crate::tui::input::LineInput;
use crate::tui::text::{Query, clip, fold, highlight};
use crate::tui::theme::{
    BG_CANVAS, BG_PANEL, BG_SELECTED, BG_SELECTED_DIM, BORDER_DIM, BORDER_FOCUS, ERROR, KEY,
    TEXT_DIM, TEXT_MAIN, TEXT_MUTED, TEXT_TITLE, button_spans, cat_color, panel, thermal,
};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Clear, ListState, Paragraph};
use unicode_width::UnicodeWidthStr;

/// Compute total terminal cell width of a slice of `Span`s.
pub fn spans_width(spans: &[Span]) -> u16 {
    spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum::<usize>() as u16
}

/// Pad `left` so that `right` ends at `width`; `right` is dropped if both don't fit.
pub fn split_line<'a>(left: Vec<Span<'a>>, right: Vec<Span<'a>>, width: u16) -> Line<'a> {
    let used = spans_width(&left) + spans_width(&right);
    let mut spans = left;
    if used < width {
        spans.push(Span::raw(" ".repeat((width - used) as usize)));
        spans.extend(right);
    }
    Line::from(spans)
}

/// Something on the right of a panel's top border: a button, or at most one figure.
#[derive(Clone)]
pub struct BorderControl {
    key: Option<&'static str>,
    label: String,
    active: bool,
    action: Option<ClickAction>,
}

impl BorderControl {
    pub fn btn(
        key: &'static str,
        label: impl Into<String>,
        active: bool,
        action: ClickAction,
    ) -> Self {
        Self {
            key: Some(key),
            label: label.into(),
            active,
            action: Some(action),
        }
    }

    /// One choice of a group whose first member carries the key.
    pub fn choice(label: impl Into<String>, active: bool, action: ClickAction) -> Self {
        Self {
            key: None,
            label: label.into(),
            active,
            action: Some(action),
        }
    }

    pub fn text(label: impl Into<String>) -> Self {
        Self {
            key: None,
            label: label.into(),
            active: false,
            action: None,
        }
    }

    pub fn width(&self) -> u16 {
        spans_width(&self.spans(false))
    }

    fn spans(&self, hovered: bool) -> Vec<Span<'static>> {
        if self.action.is_none() {
            return vec![Span::styled(
                format!(" {} ", self.label),
                Style::default().fg(TEXT_DIM),
            )];
        }
        button_spans(self.key, &self.label, self.active, hovered, BG_PANEL)
    }
}

/// Drop what matters least until the controls fit: figures, then labels, then whole buttons.
fn fit_controls(mut controls: Vec<BorderControl>, room: u16) -> Vec<BorderControl> {
    let width = |controls: &[BorderControl]| -> u16 {
        controls.iter().map(|c| spans_width(&c.spans(false))).sum()
    };
    if width(&controls) > room {
        controls.retain(|c| c.action.is_some());
    }
    if width(&controls) > room {
        controls.retain(|c| c.key.is_some() || c.active);
    }
    // From the end, as the first ones matter most.
    for i in (0..controls.len()).rev() {
        if width(&controls) > room && !controls[i].active {
            controls[i].label.clear();
        }
    }
    while width(&controls) > room {
        controls.remove(0);
    }
    controls
}

/// A panel with `controls` on the right of its top border. Registers their hitboxes.
pub fn panel_with_controls(
    app: &mut App,
    area: Rect,
    title: &str,
    focused: bool,
    controls: Vec<BorderControl>,
) -> Block<'static> {
    // Corners, blanks around the title, and a stretch of border between title and controls.
    let room = area.width.saturating_sub(title.width() as u16 + 6);
    let controls = fit_controls(controls, room);
    let total: u16 = controls.iter().map(|c| spans_width(&c.spans(false))).sum();
    let mut x = area.right().saturating_sub(total + 2);
    let mut spans = Vec::new();
    for control in controls {
        let rect = Rect {
            x,
            y: area.y,
            width: spans_width(&control.spans(false)),
            height: 1,
        };
        spans.extend(control.spans(control.action.is_some() && app.is_hovered(rect)));
        if let Some(action) = control.action {
            app.hit_map.push_button(rect, action);
        }
        x += rect.width;
    }
    let block = panel(title, focused);
    if spans.is_empty() {
        return block;
    }
    let border = if focused { BORDER_FOCUS } else { BORDER_DIM };
    spans.push(Span::styled("─", Style::default().fg(border)));
    block.title_top(Line::from(spans).right_aligned())
}

/// Closes the popup on top.
pub fn close_button(label: &str) -> BorderControl {
    BorderControl::btn("esc", label, false, ClickAction::CloseModal)
}

// ── Numbers and names ────────────────────────────────────────────────────────

/// Three significant digits: `842`, `14.2k`, `142k`, `5.28B`.
pub fn short_tokens(n: u64) -> String {
    let (value, unit) = match n {
        0..=999 => return n.to_string(),
        1_000..=999_499 => (n as f64 / 1e3, "k"),
        999_500..=999_499_999 => (n as f64 / 1e6, "M"),
        _ => (n as f64 / 1e9, "B"),
    };
    let decimals = match value {
        v if v >= 99.95 => 0,
        v if v >= 9.995 => 1,
        _ => 2,
    };
    format!("{value:.decimals$}{unit}")
}

/// A context window size: `200k`, `1M`, `1.05M`.
pub fn window_size(n: u64) -> String {
    let short = short_tokens(n);
    let Some(unit) = short.chars().last().filter(char::is_ascii_alphabetic) else {
        return short;
    };
    let number = &short[..short.len() - 1];
    match number.contains('.') {
        true => {
            let number = number.trim_end_matches('0').trim_end_matches('.');
            format!("{number}{unit}")
        }
        false => short,
    }
}

/// `$14.37`, `$212`, `$2,892`, `$12.3k`.
pub fn money(usd: f64) -> String {
    match usd {
        v if v >= 9_999.5 => format!("${:.1}k", v / 1e3),
        v if v >= 999.5 => {
            let whole = v.round() as u64;
            format!("${},{:03}", whole / 1000, whole % 1000)
        }
        v if v >= 99.995 => format!("${v:.0}"),
        v => format!("${v:.2}"),
    }
}

/// Cost by `model`. Prices of anything but Claude come from a fallback table: `~$2.10`.
pub fn model_money(usd: f64, model: Option<&str>) -> String {
    let exact = usd == 0.0 || model.is_some_and(|m| m.starts_with("claude"));
    format!("{}{}", if exact { "" } else { "~" }, money(usd))
}

/// `12 requests`, `1 request`, `29.7k requests`.
pub fn count(n: u64, one: &str) -> String {
    format!("{} {one}{}", short_tokens(n), if n == 1 { "" } else { "s" })
}

pub fn age(at: chrono::DateTime<chrono::Utc>) -> String {
    crate::cli_render::human_age((chrono::Utc::now() - at).num_seconds().max(0))
}

pub fn cat_label(cat: BlockCategory) -> &'static str {
    match cat {
        BlockCategory::System => "System",
        BlockCategory::ToolDefs => "Tool defs",
        BlockCategory::User => "User",
        BlockCategory::Assistant => "Assistant",
        BlockCategory::Thinking => "Thinking",
        BlockCategory::ToolCall => "Tool calls",
        BlockCategory::ToolResult => "Tool results",
        BlockCategory::Attachment => "Attachments",
        BlockCategory::Unitemised => "Not itemised",
        BlockCategory::Other => "Other",
    }
}

/// One word per agent, for list columns.
pub fn agent_name(source: SourceKind) -> &'static str {
    match source {
        SourceKind::ClaudeCode => "claude",
        SourceKind::Codex => "codex",
        SourceKind::GeminiCli => "gemini",
        SourceKind::Antigravity => "antigravity",
        SourceKind::OpenCode => "opencode",
        SourceKind::AnthropicApi => "anthropic",
        SourceKind::OpenAiApi => "openai",
        SourceKind::GeminiApi => "gemini api",
        SourceKind::ProxyCapture => "proxy",
        SourceKind::GenericJson => "json",
        SourceKind::Demo => "demo",
    }
}

/// Say on the lower border of `block` when the figures in it are a scaled estimate.
pub fn note_approximate(block: Block<'static>, approximate: bool, width: u16) -> Block<'static> {
    if !approximate {
        return block;
    }
    let note = if APPROXIMATE.len() + 4 <= width as usize {
        APPROXIMATE.trim_end_matches('.')
    } else {
        "Total reported, split estimated"
    };
    block.title_bottom(Line::styled(
        format!(" {note} "),
        Style::default().fg(TEXT_DIM),
    ))
}

/// Model name without the vendor prefix that every row would repeat.
pub fn model_name(model: &str) -> &str {
    model.strip_prefix("claude-").unwrap_or(model)
}

// ── Context ribbon ───────────────────────────────────────────────────────────

fn window_ratio(tokens: usize, budget: &BudgetStats) -> f64 {
    tokens as f64 / budget.limit_tokens.max(budget.used_tokens).max(1) as f64
}

/// The context window as one row of cells: every category's share in its colour, free space
/// as dots, and a cut where the cached prefix ends.
pub fn ribbon(budget: &BudgetStats, width: usize) -> Line<'static> {
    let mut spans: Vec<Span> = build_waffle_grid(budget, width)
        .into_iter()
        .map(|cell| match cell {
            Some(cat) => Span::styled("█", Style::default().fg(cat_color(cat))),
            None => Span::styled("·", Style::default().fg(TEXT_MUTED)),
        })
        .collect();
    if budget.cache_hit_tokens > 0 && width > 0 {
        let at = (window_ratio(budget.cache_hit_tokens, budget) * width as f64).round() as usize;
        let cell = &mut spans[at.min(width - 1)];
        let style = if cell.content == "█" {
            // Dark on the category's own colour: a visible cut that keeps the cell's meaning.
            let color = cell.style.fg.unwrap_or(TEXT_TITLE);
            Style::default().fg(BG_CANVAS).bg(color)
        } else {
            Style::default().fg(TEXT_TITLE)
        };
        *cell = Span::styled("│", style.add_modifier(Modifier::BOLD));
    }
    Line::from(spans)
}

/// Swatch, name and size of each category, as many as fit, then what the cut in the ribbon
/// means.
pub fn ribbon_legend(budget: &BudgetStats, width: u16) -> Vec<Span<'static>> {
    let mut spans: Vec<Span> = Vec::new();
    let mut used = 0;
    let mut push = |item: Vec<Span<'static>>| {
        let item_width = spans_width(&item);
        if used + item_width <= width {
            used += item_width;
            spans.extend(item);
        }
    };
    for stat in budget.categories.iter().filter(|c| c.tokens > 0) {
        push(vec![
            Span::styled("■ ", Style::default().fg(cat_color(stat.category))),
            Span::styled(
                cat_label(stat.category).to_lowercase() + " ",
                Style::default().fg(TEXT_DIM),
            ),
            Span::styled(
                short_tokens(stat.tokens as u64) + "   ",
                Style::default().fg(TEXT_MAIN),
            ),
        ]);
    }
    if budget.cache_hit_tokens > 0 {
        push(vec![
            Span::styled("│ ", Style::default().fg(TEXT_TITLE)),
            Span::styled("cached up to here ", Style::default().fg(TEXT_DIM)),
            Span::styled(
                short_tokens(budget.cache_hit_tokens as u64),
                Style::default().fg(TEXT_MAIN),
            ),
        ]);
    }
    spans
}

/// The ribbon when only the fill level is known.
pub fn plain_ribbon(used: u64, limit: u64, width: usize) -> Line<'static> {
    let ratio = if limit == 0 {
        0.0
    } else {
        used as f64 / limit as f64
    };
    let filled = ((ratio.min(1.0) * width as f64).round() as usize).max(usize::from(used > 0));
    let filled = filled.min(width);
    Line::from(vec![
        Span::styled("█".repeat(filled), Style::default().fg(thermal(ratio))),
        Span::styled("·".repeat(width - filled), Style::default().fg(TEXT_MUTED)),
    ])
}

/// The ribbon reduced to a list column: `▕███▍   ▏ 48%`, always `width + 7` cells.
pub fn gauge(used: u64, limit: u64, width: usize) -> Vec<Span<'static>> {
    const EIGHTHS: [&str; 8] = ["", "▏", "▎", "▍", "▌", "▋", "▊", "▉"];
    if used == 0 || limit == 0 {
        return vec![Span::styled(
            format!("{:>w$}", "–", w = width + 7),
            Style::default().fg(TEXT_MUTED),
        )];
    }
    let ratio = used as f64 / limit as f64;
    let units = ((ratio.min(1.0) * (width * 8) as f64).round() as usize).max(1);
    let mut bar = "█".repeat(units / 8) + EIGHTHS[units % 8];
    bar += &" ".repeat(width - bar.width());
    let edge = Style::default().fg(TEXT_MUTED);
    vec![
        Span::styled("▕", edge),
        Span::styled(bar, Style::default().fg(thermal(ratio))),
        Span::styled("▏", edge),
        Span::styled(
            format!("{:>4.0}%", ratio * 100.0),
            Style::default().fg(TEXT_DIM),
        ),
    ]
}

// ── Search field, popups, messages ───────────────────────────────────────────

pub struct SearchBar<'a> {
    pub input: &'a LineInput,
    pub typing: bool,
    pub placeholder: &'a str,
    /// Match count shown on the right, in red if `nothing_found`.
    pub count: String,
    pub nothing_found: bool,
    pub focus: ClickAction,
    pub clear: ClickAction,
}

/// One-line search field: query on the left, match count on the right.
pub fn draw_search_bar(
    f: &mut Frame,
    hits: &mut crate::tui::app::HitMap,
    area: Rect,
    bar: SearchBar,
) {
    hits.push_button(area, bar.focus);
    let bg = if bar.typing {
        BG_SELECTED
    } else {
        BG_SELECTED_DIM
    };
    f.render_widget(Block::default().style(Style::default().bg(bg)), area);

    let clear_w = if bar.input.is_empty() { 0 } else { 7 };
    let count_w = bar.count.width() as u16;
    let count_x = area.right().saturating_sub(count_w + clear_w + 1);
    f.render_widget(
        Line::styled(
            bar.count,
            Style::default().fg(if bar.nothing_found { ERROR } else { TEXT_DIM }),
        ),
        Rect {
            x: count_x.max(area.x),
            width: count_w.min(area.width),
            ..area
        },
    );
    if clear_w > 0 && area.width > 16 {
        let button = Rect {
            x: area.right() - clear_w,
            width: clear_w,
            ..area
        };
        f.render_widget(
            Line::styled(" clear ", Style::default().fg(TEXT_DIM)),
            button,
        );
        hits.push_button(button, bar.clear);
    }

    let field = Rect {
        x: area.x + 3.min(area.width),
        width: count_x.saturating_sub(area.x + 4),
        ..area
    };
    f.render_widget(
        Line::styled(" / ", Style::default().fg(KEY).add_modifier(Modifier::BOLD)),
        area,
    );
    if field.width == 0 {
        return;
    }
    if bar.input.is_empty() {
        f.render_widget(
            Line::styled(bar.placeholder, Style::default().fg(TEXT_MUTED)),
            field,
        );
    }
    // Long queries scroll sideways so the cursor stays visible.
    let cursor = bar.input.before_cursor().width() as u16;
    let shift = cursor.saturating_sub(field.width - 1);
    f.render_widget(
        Paragraph::new(bar.input.text())
            .style(Style::default().fg(TEXT_TITLE))
            .scroll((0, shift)),
        field,
    );
    if bar.typing {
        f.set_cursor_position((field.x + cursor - shift, field.y));
    }
}

/// `text` clipped to `width` with search matches highlighted.
pub fn highlighted(text: &str, width: usize, query: &Query, style: Style) -> Vec<Span<'static>> {
    let text = clip(text, width);
    let hits = query.find(&fold(&text));
    highlight(&text, 0..text.len(), &hits, None, style)
        .into_iter()
        .map(|s| Span::styled(s.content.into_owned(), s.style))
        .collect()
}

/// Frame of a popup that lists `len` options below `anchor`; returns the area for its rows.
pub fn option_popup(
    f: &mut Frame,
    app: &mut App,
    screen: Rect,
    anchor: Rect,
    title: &str,
    len: usize,
) -> Rect {
    let width = 44.min(screen.width);
    let popup = Rect {
        x: anchor.x.min(screen.right().saturating_sub(width)),
        y: screen.y + 2,
        width,
        height: len as u16 + 2,
    }
    .intersection(screen);
    let block = panel_with_controls(app, popup, title, true, vec![close_button("close")]);
    let inner = block.inner(popup);
    f.render_widget(Clear, popup);
    f.render_widget(block, popup);
    app.hit_map.modal_bounds = Some(popup);
    inner
}

/// A message in place of content: what happened, then what to press. `[key]` marks shortcuts.
pub fn message(headline: &str, details: &[&str]) -> Vec<Line<'static>> {
    let mut lines = vec![Line::styled(
        format!(" {headline}"),
        Style::default().fg(TEXT_MAIN),
    )];
    for detail in details {
        let mut spans = vec![Span::raw(" ")];
        for (i, part) in detail.split(['[', ']']).enumerate() {
            let style = if i % 2 == 1 {
                Style::default().fg(KEY).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(TEXT_DIM)
            };
            spans.push(Span::styled(part.to_string(), style));
        }
        lines.push(Line::from(spans));
    }
    lines
}

pub fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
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

/// Centered popup of the given size, leaving a margin of canvas around it.
pub fn sized_rect(width: u16, height: u16, area: Rect) -> Rect {
    let width = width.min(area.width.saturating_sub(2));
    let height = height.min(area.height.saturating_sub(2));
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

/// Column width for 1-based block numbers in `turn`, with a blank after the longest.
pub fn index_width(turn: &Turn) -> usize {
    (turn.blocks.len().to_string().len() + 1).max(3)
}

/// What [`draw_list`] needs to know about a list besides its rows.
pub struct ListSpec {
    pub area: Rect,
    pub len: usize,
    pub selected: usize,
    /// Unfocused lists keep their selection and scroll offset, just drawn subdued.
    pub focused: bool,
    pub row_height: u16,
}

/// Draw a scrollable list, building only the rows that are visible.
///
/// The offset lives in `state` and moves just enough to keep the selection in view, so
/// losing focus or gaining rows never makes a list jump. A scrollbar is drawn over the
/// panel border right of `area` when the list overflows.
pub fn draw_list<'a>(
    f: &mut Frame,
    state: &mut ListState,
    spec: ListSpec,
    row: impl Fn(usize) -> Text<'a>,
) {
    let ListSpec {
        area,
        len,
        selected,
        focused,
        row_height,
    } = spec;
    if area.is_empty() {
        return;
    }
    if len == 0 {
        *state = ListState::default();
        return;
    }
    let selected = selected.min(len - 1);
    let visible = (area.height / row_height).max(1) as usize;
    let offset = state
        .offset()
        .clamp((selected + 1).saturating_sub(visible), selected)
        .min(len.saturating_sub(visible));
    *state.offset_mut() = offset;
    state.select(Some(selected));

    let highlight = if focused {
        Style::default()
            .bg(BG_SELECTED)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().bg(BG_SELECTED_DIM)
    };
    let mut y = area.y;
    for idx in offset..len {
        if y >= area.bottom() {
            break;
        }
        let rect = Rect {
            y,
            height: row_height.min(area.bottom() - y),
            ..area
        };
        f.render_widget(row(idx), rect);
        if idx == selected {
            f.buffer_mut().set_style(rect, highlight);
        }
        y += row_height;
    }
    draw_scrollbar(f, area, offset, visible, len, focused);
}

/// Scrollbar thumb on the border column directly right of `area`; nothing if all fits.
pub fn draw_scrollbar(
    f: &mut Frame,
    area: Rect,
    offset: usize,
    visible: usize,
    len: usize,
    focused: bool,
) {
    let height = area.height as usize;
    if len <= visible || height < 3 {
        return;
    }
    let thumb = (height * visible / len).clamp(1, height - 1);
    let travel = height - thumb;
    let max_offset = len - visible;
    // Round so the thumb touches an end only when the list does.
    let top = match offset.min(max_offset) {
        0 => 0,
        o if o == max_offset => travel,
        o => (travel * o / max_offset).clamp(1.min(travel), travel.saturating_sub(1).max(1)),
    };
    let color = if focused { BORDER_FOCUS } else { BORDER_DIM };
    for i in top..top + thumb {
        let position = (area.right(), area.y + i as u16);
        if let Some(cell) = f.buffer_mut().cell_mut(position) {
            cell.set_symbol("┃").set_style(Style::default().fg(color));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_stay_short() {
        let tokens = [
            (842, "842"),
            (1_000, "1.00k"),
            (14_240, "14.2k"),
            (142_400, "142k"),
            (999_600, "1.00M"),
            (10_020_000, "10.0M"),
            (5_280_000_000, "5.28B"),
        ];
        for (n, want) in tokens {
            assert_eq!(short_tokens(n), want);
        }
        let windows = [(200_000, "200k"), (1_000_000, "1M"), (1_047_576, "1.05M")];
        for (n, want) in windows {
            assert_eq!(window_size(n), want);
        }
        let costs = [
            (14.371, "$14.37"),
            (212.4, "$212"),
            (2_892.3, "$2,892"),
            (12_345.0, "$12.3k"),
        ];
        for (usd, want) in costs {
            assert_eq!(money(usd), want);
        }
        assert_eq!(model_money(2.1, Some("gpt-6")), "~$2.10");
        assert_eq!(model_money(2.1, Some("claude-opus-5-5")), "$2.10");
    }

    #[test]
    fn gauges_and_ribbons_fill_their_width() {
        for used in [0, 1, 40, 99, 100, 250] {
            assert_eq!(spans_width(&gauge(used, 100, 8)), 15, "{used}");
            assert_eq!(plain_ribbon(used, 100, 30).width(), 30);
        }
        let session = crate::demo::build_demo_session();
        for turn in &session.turns {
            let budget = crate::analysis::compute_budget(&session, turn);
            let cells = ribbon(&budget, 60);
            assert_eq!(cells.width(), 60);
            let cuts = cells.spans.iter().filter(|s| s.content == "│").count();
            assert_eq!(cuts, usize::from(budget.cache_hit_tokens > 0));
            assert!(spans_width(&ribbon_legend(&budget, 40)) <= 40);
        }
    }

    #[test]
    fn controls_shrink_to_the_border() {
        let mut app = App::new(crate::demo::build_demo_session(), None, None);
        for width in 0..80 {
            app.hit_map.clear();
            let controls = vec![
                BorderControl::btn("a", "this project", false, ClickAction::ToggleHelp),
                BorderControl::choice("everything", true, ClickAction::ToggleHelp),
                BorderControl::text("12 things"),
            ];
            let area = Rect::new(5, 0, width, 3);
            panel_with_controls(&mut app, area, "usage", false, controls);
            for (r, _) in &app.hit_map.buttons {
                assert!(r.x > area.x && r.right() < area.right(), "{width}: {r:?}");
            }
        }
        assert_eq!(app.hit_map.buttons.len(), 2);
    }
}
