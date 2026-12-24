//! Behaviour of the whole TUI: keys in, state and rendered cells out.

use super::*;
use crate::demo::build_demo_session;
use crate::model::{BlockCategory, ContextBlock, Session, Turn};
use crate::tui::app::{OverviewFocus, StatusKind};
use crate::tui::derived::tool_usage;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::time::Duration;

pub(super) struct Tui {
    pub(super) app: App,
    pub(super) term: Terminal<TestBackend>,
    pub(super) frames: usize,
}

fn classic() -> Launch {
    Launch {
        ui: Ui::Classic,
        ..Launch::default()
    }
}

impl Tui {
    pub(super) fn new(session: Session) -> Self {
        let mut tui = Self {
            app: App::new(session, None, None),
            term: Terminal::new(TestBackend::new(120, 36)).unwrap(),
            frames: 0,
        };
        tui.settle();
        tui
    }

    /// Same as one pass of the event loop's drawing step.
    pub(super) fn settle(&mut self) {
        if self.app.take_dirty() {
            self.term.draw(|f| draw(f, &mut self.app)).unwrap();
            self.frames += 1;
        }
    }

    pub(super) fn press_with(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        handle_event(&mut self.app, Event::Key(KeyEvent::new(code, modifiers)));
        self.settle();
    }

    pub(super) fn press(&mut self, code: KeyCode) {
        self.press_with(code, KeyModifiers::NONE);
    }

    pub(super) fn ctrl(&mut self, c: char) {
        self.press_with(KeyCode::Char(c), KeyModifiers::CONTROL);
    }

    pub(super) fn type_keys(&mut self, keys: &str) {
        for c in keys.chars() {
            self.press(KeyCode::Char(c));
        }
    }

    pub(super) fn mouse_to(&mut self, column: u16, row: u16) {
        let kind = MouseEventKind::Moved;
        let modifiers = KeyModifiers::NONE;
        handle_event(
            &mut self.app,
            Event::Mouse(MouseEvent {
                kind,
                column,
                row,
                modifiers,
            }),
        );
        self.settle();
    }

    pub(super) fn screen(&self) -> String {
        let buffer = self.term.backend().buffer();
        let width = buffer.area.width as usize;
        buffer
            .content
            .chunks(width)
            .map(|row| row.iter().map(|c| c.symbol()).collect::<String>() + "\n")
            .collect()
    }

    /// Poll like the event loop until the current load finished.
    pub(super) fn finish_loading(&mut self) {
        let start = Instant::now();
        while self.app.loading.is_some() {
            assert!(start.elapsed() < Duration::from_secs(20), "load hangs");
            std::thread::sleep(Duration::from_millis(5));
            self.app.poll_background();
        }
        self.settle();
    }
}

pub(super) fn block(category: BlockCategory, label: &str, content: &str) -> ContextBlock {
    ContextBlock::new(category, "user", label, content, content.len() / 4 + 1)
}

/// One turn: `alpha` (2 needles), `needle by name` (0), a read of `src/lib.rs` (1), a long
/// block with its only needle near the end.
pub(super) fn searchable() -> Session {
    let mut read = block(BlockCategory::ToolResult, "gamma", "x\nNeedle\ty");
    read.tool_name = Some("Read".into());
    read.file_path = Some("src/lib.rs".into());
    let long = "filler line\n".repeat(300) + "the needle\n" + &"tail\n".repeat(20);
    let mut turn = Turn::new(1);
    turn.blocks = vec![
        block(BlockCategory::User, "alpha", "needle one\nNEEDLE two"),
        block(BlockCategory::User, "needle by name", "nothing here"),
        read,
        block(BlockCategory::Assistant, "delta", &long),
    ];
    let mut session = build_demo_session();
    session.turns = vec![turn];
    crate::analysis::finalize_session(&mut session);
    session
}

fn search(tui: &mut Tui, query: &str) {
    tui.press(KeyCode::Char('4'));
    tui.press(KeyCode::Char('/'));
    tui.type_keys(query);
    tui.press(KeyCode::Enter);
}

fn shown_blocks(app: &App) -> Vec<usize> {
    app.inspector_view().rows.iter().map(|r| r.block).collect()
}

#[test]
fn draws_only_when_something_changed() {
    let mut tui = Tui::new(build_demo_session());
    assert_eq!(tui.frames, 1);

    // Time passing, unbound keys and focus events draw nothing.
    tui.app.poll_background();
    tui.app.tick(Instant::now());
    tui.settle();
    tui.press(KeyCode::Char('z'));
    tui.press(KeyCode::Esc);
    handle_event(&mut tui.app, Event::FocusGained);
    tui.settle();
    assert_eq!(tui.frames, 1);
    assert_eq!(
        tui.app.next_wake(Instant::now()),
        None,
        "sleeps until input"
    );

    tui.press(KeyCode::Char('j'));
    assert_eq!(tui.frames, 2);
    handle_event(&mut tui.app, Event::Resize(100, 30));
    tui.settle();
    assert_eq!(tui.frames, 3);
}

#[test]
fn mouse_motion_draws_only_when_the_hovered_button_changes() {
    let mut tui = Tui::new(build_demo_session());
    tui.mouse_to(60, 20);
    tui.mouse_to(61, 21);
    assert_eq!(tui.frames, 1, "nothing hoverable there");
    let (tab, _) = tui.app.hit_map.buttons[1];
    tui.mouse_to(tab.x, tab.y);
    assert_eq!(tui.frames, 2);
    tui.mouse_to(tab.x + 1, tab.y);
    assert_eq!(tui.frames, 2, "same button");
    tui.mouse_to(60, 20);
    assert_eq!(tui.frames, 3, "left the button");
}

#[test]
fn status_messages_expire_and_errors_look_different() {
    let mut tui = Tui::new(build_demo_session());
    tui.app.notify_error("it broke");
    tui.settle();
    assert!(tui.screen().contains("error: it broke"));
    assert_eq!(tui.app.status.as_ref().unwrap().kind, StatusKind::Error);

    let now = Instant::now();
    let wake = tui.app.next_wake(now).expect("wakes to expire the message");
    tui.app.tick(now);
    assert!(tui.app.status.is_some());
    tui.app.tick(now + wake);
    tui.settle();
    assert!(!tui.screen().contains("it broke"));
}

#[test]
fn derived_data_is_reused_until_its_inputs_change() {
    let mut tui = Tui::new(build_demo_session());
    for tab in ['1', '2', '3', '4', '5'] {
        tui.press(KeyCode::Char(tab));
    }
    let misses = |app: &App| {
        let d = &app.derived;
        [
            d.timeline.misses(),
            d.budget.misses(),
            d.lint.misses(),
            d.tree_root.misses(),
            d.tree_rows.misses(),
            d.diff.misses(),
            d.inspector.misses(),
        ]
    };
    let warm = misses(&tui.app);
    assert_eq!(warm, [1; 7]);
    for tab in ['1', '2', '4', '5'] {
        tui.press(KeyCode::Char(tab));
        tui.press(KeyCode::Down);
        tui.press(KeyCode::Up);
    }
    assert_eq!(misses(&tui.app), warm, "browsing recomputes nothing");

    // Folding a node touches only the flattened rows.
    tui.press(KeyCode::Char('2'));
    tui.press(KeyCode::Char('h'));
    assert_eq!(misses(&tui.app), [1, 1, 1, 1, 2, 1, 1]);

    // A filter change touches only the block list.
    tui.press(KeyCode::Char('4'));
    tui.type_keys("fr");
    assert_eq!(misses(&tui.app), [1, 1, 1, 1, 2, 1, 2]);

    // Another turn invalidates per-turn values, not the timeline.
    tui.press(KeyCode::Char('['));
    tui.press(KeyCode::Char('1'));
    let after_turn = misses(&tui.app);
    assert_eq!(after_turn[0], 1);
    assert_eq!(after_turn[1], 2);

    // An edit invalidates everything.
    let before = tui.app.timeline()[tui.app.active_turn_idx].total_tokens;
    tui.press(KeyCode::Char('4'));
    tui.press(KeyCode::Char('x'));
    tui.press(KeyCode::Enter);
    let after = tui.app.timeline()[tui.app.active_turn_idx].total_tokens;
    assert_eq!(tui.app.derived.timeline.misses(), 2);
    assert!(after < before);
}

#[test]
fn tool_usage_stand_in_yields_the_same_tree() {
    let session = build_demo_session();
    let stub = tool_usage(&session);
    for turn in &session.turns {
        let rows = |s: &Session| {
            let root = crate::analysis::build_token_tree(s, turn);
            crate::analysis::flatten_tree(&root, &crate::analysis::all_expanded_ids(&root), 0, 9)
                .iter()
                .map(|r| format!("{} {:?}", r.id, r.badge))
                .collect::<Vec<String>>()
        };
        assert_eq!(rows(&session), rows(&stub));
    }
}

