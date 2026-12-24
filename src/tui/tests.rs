//! Behaviour of the whole TUI: keys in, state and rendered cells out.

use super::*;
use crate::demo::build_demo_session;
use crate::model::{BlockCategory, ContextBlock, Session, Turn};
use crate::tui::app::{self, ClickAction, Place, StatusKind};
use crate::tui::derived::tool_usage;
use crate::tui::next::draw;
use crossterm::event::{MouseButton, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::time::Duration;

pub(super) struct Tui {
    pub(super) app: App,
    pub(super) term: Terminal<TestBackend>,
    pub(super) frames: usize,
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
/// Blocks in the order of the conversation.
fn in_order(session: Session) -> Tui {
    let mut tui = Tui::new(session);
    tui.type_keys("go");
    if tui.app.inspector_sort_by_size {
        tui.type_keys("o");
    }
    assert!(!tui.app.inspector_grouped && !tui.app.inspector_sort_by_size);
    tui
}

fn search(tui: &mut Tui, query: &str) {
    tui.press(KeyCode::Char('/'));
    tui.type_keys(query);
    tui.press(KeyCode::Enter);
}

fn shown_blocks(app: &App) -> Vec<usize> {
    let mut blocks: Vec<usize> = app.inspector_view().rows.iter().map(|r| r.block).collect();
    blocks.sort();
    blocks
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
    let free = |tui: &Tui, y| {
        let taken =
            |x: u16| (tui.app.hit_map.buttons.iter()).any(|(r, _)| app::rect_contains(*r, x, y));
        (0..120).find(|&x| !taken(x) && !taken(x + 1)).unwrap()
    };
    let x = free(&tui, 20);
    tui.mouse_to(x, 20);
    tui.mouse_to(x + 1, 20);
    assert_eq!(tui.frames, 1, "nothing hoverable there");
    let (button, _) = *(tui.app.hit_map.buttons.iter())
        .find(|(r, _)| r.width > 4)
        .unwrap();
    tui.mouse_to(button.x, button.y);
    assert_eq!(tui.frames, 2);
    tui.mouse_to(button.x + 1, button.y);
    assert_eq!(tui.frames, 2, "same button");
    tui.mouse_to(x, 20);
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
fn derived_data_is_recomputed_only_where_its_inputs_changed() {
    let mut tui = Tui::new(build_demo_session());
    tui.type_keys("12341");
    let misses = |app: &App| {
        let d = &app.derived;
        [
            d.timeline.misses(),
            d.history.misses(),
            d.budget.misses(),
            d.inspector.misses(),
        ]
    };
    let warm = misses(&tui.app);
    // A filter change touches only the block list.
    tui.type_keys("fr");
    let [timeline, history, budget, inspector] = warm;
    assert_eq!(misses(&tui.app), [timeline, history, budget, inspector + 1]);
    // Another turn touches what is about one turn, not what is about the session.
    tui.type_keys("[");
    let after_turn = misses(&tui.app);
    assert_eq!(after_turn[..2], warm[..2]);
    assert!(after_turn[2] > budget);
    // An edit touches everything.
    let before = tui.app.timeline()[tui.app.active_turn_idx].total_tokens;
    let block = tui.app.inspector_view().rows[0].block;
    while tui.app.selected_block() != Some(block) {
        tui.press(KeyCode::Down);
    }
    tui.press(KeyCode::Char('x'));
    tui.press(KeyCode::Enter);
    let after = tui.app.timeline()[tui.app.active_turn_idx].total_tokens;
    assert_eq!(tui.app.derived.timeline.misses(), timeline + 1);
    assert!(after < before);
}

#[test]
fn tool_usage_stand_in_yields_the_same_tree() {
    let session = build_demo_session();
    let stub = tool_usage(&session);
    for turn in &session.turns {
        let rows = |s: &Session| {
            let root = crate::analysis::build_token_tree(s, turn);
            crate::analysis::flatten_tree(&root, 0, 9)
                .iter()
                .map(|r| format!("{} {} {:?}", r.depth, r.label, r.badge))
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
    assert!(tui.screen().contains("4 matches in 4 blocks"));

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
}

#[test]
fn search_field_keys() {
    let mut tui = in_order(searchable());
    tui.press(KeyCode::Char('/'));
    handle_event(&mut tui.app, Event::Paste("needle\n".into()));
    tui.settle();
    assert_eq!(tui.app.inspector_search.text(), "needle ");
    assert_eq!(tui.app.selected_block(), Some(0), "the first one found");
    tui.press(KeyCode::Down);
    tui.ctrl('n');
    tui.ctrl('p');
    assert_eq!(tui.app.selected_block(), Some(1));
    assert!(tui.app.search_input_active);

    // Enter keeps query and selection; Esc in the list clears the query but stays on the block.
    tui.press(KeyCode::Down);
    tui.press(KeyCode::Enter);
    assert!(!tui.app.search_input_active);
    assert_eq!(tui.app.inspector_search.text(), "needle ");
    assert_eq!(tui.app.selected_block(), Some(2));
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
    let mut tui = in_order(searchable());
    search(&mut tui, "needle");
    let at = |tui: &Tui| (tui.app.selected_block().unwrap(), tui.app.preview_match);
    assert_eq!(at(&tui), (0, 0));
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
    let mut tui = in_order(searchable());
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
    let mut tui = in_order(searchable());
    let to = |tui: &mut Tui, block| {
        while tui.app.selected_block() != Some(block) {
            tui.press(KeyCode::Down);
        }
    };
    tui.press(KeyCode::Home);
    to(&mut tui, 2);
    assert!(tui.screen().contains("Needle    y"));
    // Short content can't scroll at all.
    tui.press(KeyCode::PageDown);
    tui.press(KeyCode::Char('J'));
    assert_eq!(tui.app.inspector_scroll, 0);

    to(&mut tui, 3);
    let height = tui.app.hit_map.inspector_preview.unwrap().height as usize;
    let end = 321 - height;
    for _ in 0..321 / (height - 1) + 1 {
        tui.press(KeyCode::Char(' '));
    }
    assert_eq!(tui.app.inspector_scroll, end);
    assert!(tui.screen().contains("–321 of 321"));
    tui.press(KeyCode::Char('K'));
    assert_eq!(tui.app.inspector_scroll, end - 6);
}

#[test]
fn filter_picker_lists_counts_and_applies_choices() {
    let mut tui = Tui::new(searchable());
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

    let keys: std::collections::HashSet<char> =
        InspectorFilter::ALL.iter().map(|f| f.key()).collect();
    assert_eq!(
        keys.len(),
        InspectorFilter::ALL.len(),
        "shortcuts are unique"
    );
}

#[test]
fn popups_take_the_mouse() {
    let mut tui = Tui::new(build_demo_session());
    // One click on a row of the popup applies that filter.
    tui.type_keys("f");
    let list = tui.app.hit_map.filter_list.unwrap();
    let errors = (InspectorFilter::ALL.iter()).position(|f| *f == InspectorFilter::Errors);
    tui.click(list.x + 2, list.y + errors.unwrap() as u16);
    assert_eq!(tui.app.inspector_filter, InspectorFilter::Errors);
    assert_eq!(tui.app.filter_picker, None);

    // Help closes on its button and on a click outside.
    tui.type_keys("?");
    assert!(tui.app.show_help);
    tui.click(0, 0);
    assert!(!tui.app.show_help);
    tui.type_keys("?");
    tui.click_button(ClickAction::CloseModal, "close");
    assert!(!tui.app.show_help);
}

#[test]
fn the_wheel_scrolls_what_is_under_the_pointer() {
    let mut tui = in_order(searchable());
    tui.press(KeyCode::End);
    assert_eq!(tui.app.selected_block(), Some(3));
    let preview = tui.app.hit_map.inspector_preview.unwrap();
    tui.wheel(preview.x + 2, preview.y + 2, true);
    assert_eq!(tui.app.inspector_scroll, 3);
    assert_eq!(tui.app.selected_block(), Some(3));
    let list = tui.app.hit_map.next.list.unwrap();
    tui.wheel(list.x + 2, list.y, false);
    assert_eq!(tui.app.selected_block(), Some(2));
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
    let turn = tui.app.active_turn_idx;
    tui.press(KeyCode::Char('['));
    assert_eq!(tui.app.active_turn_idx, turn, "overlay swallows keys");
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
    for tab in ['1', '2', '3', '4'] {
        tui.press(KeyCode::Char(tab));
        tui.press(KeyCode::Down);
    }
}

// ── Home and following files, on a made-up machine ───────────────────────────

/// A home directory with agent transcripts; nothing outside it is ever read.
pub(super) struct Machine {
    _tmp: tempfile::TempDir,
    pub(super) home: std::path::PathBuf,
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
        let tmp = dir.unwrap();
        let home = crate::usage::project::listed_path(tmp.path());
        Self { _tmp: tmp, home }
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
        let dir = self.home.join(name);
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
        let root = self.home.join(".claude/projects");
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
        let path = self.home.join(format!(".codex/sessions/2026/{id}.jsonl"));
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
            roots: crate::usage::roots::SessionRoots::from_home(&self.home),
            cache: None,
            cwd: self.dir(cwd),
        }))
    }

    /// `cviz` started in `cwd` without arguments, before any background work is done.
    pub(super) fn launch(&self, cwd: &str, size: (u16, u16)) -> Tui {
        let mut tui = Tui {
            app: start(Launch::default(), self.library(cwd), Waker::default()),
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

    pub(super) fn wheel(&mut self, column: u16, row: u16, down: bool) {
        let kind = if down {
            MouseEventKind::ScrollDown
        } else {
            MouseEventKind::ScrollUp
        };
        handle_event(
            &mut self.app,
            Event::Mouse(MouseEvent {
                kind,
                column,
                row,
                modifiers: KeyModifiers::NONE,
            }),
        );
        self.settle();
    }
}

pub(super) const SIZES: [(u16, u16); 5] = [(80, 24), (100, 30), (130, 36), (200, 60), (60, 16)];

/// This directory's sessions as titles, newest first.
fn home_titles(app: &App) -> Vec<String> {
    let title = |&i: &usize| app.library.sessions()[i].title.clone();
    app.library.here().sessions.iter().map(title).collect()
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
fn index_results_show_up_as_they_arrive() {
    let m = Machine::with_sessions();
    let mut tui = m.launch("app", (130, 36));
    assert!(tui.app.library.is_scanning());
    assert!(tui.app.library.sessions().is_empty());
    tui.wait_for("index", |app| !app.library.is_scanning());
    assert!(tui.app.library.rev() >= 2, "a listing, then figures");
    assert_eq!(tui.app.library.progress(), None);
    assert!(!tui.screen().contains("indexing"));

    let misses = tui.app.library.stats.misses();
    for _ in 0..5 {
        tui.press(KeyCode::Char('j'));
        tui.press(KeyCode::Char('k'));
    }
    assert_eq!(tui.app.library.stats.misses(), misses, "no work per frame");
}

#[test]
fn usage_counts_the_chosen_scope_and_range() {
    let m = Machine::with_sessions();
    let mut tui = m.open("app", (130, 36));
    let tokens = |app: &App| app.usage_stats().totals.tokens.total();
    assert!(tui.app.usage_here());
    // Sessions of today, 2 days (plus subagent) and 20 days ago.
    assert_eq!(tokens(&tui.app), 145_000 + 4 * 150);
    tui.type_keys("rrr"); // 90 days, all, 7 days
    assert_eq!(tokens(&tui.app), 135_000 + 3 * 150);
    tui.press(KeyCode::Char('a'));
    assert!(!tui.app.usage_here());
    assert_eq!(tokens(&tui.app), 135_000 + 3 * 150 + 730);

    // The day cursor starts at today; a click moves it.
    tui.type_keys("u");
    tui.press(KeyCode::Left);
    let today = chrono::Local::now().format("%a %-d %b").to_string();
    assert!(
        tui.screen().contains(&format!("{today} · 40.1k tokens")),
        "{}",
        tui.screen()
    );
    let chart = tui.app.hit_map.usage_chart.unwrap();
    tui.click(chart.area.x, chart.area.y);
    assert_eq!(tui.app.home.day_cursor, Some(chart.columns - 1));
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
    tui.press(KeyCode::Char('2'));
    let view = tui.app.next.view();
    std::thread::sleep(Duration::from_millis(100)); // let the watcher start
    grow(5);
    tui.wait_for("reload", |app| app.session.turns.len() == turns + 2);
    assert_eq!(tui.app.active_turn_idx, turns + 1);
    assert_eq!(tui.app.next.view(), view);

    // On an older turn: stays there.
    tui.press(KeyCode::Home);
    grow(6);
    tui.wait_for("reload", |app| app.session.turns.len() == turns + 3);
    assert_eq!(tui.app.active_turn_idx, 0);

    // With follow off: a hint, and `R` to reload.
    tui.press(KeyCode::Char('F'));
    grow(7);
    tui.wait_for("change", App::has_unseen_changes);
    tui.app.status = None;
    tui.app.mark_dirty();
    tui.settle();
    assert_eq!(tui.app.session.turns.len(), turns + 3);
    assert!(tui.screen().contains("changed on disk R reload"));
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
    while tui.app.selected_block().is_none() {
        tui.press(KeyCode::Down);
    }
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
    tui.press(KeyCode::Char('R'));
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
        ..Launch::default()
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
    tui.press(KeyCode::Esc);
    while tui.app.session.title != "Fix the parser" {
        // The session that is open comes first in the list.
        tui.press(KeyCode::Down);
        tui.press(KeyCode::Enter);
        if tui.app.loading.is_some() {
            tui.finish_loading();
        }
    }
    assert_eq!(tui.app.place, Place::Session);

    tx.send(build_demo_session()).unwrap();
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(5)).await;
        tui.app.poll_background();
    }
    assert_eq!(tui.app.session.title, "Fix the parser", "not replaced");
    tui.press(KeyCode::Esc);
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
        ..Launch::default()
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
        ..Launch::default()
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
fn a_status_message_goes_with_its_view() {
    let mut tui = Tui::new(build_demo_session());
    tui.app.notify("a message");
    tui.settle();
    assert!(footer(&tui).contains("a message"));
    tui.press(KeyCode::Char('j'));
    assert!(tui.app.status.is_some(), "same view");
    tui.press(KeyCode::Char('2'));
    assert!(tui.app.status.is_none());
}

#[test]
fn footer_names_the_keys_of_what_is_on_top() {
    let mut tui = Tui::new(build_demo_session());
    tui.type_keys("?");
    assert!(footer(&tui).starts_with(" j/k scroll  Esc close"));
    tui.press(KeyCode::Esc);
    tui.type_keys("f");
    assert!(footer(&tui).starts_with(" j/k move  Enter apply  Esc close"));
    tui.press(KeyCode::Esc);
    let turn = tui.app.current_turn().unwrap();
    let system = turn
        .blocks
        .iter()
        .position(|b| b.category == BlockCategory::System);
    while tui.app.selected_block() != system {
        tui.press(KeyCode::Down);
    }
    tui.type_keys("e");
    assert!(footer(&tui).starts_with(" Ctrl-s save  Esc cancel"));
    tui.press(KeyCode::Esc);
    tui.type_keys("x");
    assert!(footer(&tui).starts_with(" Enter confirm  Esc cancel"));
    tui.press(KeyCode::Esc);
    tui.app.start_loading("/no/such/file".into(), "ghost");
    tui.settle();
    assert!(footer(&tui).starts_with(" Esc cancel  q quit"));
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
    std::fs::remove_dir(m.home.join("old")).unwrap();

    let tui = m.open("app", (120, 40));
    assert_eq!(home_titles(&tui.app).len(), 3 + 4, "{}", tui.screen());
    let roots = crate::usage::roots::SessionRoots::from_home(&m.home);
    let all = crate::usage::index::build_index(&roots, None, |_, _| {});
    let app = m.dir("app");
    let project = crate::usage::project::project_for_dir(&all, &app, &m.home);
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
fn an_estimated_split_is_explained() {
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
    let tui = Tui::new(session);
    assert!(
        tui.screen().contains("total reported, split estimated"),
        "{}",
        tui.screen()
    );
}