#[test]
fn search_covers_all_fields_and_ands_terms() {
    let mut tui = Tui::new(searchable());
    search(&mut tui, "needle");
    assert_eq!(shown_blocks(&tui.app), [0, 1, 2, 3]);
    assert_eq!(tui.app.inspector_view().total_hits, 4);
    assert!(tui.screen().contains("4 blocks · 4 matches"));

    for (query, expected) in [
        ("needle read", vec![2]), // content + tool name
        ("LIB.rs", vec![2]),      // path
        ("alpha two", vec![0]),   // label + content
        ("alpha lib", vec![]),
    ] {
        tui.press(KeyCode::Esc);
        assert!(tui.app.inspector_search.is_empty());
        search(&mut tui, query);
        assert_eq!(shown_blocks(&tui.app), expected, "{query}");
    }
    assert!(tui.screen().contains("no matches"));
}

#[test]
fn search_field_keys() {
    let mut tui = Tui::new(searchable());
    tui.press(KeyCode::Char('4'));
    tui.press(KeyCode::Char('/'));
    handle_event(&mut tui.app, Event::Paste("needle\n".into()));
    tui.settle();
    assert_eq!(tui.app.inspector_search.text(), "needle ");
    tui.press(KeyCode::Down);
    tui.ctrl('n');
    tui.ctrl('p');
    assert_eq!(tui.app.inspector_selected, 1);
    assert!(tui.app.search_input_active);

    // Enter keeps query and selection; the first Esc in the list clears the query but
    // stays on the block.
    tui.press(KeyCode::Down);
    tui.press(KeyCode::Enter);
    assert!(!tui.app.search_input_active);
    assert_eq!(tui.app.selected_block(), Some(2));
    tui.press(KeyCode::Char('/'));
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.inspector_search.text(), "needle ");
    tui.press(KeyCode::Esc);
    assert!(tui.app.inspector_search.is_empty());
    assert_eq!(tui.app.selected_block(), Some(2));

    tui.press(KeyCode::Char('/'));
    tui.type_keys("one two");
    tui.ctrl('w');
    assert_eq!(tui.app.inspector_search.text(), "one ");
    tui.ctrl('u');
    assert!(tui.app.inspector_search.is_empty());
}

#[test]
fn match_navigation_rolls_over_between_blocks() {
    let mut tui = Tui::new(searchable());
    search(&mut tui, "needle");
    let at = |tui: &Tui| (tui.app.selected_block().unwrap(), tui.app.preview_match);
    assert_eq!(at(&tui), (0, 0));
    assert!(tui.screen().contains("match 1 of 2"));
    let mut seen = Vec::new();
    for _ in 0..4 {
        tui.press(KeyCode::Char('n'));
        seen.push(at(&tui));
    }
    // Block 1 only matches by label, so there is nothing to stop at in its content.
    assert_eq!(seen, [(0, 1), (2, 0), (3, 0), (0, 0)]);
    tui.press(KeyCode::Char('N'));
    assert_eq!(at(&tui), (3, 0));
    tui.press(KeyCode::Char('N'));
    tui.press(KeyCode::Char('N'));
    assert_eq!(at(&tui), (0, 1), "enters a block at its last match");
}

#[test]
fn preview_scrolls_to_the_first_match_of_a_selected_block() {
    let mut tui = Tui::new(searchable());
    search(&mut tui, "needle");
    tui.press(KeyCode::End);
    assert_eq!(tui.app.selected_block(), Some(3));
    let height = tui.app.hit_map.inspector_preview.unwrap().height as usize;
    let visible = tui.app.inspector_scroll..tui.app.inspector_scroll + height;
    assert!(visible.contains(&300), "line 301 not in {visible:?}");
    assert!(tui.screen().contains("the needle"));
}

#[test]
fn preview_expands_tabs_and_clamps_scrolling() {
    let mut tui = Tui::new(searchable());
    tui.press(KeyCode::Char('4'));
    tui.press(KeyCode::Down);
    tui.press(KeyCode::Down);
    assert!(tui.screen().contains("Needle    y"));
    // Short content can't scroll at all.
    tui.press(KeyCode::PageDown);
    tui.press(KeyCode::Char('J'));
    assert_eq!(tui.app.inspector_scroll, 0);

    tui.press(KeyCode::Down);
    let height = tui.app.hit_map.inspector_preview.unwrap().height as usize;
    let end = 321 - height;
    tui.press(KeyCode::Char('G'));
    assert_eq!(tui.app.inspector_scroll, end);
    assert!(tui.screen().contains("–321 of 321"));
    tui.press(KeyCode::Char(' '));
    assert_eq!(tui.app.inspector_scroll, end);
    tui.press(KeyCode::Char('K'));
    assert_eq!(tui.app.inspector_scroll, end - 6);
    tui.ctrl('u');
    assert_eq!(tui.app.inspector_scroll, end - 6 - height / 2);
    tui.press(KeyCode::Char('g'));
    assert_eq!(tui.app.inspector_scroll, 0);
}

#[test]
fn filter_picker_lists_counts_and_applies_choices() {
    let mut tui = Tui::new(searchable());
    tui.press(KeyCode::Char('4'));
    tui.press(KeyCode::Char('f'));
    let screen = tui.screen();
    let row = |name: &str| screen.lines().find(|l| l.contains(name)).unwrap();
    assert!(row("r   Tool results").contains(" 1 block "), "{screen}");
    assert!(row("e   Errors").contains(" 0 blocks "), "{screen}");

    tui.type_keys("r");
    assert_eq!(tui.app.inspector_filter, InspectorFilter::ToolResults);
    assert_eq!(tui.app.filter_picker, None);
    assert_eq!(shown_blocks(&tui.app), [2]);

    // Reopens on the active filter; arrows and Enter work, Esc changes nothing.
    tui.type_keys("fj");
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.inspector_filter, InspectorFilter::ToolResults);
    tui.type_keys("fk");
    tui.press(KeyCode::Enter);
    assert_eq!(tui.app.inspector_filter, InspectorFilter::All);
    assert_eq!(
        tui.app.selected_block(),
        Some(2),
        "keeps the block selected"
    );

    let keys: std::collections::HashSet<char> =
        InspectorFilter::ALL.iter().map(|f| f.key()).collect();
    assert_eq!(
        keys.len(),
        InspectorFilter::ALL.len(),
        "shortcuts are unique"
    );
}

#[test]
fn motions_page_and_clamp() {
    assert_eq!(Motion::By(-1).apply(0, 10, 99), 0);
    assert_eq!(Motion::Page(1).apply(0, 10, 99), 9);
    assert_eq!(Motion::Page(1).apply(95, 10, 99), 99);
    assert_eq!(Motion::HalfPage(-1).apply(20, 10, 99), 15);
    assert_eq!(Motion::Bottom.apply(3, 10, 99), 99);
    assert_eq!(
        Motion::Page(1).apply(0, 1, 5),
        1,
        "tiny panes still advance"
    );
    assert_eq!(Motion::By(1).apply(50, 10, 5), 5, "stale positions recover");
}

#[test]
fn every_list_supports_paging() {
    let mut tui = Tui::new(build_demo_session());
    let blocks = tui.app.current_turn().unwrap().blocks.len();
    tui.press(KeyCode::Char('G'));
    assert_eq!(tui.app.overview_heavy_selected, blocks - 1);
    tui.press(KeyCode::Home);
    assert_eq!(tui.app.overview_heavy_selected, 0);

    tui.press(KeyCode::Char('2'));
    tui.press(KeyCode::Char('+'));
    let page = tui.app.hit_map.tree_list.unwrap().height as usize;
    assert!(tui.app.tree_rows().len() > page);
    tui.press(KeyCode::PageDown);
    assert_eq!(tui.app.tree_selected, page - 1);
    tui.ctrl('u');
    assert_eq!(tui.app.tree_selected, page - 1 - page / 2);

    tui.press(KeyCode::Char('3'));
    tui.press(KeyCode::Char('g'));
    assert_eq!(tui.app.active_turn_idx, 0);

    tui.press(KeyCode::Char('4'));
    tui.press(KeyCode::End);
    let rows = tui.app.inspector_view().rows.len();
    assert_eq!(tui.app.inspector_selected, rows - 1);
}

#[test]
fn unfocused_lists_keep_their_scroll_offset() {
    let mut tui = Tui::new(build_demo_session());
    tui.term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    tui.press(KeyCode::End);
    let offset = tui.app.overview_heavy_state.offset();
    assert!(offset > 0);
    tui.press(KeyCode::Char('p'));
    assert_eq!(tui.app.overview_focus, OverviewFocus::Categories);
    assert_eq!(tui.app.overview_heavy_state.offset(), offset);
}

#[test]
fn jumps_can_be_undone() {
    let mut tui = Tui::new(build_demo_session());
    // The user has a search and a filter in the Inspector...
    search(&mut tui, "cargo");
    tui.type_keys("fr");
    let (filter, row) = (tui.app.inspector_filter, tui.app.inspector_selected);
    // ...and jumps there from the tree.
    tui.press(KeyCode::Char('2'));
    tui.press(KeyCode::Char('+'));
    tui.press(KeyCode::Down);
    tui.press(KeyCode::Down);
    tui.press(KeyCode::Down);
    let selected = tui.app.tree_selected;
    tui.press(KeyCode::Enter);
    assert_eq!(tui.app.tab, ActiveTab::Inspector);
    assert!(tui.app.inspector_search.is_empty());
    assert!(tui.screen().contains("back to tree"));

    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.tab, ActiveTab::Tree);
    assert_eq!(tui.app.tree_selected, selected);
    assert_eq!(tui.app.inspector_search.text(), "cargo");
    assert_eq!(tui.app.inspector_filter, filter);
    assert_eq!(tui.app.inspector_selected, row);
    assert_eq!(tui.app.back_target(), None);

    // Even after wandering to another turn.
    let turn = tui.app.active_turn_idx;
    tui.press(KeyCode::Enter);
    tui.press(KeyCode::Char('['));
    tui.press(KeyCode::Backspace);
    assert_eq!(tui.app.active_turn_idx, turn);
    assert_eq!(tui.app.tree_selected, selected);

    // Switching views by hand forgets the way back.
    tui.press(KeyCode::Enter);
    tui.press(KeyCode::Char('1'));
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.tab, ActiveTab::Overview);
}

#[test]
fn background_load_replaces_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chat.json");
    std::fs::write(
        &path,
        r#"{"messages":[{"role":"user","content":"hello"},{"role":"assistant","content":"hi"}]}"#,
    )
    .unwrap();
    let mut tui = Tui::new(build_demo_session());
    search(&mut tui, "cargo");
    tui.app.start_loading(path, "my chat");
    tui.settle();
    assert!(tui.screen().contains("my chat"));
    assert!(
        tui.app.next_wake(Instant::now()).is_some(),
        "the spinner moves"
    );
    tui.press(KeyCode::Char('1'));
    assert_eq!(tui.app.tab, ActiveTab::Inspector, "overlay swallows keys");
    tui.finish_loading();
    assert_eq!(tui.app.session.turns.len(), 1);
    assert_eq!(tui.app.active_turn_idx, 0);
    assert!(tui.app.inspector_search.is_empty());
    assert!(tui.screen().contains("Loaded 1 turn"));
}

#[test]
fn background_load_failure_and_cancel_keep_the_session() {
    let mut tui = Tui::new(build_demo_session());
    tui.app.start_loading("/no/such/file.json".into(), "ghost");
    tui.finish_loading();
    let status = tui.app.status.clone().unwrap();
    assert_eq!(status.kind, StatusKind::Error);
    assert!(
        status.text.starts_with("cannot be read: "),
        "{}",
        status.text
    );
    assert_eq!(tui.app.session.turns.len(), 7);

    tui.app.start_loading("/no/such/file.json".into(), "ghost");
    tui.press(KeyCode::Esc);
    assert!(tui.app.loading.is_none());
    std::thread::sleep(Duration::from_millis(50));
    tui.app.poll_background();
    assert_eq!(tui.app.status.unwrap().kind, StatusKind::Info);
}

#[tokio::test]
async fn live_updates_arrive_through_the_feed() {
    let full = build_demo_session();
    let mut partial = full.clone();
    partial.turns.truncate(3);
    let (tx, rx) = watch::channel(partial.clone());
    let mut app = App::new(partial, Some("WATCH".into()), None);
    app.live_feed = Some(LiveFeed::spawn(rx, Waker::default()));
    app.take_dirty();
    tx.send(full).unwrap();
    for _ in 0..200 {
        app.poll_background();
        if app.session.turns.len() == 7 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(app.active_turn_idx, 6);
    assert_eq!(app.timeline().len(), 7);
    assert!(app.take_dirty());
}

#[test]
fn live_update_with_fewer_turns_stays_in_bounds() {
    let mut tui = Tui::new(build_demo_session());
    tui.app.auto_follow = false;
    let mut shorter = build_demo_session();
    shorter.turns.truncate(2);
    tui.app.apply_live_update(shorter);
    tui.settle();
    assert_eq!(tui.app.active_turn_idx, 1);
    for tab in ['2', '3', '4', '5'] {
        tui.press(KeyCode::Char(tab));
        tui.press(KeyCode::Down);
    }
}

// ── Home, Sessions and following files, on a made-up machine ─────────────────

/// A home directory with agent transcripts; nothing outside it is ever read.
pub(super) struct Machine {
    pub(super) tmp: tempfile::TempDir,
}

impl Machine {
    pub(super) fn new() -> Self {
        static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        // Paths are searched too, and random letters would match a short query now and then.
        let nth = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let micros = chrono::Utc::now().timestamp_subsec_micros();
        let name = format!("{micros}-{nth}");
        let mut dir = tempfile::Builder::new();
        let dir = dir.prefix(&name).rand_bytes(0).tempdir();
        Self { tmp: dir.unwrap() }
    }

    /// Two projects: `app` with three sessions and a subagent, `lib` with one by Codex.
    pub(super) fn with_sessions() -> Self {
        let m = Self::new();
        let day = 24 * 60;
        m.claude("app", "a-new", 0, "Fix the parser", 40_000);
        m.claude("app", "a-mid", 2 * day, "Write zebra docs", 90_000);
        m.claude("app", "a-old", 20 * day, "Set up CI", 10_000);
        m.claude(
            "app",
            "a-mid/subagents/agent-1",
            2 * day,
            "Look around",
            5_000,
        );
        m.codex("lib", "b-one", day, "Parser for lib");
        m
    }

    pub(super) fn dir(&self, name: &str) -> std::path::PathBuf {
        let dir = self.tmp.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Write a transcript that looks untouched since its newest record.
    pub(super) fn write(
        &self,
        path: &std::path::Path,
        minutes_ago: u64,
        lines: &[serde_json::Value],
    ) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(path, text).unwrap();
        let at = std::time::SystemTime::now() - Duration::from_secs(minutes_ago * 60);
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_modified(at).unwrap();
    }

    pub(super) fn claude_path(&self, project: &str, id: &str) -> std::path::PathBuf {
        let folder: String = (self.dir(project).to_str().unwrap().chars())
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let root = self.tmp.path().join(".claude/projects");
        root.join(folder).join(format!("{id}.jsonl"))
    }

    /// One prompt and `requests` answers, the last one `minutes_ago`.
    pub(super) fn claude_lines(
        &self,
        project: &str,
        minutes_ago: u64,
        prompt: &str,
        tokens: u64,
        requests: usize,
    ) -> Vec<serde_json::Value> {
        let cwd = self.dir(project);
        let at = (chrono::Utc::now() - chrono::TimeDelta::minutes(minutes_ago as i64)).to_rfc3339();
        let mut lines = vec![
            serde_json::json!({"type": "user", "timestamp": at, "cwd": cwd,
            "gitBranch": "feature-x",
            "message": {"role": "user", "content": prompt}}),
        ];
        lines.extend((0..requests).map(|i| {
            serde_json::json!({"type": "assistant", "timestamp": at, "cwd": cwd,
                "gitBranch": "feature-x",
                "message": {"id": format!("m{i}"), "model": "claude-opus-5-6", "role": "assistant",
                    "content": [{"type": "text", "text": format!("answer {i}")}],
                    "usage": {"input_tokens": 100, "cache_read_input_tokens": tokens,
                        "cache_creation_input_tokens": 0, "output_tokens": 50}}})
        }));
        lines
    }

    pub(super) fn claude(
        &self,
        project: &str,
        id: &str,
        minutes_ago: u64,
        prompt: &str,
        tokens: u64,
    ) {
        let lines = self.claude_lines(project, minutes_ago, prompt, tokens, 1);
        self.write(&self.claude_path(project, id), minutes_ago, &lines);
    }

    pub(super) fn codex(&self, project: &str, id: &str, minutes_ago: u64, prompt: &str) {
        let at = (chrono::Utc::now() - chrono::TimeDelta::minutes(minutes_ago as i64)).to_rfc3339();
        let path = self
            .tmp
            .path()
            .join(format!(".codex/sessions/2026/{id}.jsonl"));
        let usage = serde_json::json!({"input_tokens": 700, "cached_input_tokens": 200,
            "output_tokens": 30, "total_tokens": 730});
        self.write(
            &path,
            minutes_ago,
            &[
                serde_json::json!({"timestamp": at, "type": "session_meta",
                    "payload": {"id": id, "cwd": self.dir(project)}}),
                serde_json::json!({"timestamp": at, "type": "turn_context",
                    "payload": {"model": "gpt-5"}}),
                serde_json::json!({"timestamp": at, "type": "event_msg",
                    "payload": {"type": "user_message", "message": prompt}}),
                serde_json::json!({"timestamp": at, "type": "event_msg",
                    "payload": {"type": "token_count", "info": {"total_token_usage": usage,
                        "last_token_usage": usage, "model_context_window": 200_000}}}),
            ],
        );
    }

    pub(super) fn library(&self, cwd: &str) -> Library {
        Library::new(Some(LibraryConfig {
            roots: crate::usage::roots::SessionRoots::from_home(self.tmp.path()),
            cache: None,
            cwd: self.dir(cwd),
        }))
    }

    /// `cviz` started in `cwd` without arguments, before any background work is done.
    pub(super) fn launch(&self, cwd: &str, size: (u16, u16)) -> Tui {
        let mut tui = Tui {
            app: start(classic(), self.library(cwd), Waker::default()),
            term: Terminal::new(TestBackend::new(size.0, size.1)).unwrap(),
            frames: 0,
        };
        tui.settle();
        tui
    }

    /// Same, with everything read.
    pub(super) fn open(&self, cwd: &str, size: (u16, u16)) -> Tui {
        let mut tui = self.launch(cwd, size);
        tui.wait_for("startup", |app| {
            !app.library.is_scanning() && app.preload.is_none()
        });
        tui
    }
}

impl Tui {
    pub(super) fn wait_for(&mut self, what: &str, done: impl Fn(&App) -> bool) {
        let start = Instant::now();
        while !done(&self.app) {
            assert!(start.elapsed() < Duration::from_secs(20), "no {what}");
            std::thread::sleep(Duration::from_millis(5));
            self.app.poll_background();
        }
        self.settle();
    }

    pub(super) fn resize(&mut self, width: u16, height: u16) {
        self.term.backend_mut().resize(width, height);
        handle_event(&mut self.app, Event::Resize(width, height));
        self.settle();
    }

    pub(super) fn click(&mut self, column: u16, row: u16) {
        handle_event(
            &mut self.app,
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column,
                row,
                modifiers: KeyModifiers::NONE,
            }),
        );
        self.settle();
    }

    /// Click a button, checking that it is drawn where its hitbox is.
    pub(super) fn click_button(&mut self, action: ClickAction, label: &str) {
        let (rect, _) = *(self.app.hit_map.buttons.iter())
            .find(|(_, a)| *a == action)
            .unwrap_or_else(|| panic!("no button for {action:?}"));
        let row = self
            .screen()
            .lines()
            .nth(rect.y as usize)
            .unwrap()
            .to_string();
        let drawn: String = (row.chars().skip(rect.x as usize))
            .take(rect.width as usize)
            .collect();
        assert!(drawn.contains(label), "{action:?} drawn as {drawn:?}");
        self.click(rect.x + rect.width / 2, rect.y);
    }

    /// Titles in the browser from top to bottom, with projects as `[name]`.
    pub(super) fn listed(&self) -> Vec<String> {
        use crate::tui::browser::BrowserRow;
        let view = self.app.browser_view();
        let name = |row: &BrowserRow| match row {
            BrowserRow::Session(i) => self.app.library.sessions()[*i].title.clone(),
            BrowserRow::Group(g) => {
                let root = view.groups[*g].root.as_deref().unwrap();
                format!("[{}]", root.file_name().unwrap().to_str().unwrap())
            }
        };
        view.rows.iter().map(name).collect()
    }
}

pub(super) const SIZES: [(u16, u16); 5] = [(80, 24), (100, 30), (130, 36), (200, 60), (60, 16)];

#[test]
fn launch_reads_the_directorys_newest_session_without_blocking() {
    let m = Machine::with_sessions();
    let mut tui = m.launch("app", (130, 36));
    assert_eq!(tui.app.place, Place::Home);
    assert!(tui.app.loading.is_none(), "no overlay");
    assert!(tui.app.awaits_session());

    tui.wait_for("startup", |app| {
        !app.library.is_scanning() && app.preload.is_none()
    });
    assert_eq!(tui.app.place, Place::Home, "stays where the user is");
    assert_eq!(tui.app.session.title, "Fix the parser");
    assert_eq!(
        tui.app.next_wake(Instant::now()),
        None,
        "nothing left to do"
    );
    let screen = tui.screen();
    for text in [
        "this directory",
        "feature-x",
        "Fix the parser",
        "Write zebra docs",
    ] {
        assert!(screen.contains(text), "{text} missing in\n{screen}");
    }
    assert!(!screen.contains("Look around"), "subagents are not listed");

    // Already in memory, so it opens without an overlay; Esc leads back.
    tui.press(KeyCode::Enter);
    assert_eq!(tui.app.place, Place::Session);
    assert!(tui.app.loading.is_none());
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.place, Place::Home);

    // Any other one is loaded first.
    tui.press(KeyCode::Char('j'));
    tui.press(KeyCode::Enter);
    assert!(tui.app.loading.is_some());
    tui.finish_loading();
    assert_eq!(tui.app.place, Place::Session);
    assert_eq!(tui.app.session.title, "Write zebra docs");
}

/// The clicks and rows of Home that list sessions, as titles from top to bottom.
fn home_titles(app: &App) -> Vec<String> {
    let here = app.library.here();
    (here
        .sessions
        .iter()
        .map(|&i| app.library.sessions()[i].title.clone()))
    .collect()
}

#[test]
fn unusable_sessions_are_skipped_and_hidden() {
    let m = Machine::with_sessions();
    // Started and quit; and not a transcript at all.
    let mut quit = m.claude_lines("app", 0, "<command-name>/exit</command-name>", 0, 0);
    quit[0]["message"]["content"] = "<command-name>/exit</command-name>".into();
    m.write(&m.claude_path("app", "quit"), 0, &quit);
    std::fs::write(m.claude_path("app", "garbage"), "not json").unwrap();

    let mut tui = m.open("app", (130, 36));
    let usable = ["Fix the parser", "Write zebra docs", "Set up CI"];
    assert_eq!(home_titles(&tui.app), usable);
    assert_eq!(tui.app.home_selection().unwrap().title, "Fix the parser");
    assert_eq!(tui.app.session.title, "Fix the parser");
    assert!(tui.app.status.is_none());
    assert!(tui.screen().contains("2 empty"));

    // Shown on request, but the newest usable one stays selected.
    tui.press(KeyCode::Char('t'));
    assert_eq!(tui.app.library.here().sessions.len(), 5);
    assert_eq!(tui.app.home_selection().unwrap().title, "Fix the parser");

    // The browser hides them together with subagents.
    tui.press(KeyCode::Char('s'));
    assert_eq!(tui.app.browser_view().shown, 4);
    assert!(tui.screen().contains("3 hidden"), "{}", tui.screen());
    tui.press(KeyCode::Char('t'));
    assert_eq!(tui.app.browser_view().shown, 7);
}

#[test]
fn a_newest_session_that_does_not_load_gives_way_to_the_next() {
    let m = Machine::with_sessions();
    // Counts as a session for the index, but the parser wants UTF-8.
    let lines = m.claude_lines("app", 0, "Broken", 5_000, 1);
    let path = m.claude_path("app", "broken");
    m.write(&path, 0, &lines);
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.extend(b"\n\xff\xfe\n");
    std::fs::write(&path, bytes).unwrap();

    let mut tui = m.open("app", (130, 36));
    assert_eq!(tui.app.session.title, "Fix the parser");
    assert_eq!(tui.app.home_selection().unwrap().title, "Fix the parser");
    assert!(tui.app.status.is_none(), "nothing the user has to know");
    // Asked for by hand it says why, before where.
    let path = path.clone();
    tui.app.open_summary(&path);
    tui.finish_loading();
    let status = tui.app.status.clone().unwrap().text;
    assert!(status.starts_with("input is not valid UTF-8"), "{status}");
    assert!(
        status.ends_with("broken.jsonl") && status.contains('…'),
        "{status}"
    );
}

#[test]
fn a_subdirectory_counts_towards_its_project() {
    let m = Machine::with_sessions();
    std::fs::write(m.claude_path("app", "garbage"), "not json").unwrap();
    let tui = m.open("app/sub/deeper", (130, 36));
    assert_eq!(tui.app.library.here().dir, m.dir("app"));
    assert_eq!(tui.app.library.here().project, Some(m.dir("app")));
    assert!(tui.app.usage_here());
    assert_eq!(tui.app.usage_stats().totals.sessions, 3);
}

#[test]
fn rows_are_ordered_by_the_age_they_show() {
    let m = Machine::with_sessions();
    // Copied or touched just now, but last used long ago.
    let old = m.claude_path("app", "a-old");
    let file = std::fs::File::options().write(true).open(old).unwrap();
    file.set_modified(std::time::SystemTime::now()).unwrap();
    let mut tui = m.open("app", (130, 36));
    let usable = ["Fix the parser", "Write zebra docs", "Set up CI"];
    assert_eq!(home_titles(&tui.app), usable);
    tui.press(KeyCode::Char('s'));
    let mut listed = tui.listed();
    listed.retain(|l| usable.contains(&l.as_str()));
    assert_eq!(listed, usable);
}

#[test]
fn enter_on_a_session_still_being_read_waits_for_that_load() {
    let m = Machine::with_sessions();
    let mut tui = m.launch("app", (130, 36));
    // Results are only taken in by polling, so the load is pending until then.
    while tui.app.library.here().sessions.is_empty() {
        std::thread::sleep(Duration::from_millis(5));
        tui.app.library.poll();
    }
    tui.press(KeyCode::Enter);
    assert!(tui.app.loading.is_some() && tui.app.preload.is_none());
    tui.finish_loading();
    assert_eq!(tui.app.place, Place::Session);
}

#[test]
fn launch_without_sessions_here_says_what_to_do() {
    let m = Machine::with_sessions();
    let mut tui = m.open("empty", (130, 36));
    let screen = tui.screen();
    assert!(screen.contains("No agent sessions found for"), "{screen}");
    assert!(screen.contains("browse all 4 sessions"), "{screen}");
    assert!(!tui.app.has_session(), "never opens the demo by itself");
    assert!(!tui.app.usage_here(), "counts everything instead");

    for tab in ['1', '2', '3', '4', '5'] {
        tui.press(KeyCode::Char(tab));
        assert!(tui.screen().contains("No session is open"));
        // Keys of the views must not touch the missing session.
        tui.type_keys("jkxeowf/[]rFn");
        assert_eq!(tui.app.place, Place::Session);
    }
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.place, Place::Home);
    tui.press(KeyCode::Char('d'));
    assert_eq!(tui.app.place, Place::Session);
    assert_eq!(tui.app.session.turns.len(), 7);
}

#[test]
fn every_place_draws_at_every_size() {
    let full = Machine::with_sessions();
    let bare = Machine::new();
    for (m, cwd) in [(&full, "app"), (&full, "elsewhere"), (&bare, "app")] {
        let mut tui = m.open(cwd, (130, 36));
        for keys in [
            "0", "0ac", "0rr\t", "s", "sg", "sf", "s/pars", "1", "2", "3", "4", "4f", "5", "?",
        ] {
            for c in keys.chars() {
                tui.press(match c {
                    '\t' => KeyCode::Tab,
                    c => KeyCode::Char(c),
                });
            }
            for (w, h) in SIZES {
                tui.resize(w, h);
                assert!(tui.screen().contains("cviz"), "{keys} at {w}x{h}");
            }
            for (w, h) in [(59, 16), (60, 15), (40, 10), (20, 6), (3, 2), (1, 1)] {
                tui.resize(w, h);
                assert!(!tui.screen().contains("cviz"));
            }
            tui.resize(80, 12);
            assert!(tui.screen().contains("terminal too small: needs 60x16"));
            tui.resize(130, 36);
            for _ in 0..3 {
                tui.press(KeyCode::Esc);
            }
        }
    }
}

#[test]
fn index_results_show_up_as_they_arrive() {
    let m = Machine::with_sessions();
    let mut tui = m.launch("app", (130, 36));
    assert!(tui.app.library.is_scanning());
    assert!(tui.app.library.sessions().is_empty());
    tui.wait_for("index", |app| !app.library.is_scanning());
    assert!(tui.app.library.rev() >= 2, "a listing, then figures");
    assert_eq!(tui.app.library.progress(), None);
    assert!(!tui.screen().contains("indexing"));
    assert!(tui.screen().contains("tokens per day"));

    let misses = tui.app.library.stats.misses();
    for _ in 0..5 {
        tui.press(KeyCode::Char('j'));
        tui.press(KeyCode::Char('k'));
    }
    assert_eq!(tui.app.library.stats.misses(), misses, "no work per frame");
}

#[test]
fn usage_toggles() {
    let m = Machine::with_sessions();
    let mut tui = m.open("app", (130, 36));
    let tokens = |app: &App| app.usage_stats().totals.tokens.total();
    assert!(tui.app.usage_here());
    // Sessions of today, 2 days (plus subagent) and 20 days ago.
    assert_eq!(tokens(&tui.app), 145_000 + 4 * 150);
    tui.click_button(ClickAction::UsageRange(0), "7d");
    assert_eq!(tokens(&tui.app), 135_000 + 3 * 150);
    tui.press(KeyCode::Char('a'));
    assert_eq!(tokens(&tui.app), 135_000 + 3 * 150 + 730);
    tui.click_button(ClickAction::UsageHere(true), "this project");
    assert!(tui.app.usage_here());
    tui.click_button(ClickAction::UsageHere(false), "everything");
    assert!(!tui.app.usage_here());
    assert!(tui.screen().contains("tokens per day"));
    tui.press(KeyCode::Char('c'));
    assert!(tui.screen().contains("cost per day"));
    tui.click_button(ClickAction::UsageMetric, "tokens");
    assert!(tui.screen().contains("tokens per day"));

    // The day cursor starts at today; Esc drops it.
    tui.press(KeyCode::Left);
    let today = chrono::Local::now().format("%a %-d %b").to_string();
    assert!(
        tui.screen().contains(&format!("{today} · 40.1k tokens")),
        "{}",
        tui.screen()
    );
    tui.press(KeyCode::Left);
    assert_eq!(tui.app.home.day_cursor, Some(1));
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.home.day_cursor, None);
    let chart = tui.app.hit_map.usage_chart.unwrap();
    tui.click(chart.area.x, chart.area.y);
    assert_eq!(tui.app.home.day_cursor, Some(chart.columns - 1));
}

#[test]
fn projects_and_models_lead_to_their_sessions() {
    let m = Machine::with_sessions();
    let mut tui = m.open("app", (130, 36));
    tui.press(KeyCode::Tab);
    tui.press(KeyCode::Tab);
    tui.press(KeyCode::Down);
    tui.press(KeyCode::Enter);
    assert_eq!(tui.app.place, Place::Sessions);
    assert_eq!(tui.listed(), ["[lib]", "Parser for lib"]);
    // The scope key goes on to everything, this directory and back to the picked project.
    tui.press(KeyCode::Char('a'));
    assert_eq!(tui.listed().len(), 6);
    tui.press(KeyCode::Char('a'));
    assert_eq!(tui.listed()[0], "[app]");
    assert_eq!(tui.listed().len(), 4);
    tui.press(KeyCode::Char('a'));
    assert_eq!(tui.listed()[0], "[lib]");

    tui.press(KeyCode::Esc);
    tui.press(KeyCode::Char('a')); // usage of everything
    tui.press(KeyCode::Tab);
    tui.press(KeyCode::Down);
    tui.press(KeyCode::Enter);
    assert_eq!(tui.app.browser.search.text(), "gpt-5");
    assert_eq!(tui.listed(), ["[lib]", "Parser for lib"]);
}

#[test]
fn browser_sorts_groups_and_folds() {
    let m = Machine::with_sessions();
    let mut tui = m.open("app", (130, 36));
    tui.press(KeyCode::Char('s'));
    let all = [
        "[app]",
        "Fix the parser",
        "Write zebra docs",
        "Set up CI",
        "[lib]",
        "Parser for lib",
    ];
    assert_eq!(tui.listed(), all);
    assert_eq!(tui.app.browser_selected(), 1, "starts on a session");
    // Roll-ups include the subagent although it is not listed.
    let group = tui.app.browser_view().groups[0].clone();
    assert_eq!((group.sessions, group.tokens), (3, 145_600));

    // Folding moves to the header, Enter unfolds it.
    tui.press(KeyCode::Char('h'));
    assert_eq!(tui.listed(), ["[app]", "[lib]", "Parser for lib"]);
    assert_eq!(tui.app.browser_selected(), 0);
    tui.press(KeyCode::Enter);
    assert_eq!(tui.listed(), all);
    tui.press(KeyCode::Char('-'));
    assert_eq!(tui.listed(), ["[app]", "[lib]"]);
    tui.press(KeyCode::Char('+'));

    // Changing the sort starts over at the top.
    tui.press(KeyCode::End);
    tui.click_button(ClickAction::BrowserSort, "recent");
    assert_eq!(
        tui.listed()[1..4],
        ["Write zebra docs", "Fix the parser", "Set up CI"]
    );
    assert_eq!(tui.app.browser_selected(), 1);
    // Grouping keeps the session.
    tui.press(KeyCode::End);
    tui.click_button(ClickAction::BrowserGroup, "grouped");
    assert_eq!(tui.app.browser_selected(), 3);
    assert_eq!(tui.listed()[3], "Parser for lib");
    tui.press(KeyCode::Char('t'));
    assert!(tui.listed().contains(&"Look around".to_string()));
    tui.click_button(ClickAction::BrowserScope, "everything");
    assert!(!tui.listed().contains(&"Parser for lib".to_string()));
}

#[test]
fn browser_search() {
    let m = Machine::with_sessions();
    let mut tui = m.open("app", (130, 36));
    tui.press(KeyCode::Char('s'));
    tui.press(KeyCode::Char('h')); // a folded project must not hide matches
    tui.press(KeyCode::Char('/'));
    tui.type_keys("PARS");
    assert_eq!(
        tui.listed(),
        ["[app]", "Fix the parser", "[lib]", "Parser for lib"]
    );
    assert!(tui.screen().contains("2 of 4"));
    // Keys that mean something in the list are text here.
    tui.type_keys(" ag");
    assert!(tui.listed().is_empty());
    assert!(tui.screen().contains("No session matches"));
    tui.ctrl('w');
    for (query, expected) in [
        ("feature-x zebra", "Write zebra docs"), // branch + title
        ("opus ci", "Set up CI"),                // model
        ("codex", "Parser for lib"),             // agent
        ("a-old", "Set up CI"),                  // session id
    ] {
        tui.ctrl('u');
        tui.type_keys(query);
        assert_eq!(tui.listed()[1..], [expected], "{query}");
    }

    // The field keeps focus while moving; Enter keeps the query, Esc clears it but stays on
    // the session.
    tui.ctrl('u');
    tui.type_keys("pars");
    tui.press(KeyCode::Down);
    tui.press(KeyCode::Down);
    assert!(tui.app.browser.typing);
    tui.press(KeyCode::Enter);
    assert!(!tui.app.browser.typing);
    assert_eq!(tui.app.browser.search.text(), "pars");
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.place, Place::Sessions);
    assert!(tui.app.browser.search.is_empty());
    assert_eq!(tui.listed()[tui.app.browser_selected()], "Parser for lib");
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.place, Place::Home);

    tui.press(KeyCode::Char('s'));
    let search = (tui.app.hit_map.buttons.iter())
        .find(|(_, a)| *a == ClickAction::BrowserSearch)
        .unwrap()
        .0;
    tui.click(search.x + 4, search.y);
    handle_event(&mut tui.app, Event::Paste("zebra".into()));
    tui.app.mark_dirty();
    tui.settle();
    assert_eq!(tui.listed()[1..], ["Write zebra docs"]);
    tui.click_button(ClickAction::BrowserClearSearch, "clear");
    assert!(tui.app.browser.search.is_empty() && !tui.app.browser.typing);
}

#[test]
fn browser_agent_filter() {
    let m = Machine::with_sessions();
    let mut tui = m.open("app", (130, 36));
    tui.press(KeyCode::Char('s'));
    tui.click_button(ClickAction::BrowserOpenAgents, "all agents");
    let screen = tui.screen();
    let row = |name: &str| screen.lines().find(|l| l.contains(name)).unwrap();
    assert!(row("a > All agents").contains("4 sessions"), "{screen}");
    assert!(row("c   Claude Code").contains("3 sessions"));
    tui.type_keys("x");
    assert_eq!(tui.listed(), ["[lib]", "Parser for lib"]);
    assert_eq!(tui.app.browser.agent_picker, None);
    // One click in the popup applies a choice.
    tui.press(KeyCode::Char('f'));
    let list = tui.app.hit_map.agent_list.unwrap();
    tui.click(list.x + 3, list.y);
    assert_eq!(tui.app.browser.listing.agent, None);
}

#[test]
fn preview_and_opening_from_the_browser() {
    let m = Machine::with_sessions();
    let mut tui = m.open("app", (130, 40));
    tui.press(KeyCode::Char('s'));
    tui.press(KeyCode::Down);
    let screen = tui.screen();
    for text in [
        "~",
        "feature-x",
        "opus-5-6",
        "1 request",
        "90.2k",
        "read 90.0k",
        "peak context",
        "first prompt",
        "a-mid",
    ] {
        assert!(screen.contains(text), "{text} missing in\n{screen}");
    }
    tui.press(KeyCode::Enter);
    tui.finish_loading();
    assert_eq!(tui.app.session.title, "Write zebra docs");
    assert_eq!(tui.app.tab, ActiveTab::Overview);
    assert!(tui.screen().contains("back to sessions"));
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.place, Place::Sessions);
    assert_eq!(tui.app.browser_selected(), 2, "as it was left");
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.place, Place::Home, "no ping-pong");

    // From within a session, Esc in the browser returns to the session.
    tui.press(KeyCode::Char('2'));
    tui.press(KeyCode::Char('s'));
    tui.press(KeyCode::Esc);
    assert_eq!(
        (tui.app.place, tui.app.tab),
        (Place::Session, ActiveTab::Tree)
    );
}

#[test]
fn top_bar_leads_everywhere() {
    let m = Machine::with_sessions();
    let mut tui = m.open("app", (130, 36));
    tui.click_button(ClickAction::GoSessions, "sessions");
    assert_eq!(tui.app.place, Place::Sessions);
    tui.click_button(ClickAction::SwitchTab(ActiveTab::Timeline), "timeline");
    assert_eq!(
        (tui.app.place, tui.app.tab),
        (Place::Session, ActiveTab::Timeline)
    );
    tui.click_button(ClickAction::GoHome, "home");
    assert_eq!(tui.app.place, Place::Home);
    tui.resize(80, 24);
    tui.click_button(ClickAction::SwitchTab(ActiveTab::LintDiff), "5");
    assert_eq!(tui.app.tab, ActiveTab::LintDiff);
}

#[test]
fn a_growing_file_is_followed_without_losing_the_place() {
    let m = Machine::with_sessions();
    let path = m.claude_path("app", "a-new");
    let grow = |requests| {
        let lines = m.claude_lines("app", 1, "Fix the parser", 40_000, requests);
        m.write(&path, 0, &lines);
    };
    grow(3);
    let mut tui = m.open("app", (130, 36));
    tui.press(KeyCode::Enter);
    let turns = tui.app.session.turns.len();
    assert_eq!(tui.app.active_turn_idx, turns - 1);

    // On the newest turn: moves along, but stays in the view.
    tui.press(KeyCode::Char('3'));
    std::thread::sleep(Duration::from_millis(100)); // let the watcher start
    grow(5);
    tui.wait_for("reload", |app| app.session.turns.len() == turns + 2);
    assert_eq!(tui.app.active_turn_idx, turns + 1);
    assert_eq!(tui.app.tab, ActiveTab::Timeline);

    // On an older turn: stays there.
    tui.press(KeyCode::Char('g'));
    grow(6);
    tui.wait_for("reload", |app| app.session.turns.len() == turns + 3);
    assert_eq!(tui.app.active_turn_idx, 0);

    // With follow off: a hint, and `r` to reload.
    tui.press(KeyCode::Char('F'));
    grow(7);
    tui.wait_for("change", App::has_unseen_changes);
    tui.app.status = None;
    tui.app.mark_dirty();
    tui.settle();
    assert_eq!(tui.app.session.turns.len(), turns + 3);
    assert!(tui.screen().contains("changed on disk r reload"));
    tui.click_button(ClickAction::Reload, "reload");
    tui.wait_for("reload", |app| app.session.turns.len() == turns + 4);
    assert_eq!(tui.app.active_turn_idx, 0);
    assert!(!tui.app.has_unseen_changes());

    // Nothing more happens by itself.
    tui.app.status = None;
    std::thread::sleep(Duration::from_millis(400));
    tui.app.take_dirty();
    tui.app.poll_background();
    assert!(!tui.app.take_dirty());
    assert_eq!(tui.app.next_wake(Instant::now()), None);
}

#[test]
fn edits_are_not_overwritten_by_changes_on_disk() {
    let m = Machine::with_sessions();
    let mut tui = m.open("app", (130, 36));
    tui.press(KeyCode::Enter);
    tui.press(KeyCode::Char('4'));
    tui.press(KeyCode::Char('x'));
    tui.press(KeyCode::Enter);
    assert!(!tui.app.edited_turns.is_empty());
    std::thread::sleep(Duration::from_millis(100));
    let lines = m.claude_lines("app", 1, "Fix the parser", 40_000, 4);
    m.write(&m.claude_path("app", "a-new"), 0, &lines);
    let turns = tui.app.session.turns.len();
    tui.wait_for("change", App::has_unseen_changes);
    assert!(tui.screen().contains("○ follow held"));
    assert_eq!(tui.app.session.turns.len(), turns);
    tui.press(KeyCode::Char('r'));
    tui.wait_for("reload", |app| app.edited_turns.is_empty());
    assert!(tui.app.session.turns.len() > turns);
}

#[tokio::test]
async fn a_live_session_survives_opening_another_one() {
    let m = Machine::with_sessions();
    let mut first = build_demo_session();
    first.turns.truncate(3);
    let (tx, rx) = watch::channel(first.clone());
    let launch = Launch {
        session: Some(first),
        live: Some((rx, "proxy".into())),
        ..classic()
    };
    let mut tui = Tui {
        app: start(launch, m.library("app"), Waker::default()),
        term: Terminal::new(TestBackend::new(130, 36)).unwrap(),
        frames: 0,
    };
    assert_eq!(tui.app.place, Place::Session);
    tui.wait_for("index", |app| !app.library.is_scanning());
    tui.press(KeyCode::Char('0'));
    tui.press(KeyCode::Enter);
    tui.finish_loading();
    assert_eq!(tui.app.session.title, "Fix the parser");

    tx.send(build_demo_session()).unwrap();
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(5)).await;
        tui.app.poll_background();
    }
    assert_eq!(tui.app.session.title, "Fix the parser", "not replaced");
    tui.press(KeyCode::Char('0'));
    assert!(tui.screen().contains("back to live proxy"));
    tui.press(KeyCode::Char('F'));
    assert_eq!(tui.app.session.turns.len(), 7, "caught up meanwhile");
    assert!(tui.app.live_label.is_some());
}

#[test]
fn launch_options_apply_to_background_loads() {
    let m = Machine::with_sessions();
    let lines = m.claude_lines("app", 1, "Fix the parser", 40_000, 4);
    m.write(&m.claude_path("app", "a-new"), 0, &lines);
    let launch = Launch {
        options: LoadOptions {
            limit: Some(77_000),
            turn: Some(2),
            ..LoadOptions::default()
        },
        ..classic()
    };
    let mut tui = Tui {
        app: start(launch, m.library("app"), Waker::default()),
        term: Terminal::new(TestBackend::new(130, 36)).unwrap(),
        frames: 0,
    };
    tui.wait_for("startup", |app| {
        !app.library.is_scanning() && app.preload.is_none()
    });
    assert_eq!(tui.app.session.context_limit, 77_000);
    assert_eq!(tui.app.active_turn_idx, 1);
    tui.press(KeyCode::Down);
    tui.press(KeyCode::Enter);
    tui.finish_loading();
    assert_eq!(tui.app.session.context_limit, 77_000);
    assert_eq!(tui.app.active_turn_idx, 0, "its only turn");
}

pub(super) fn footer(tui: &Tui) -> String {
    tui.screen().lines().last().unwrap().to_string()
}

#[test]
fn watch_reports_a_missing_file_and_recovers() {
    let m = Machine::with_sessions();
    let path = m.claude_path("app", "a-new");
    let launch = Launch {
        session: Some(crate::parsers::parse_file(&path, Default::default()).unwrap()),
        watch: true,
        ..classic()
    };
    let mut tui = Tui {
        app: start(launch, m.library("app"), Waker::default()),
        term: Terminal::new(TestBackend::new(130, 36)).unwrap(),
        frames: 0,
    };
    tui.settle();
    assert!(tui.screen().contains("● live"));

    let gone = path.with_extension("gone");
    std::fs::rename(&path, &gone).unwrap();
    tui.wait_for("removal", |app| {
        app.file_trouble() == Some("file was removed")
    });
    assert!(footer(&tui).contains("file was removed · showing last loaded copy"));
    assert_eq!(tui.app.session.turns.len(), 1);

    let lines = m.claude_lines("app", 0, "Fix the parser", 40_000, 2);
    m.write(&path, 0, &lines);
    tui.wait_for("recovery", |app| app.session.turns.len() == 2);
    assert_eq!(tui.app.file_trouble(), None);

    std::fs::write(&path, "").unwrap();
    tui.wait_for("truncation", |app| {
        app.file_trouble() == Some("file was emptied")
    });
    assert_eq!(tui.app.session.turns.len(), 2);

    // `r` reads the file here like anywhere else.
    m.write(&path, 0, &lines);
    tui.press(KeyCode::Char('r'));
    tui.wait_for("reload", |app| !app.is_reloading());
    assert_eq!(tui.app.file_trouble(), None);
}

#[test]
fn status_leaves_room_for_hints_and_goes_with_its_view() {
    let mut tui = Tui::new(build_demo_session());
    tui.resize(80, 24);
    tui.app.notify("a message that goes on and on ".repeat(5));
    tui.settle();
    let line = footer(&tui);
    for hint in ["j/k move", "Enter open", "p next panel"] {
        assert!(line.contains(hint), "{line}");
    }
    assert!(line.trim_end().ends_with('…'), "{line}");
    assert!(line.find("a message").unwrap() >= 80 * 3 / 5 - 1, "{line}");
    tui.press(KeyCode::Char('j'));
    assert!(tui.app.status.is_some(), "same view");
    tui.press(KeyCode::Char('2'));
    assert!(tui.app.status.is_none());
}

#[test]
fn footer_names_the_keys_of_what_is_on_top() {
    let mut tui = Tui::new(build_demo_session());
    tui.type_keys("4?");
    assert!(footer(&tui).starts_with(" j/k scroll  Esc close"));
    tui.press(KeyCode::Esc);
    tui.type_keys("f");
    assert!(footer(&tui).starts_with(" j/k move  Enter apply  Esc close"));
    tui.press(KeyCode::Esc);
    tui.type_keys("e");
    assert!(footer(&tui).starts_with(" Ctrl-s save  Esc cancel"));
    tui.press(KeyCode::Esc);
    tui.type_keys("x");
    assert!(footer(&tui).starts_with(" Enter confirm  Esc cancel"));
    tui.press(KeyCode::Esc);
    tui.app.start_loading("/no/such/file".into(), "ghost");
    tui.settle();
    assert!(footer(&tui).starts_with(" Esc cancel  q quit"));

    let m = Machine::with_sessions();
    let mut tui = m.open("app", (130, 36));
    tui.press(KeyCode::Char('s'));
    assert!(footer(&tui).contains("Enter open  h/l fold"));
    tui.press(KeyCode::Up);
    assert!(footer(&tui).contains("Enter fold"));
    tui.press(KeyCode::Enter);
    assert!(footer(&tui).contains("Enter unfold"));
    tui.type_keys("/zebra");
    tui.press(KeyCode::Enter);
    assert!(!footer(&tui).contains("fold"), "{}", footer(&tui));
}

#[test]
fn small_terminals_reach_every_panel_of_home() {
    let m = Machine::with_sessions();
    for size in [(60, 16), (80, 24), (100, 30)] {
        let mut tui = m.open("app", size);
        assert!(!tui.screen().contains("projects · all"));
        assert!(footer(&tui).contains("p projects, models"), "{size:?}");
        tui.press(KeyCode::Char('p'));
        let screen = tui.screen();
        assert!(screen.contains("projects · all") && !screen.contains("╭ usage"));
        assert!(footer(&tui).contains("p usage"));
        tui.press(KeyCode::Char('p'));
        assert!(tui.screen().contains("╭ usage"));
        // Tab passes through all four panels.
        tui.press(KeyCode::Tab);
        assert!(tui.screen().contains("projects · all"));
    }
}

#[test]
fn small_sizes_drop_things_whole() {
    let mut tui = Tui::new(build_demo_session());
    tui.resize(60, 16);
    assert!(tui.screen().contains("Tool defs"));
    tui.type_keys("pp");
    assert!(tui.screen().contains("health") && tui.screen().contains("error   Prompt"));
    tui.press(KeyCode::Char('4'));
    assert!(tui.screen().contains("e edit  x remove"));
    tui.resize(20, 6);
    assert!(tui.screen().starts_with("needs 60x16"));

    let m = Machine::with_sessions();
    let mut tui = m.open("app", (60, 16));
    tui.press(KeyCode::Char('4'));
    let bar = tui.screen().lines().next().unwrap().to_string();
    assert!(
        bar.contains("turn 1/1") && bar.contains("● follow "),
        "{bar}"
    );
}

#[test]
fn a_cache_buster_opens_its_block_in_the_turn_it_happened() {
    let mut tui = Tui::new(build_demo_session());
    tui.press(KeyCode::Char('5'));
    let finding = tui.app.lint_report().unwrap().findings[0].clone();
    assert_eq!(
        (finding.rule.as_str(), finding.block_turn),
        ("cache-buster", Some(4))
    );
    tui.press(KeyCode::Enter);
    assert_eq!(
        (tui.app.tab, tui.app.active_turn_idx),
        (ActiveTab::Inspector, 3)
    );
    assert_eq!(tui.app.selected_block(), finding.block_index);
    tui.press(KeyCode::Esc);
    assert_eq!(
        (tui.app.tab, tui.app.active_turn_idx),
        (ActiveTab::LintDiff, 6)
    );
}

#[test]
fn sessions_copied_along_with_a_rename_stay_in_this_directory() {
    let m = Machine::with_sessions();
    // The directory was `old` when these were run, and both folders have a copy.
    for (id, days) in [("r1", 3), ("r2", 4), ("r3", 5), ("r4", 6)] {
        m.claude("old", id, days * 24 * 60, "Before the rename", 7_000);
        let copy = m.claude_path("app", id);
        std::fs::copy(m.claude_path("old", id), copy).unwrap();
    }
    // One went on in the old folder after it was copied.
    let longer = m.claude_path("old", "r1");
    let lines = m.claude_lines("old", 3 * 24 * 60, "Before the rename", 7_000, 5);
    m.write(&longer, 3 * 24 * 60, &lines);
    std::fs::remove_dir(m.tmp.path().join("old")).unwrap();

    let tui = m.open("app", (120, 40));
    assert_eq!(home_titles(&tui.app).len(), 3 + 4, "{}", tui.screen());
    let roots = crate::usage::roots::SessionRoots::from_home(m.tmp.path());
    let all = crate::usage::index::build_index(&roots, None, |_, _| {});
    let app = m.dir("app");
    let project = crate::usage::project::project_for_dir(&all, &app, m.tmp.path());
    assert_eq!(project, app);
    let here = all.iter().filter(|s| s.project_root.as_ref() == Some(&app));
    assert_eq!(here.filter(|s| !s.is_subagent).count(), 3 + 4);
    // Everything in it counts and is shown, although the longer copy is in the other folder.
    let long = all.iter().find(|s| s.session_id == "r1").unwrap();
    assert_eq!((long.api_calls, &long.path), (5, &longer));
    assert_eq!(long.project_root.as_ref(), Some(&app));
    // Each one counts once.
    assert_eq!(all.iter().filter(|s| !s.is_subagent).count(), 3 + 4 + 1);
}

#[test]
fn a_very_large_session_opens_only_when_asked_twice() {
    let m = Machine::with_sessions();
    let mut tui = m.open("lib", (120, 40));
    let path = m.claude_path("app", "a-mid");
    tui.app.library.pretend_size(&path, 300 * 1024 * 1024);
    tui.app.open_summary(&path);
    tui.settle();
    assert!(tui.app.loading.is_none());
    let said = footer(&tui);
    assert!(
        said.contains("Enter again to open: may need 2.1 GB"),
        "{said}"
    );
    // Asking for another one in between is no confirmation.
    tui.app.open_summary(&m.claude_path("app", "a-old"));
    tui.finish_loading();
    tui.app.open_summary(&path);
    assert!(tui.app.loading.is_none());
    tui.app.open_summary(&path);
    tui.finish_loading();
    assert!(tui.app.is_open(&path));
}

#[test]
fn a_narrow_footer_keeps_the_help_key() {
    let m = Machine::with_sessions();
    let mut tui = m.open("app", (60, 16));
    let check = |tui: &Tui, place: &str| {
        let line = footer(tui);
        assert!(line.contains("? help"), "{place}: {line}");
    };
    check(&tui, "home");
    tui.press(KeyCode::Char('s'));
    check(&tui, "sessions");
    for tab in ['1', '2', '3', '4', '5'] {
        tui.press(KeyCode::Char(tab));
        check(&tui, &tab.to_string());
    }
}

#[test]
fn estimated_shares_are_explained_wherever_they_are_shown() {
    let mut session = Session {
        turns: vec![Turn::new(1), Turn::new(2)],
        ..build_demo_session()
    };
    for turn in &mut session.turns {
        turn.blocks = vec![block(BlockCategory::User, "long", &"word ".repeat(50_000))];
        turn.usage = Some(crate::model::TokenUsage {
            input_tokens: 9_000,
            ..Default::default()
        });
    }
    crate::analysis::finalize_session(&mut session);
    assert!(session.turns[1].approximate);
    let mut tui = Tui::new(session);
    let sentence = "otal is what the API reported; the per-block split is estimated";
    for (tab, text) in [
        ('1', sentence),
        ('3', sentence),
        ('4', "Total reported, split estimated"),
        ('4', "estimated share of the reported total"),
    ] {
        tui.press(KeyCode::Char(tab));
        assert!(tui.screen().contains(text), "{tab}: {}", tui.screen());
    }
}

#[test]
fn block_metadata_is_never_cut_mid_word() {
    let mut session = build_demo_session();
    session.turns.truncate(1);
    let turn = &mut session.turns[0];
    let mut file = block(BlockCategory::ToolResult, "file", "text");
    file.role = "assistant".to_string();
    file.source_group = Some("mcp:a_server_with_a_long_name".to_string());
    file.file_path = Some("/home/someone/projects/app/src/deeply/nested/main.rs".to_string());
    let mut gap = block(BlockCategory::Unitemised, "gap", "why");
    gap.source_group = Some(crate::model::INFERRED_GROUP.to_string());
    turn.blocks = vec![file, gap];
    for (i, b) in turn.blocks.iter_mut().enumerate() {
        (b.index, b.tokens, b.turn_added) = (i, 160_600, 1174);
    }
    turn.approximate = true;
    let mut tui = Tui::new(session);
    tui.term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    tui.press(KeyCode::Char('4'));
    let screen = tui.screen();
    for text in [
        "160600 estimated share ",
        "assistant since turn 1174 new",
        "file    /home/someo…",
        "nested/main.rs│",
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    tui.press(KeyCode::Char('j'));
    let screen = tui.screen();
    assert!(screen.contains("160600 inferred "), "{screen}");
}

#[test]
fn the_flag_and_the_environment_choose_the_layout() {
    use clap::Parser;
    let ui = |args: &[&str]| {
        let args = std::iter::once("cviz").chain(args.iter().copied());
        crate::Cli::try_parse_from(args).map(|cli| cli.ui)
    };
    for command in [
        &[][..],
        &["--demo"],
        &["tui"],
        &["watch", "x"],
        &["proxy", "--tui"],
    ] {
        let with_flag = [command, &["--ui", "next"]].concat();
        assert_eq!(ui(&with_flag).unwrap(), Some(Ui::Next), "{command:?}");
    }
    assert!(ui(&["--ui", "other"]).is_err());
    let chosen = |flag, env: Option<&str>| crate::choose_ui(flag, env.map(String::from));
    assert_eq!(chosen(None, None).unwrap(), Ui::Next);
    assert_eq!(chosen(None, Some("")).unwrap(), Ui::Next);
    assert_eq!(chosen(None, Some("classic")).unwrap(), Ui::Classic);
    assert_eq!(
        chosen(Some(Ui::Classic), Some("next")).unwrap(),
        Ui::Classic
    );
    assert!(chosen(None, Some("other")).is_err());

    let m = Machine::with_sessions();
    let mut tui = m.open("app", (100, 30));
    assert_eq!(tui.app.ui, Ui::Classic);
    assert!(tui.screen().contains("0 home"));
    let launch = Launch {
        ui: Ui::Next,
        ..classic()
    };
    tui.app = start(launch, m.library("app"), Waker::default());
    tui.settle();
    assert!(tui.screen().contains("cviz › "));
}
