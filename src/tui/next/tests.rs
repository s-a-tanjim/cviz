//! Behaviour of the screens: keys in, state and rendered cells out.

use super::*;
use crate::demo::build_demo_session;
use crate::model::BlockCategory;
use crate::tui::app::{ClickAction, InspectorFilter};
use crate::tui::tests::{Machine, SIZES, Tui, footer, searchable};
use crossterm::event::KeyCode;

fn line(tui: &Tui, nth: usize) -> String {
    tui.screen().lines().nth(nth).unwrap().trim().to_string()
}

/// Rows of the list on Home, with projects as `[name]` and headings as `-`.
fn listed(tui: &Tui) -> Vec<String> {
    let view = tui.app.session_list();
    let name = |row: &home::Row| match *row {
        home::Row::Heading(_) => "-".to_string(),
        home::Row::NothingHere => "nothing here".to_string(),
        home::Row::Open => "open".to_string(),
        home::Row::Older(_, n) => format!("{n} older"),
        home::Row::Session(i) => tui.app.library.sessions()[i].title.clone(),
        home::Row::Project(p) => {
            let root = view.projects[p].root.as_deref().unwrap();
            format!("[{}]", root.file_name().unwrap().to_str().unwrap())
        }
    };
    view.rows.iter().map(name).collect()
}

fn selected(tui: &Tui) -> String {
    listed(tui)[tui.app.session_row()].clone()
}

#[test]
fn enter_goes_in_and_esc_goes_back() {
    let m = Machine::with_sessions();
    let mut tui = m.open("app", (130, 36));
    assert_eq!(selected(&tui), "Fix the parser");
    assert!(line(&tui, 0).ends_with("? help  q quit"));

    // It was read in the background, so there is nothing to wait for.
    tui.press(KeyCode::Enter);
    assert!(tui.app.loading.is_none());
    assert_eq!(tui.app.page(), Page::Session);
    let top = line(&tui, 0);
    assert!(top.contains("app › Fix the parser"), "{top}");
    assert!(top.contains("turn 1 of 1"), "{top}");
    assert!(footer(&tui).contains("Esc back to home"));

    // The largest blocks are in sight at once; one opens on its own.
    tui.press(KeyCode::Down);
    assert!(footer(&tui).contains("Enter read it"));
    let block = tui.app.context_block().expect("a block");
    tui.press(KeyCode::Enter);
    let top = line(&tui, 0);
    assert!(top.contains(&format!("› block #{}", block + 1)), "{top}");
    assert!(footer(&tui).contains("Esc back to blocks"));
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.context_block(), Some(block));
    assert!(!line(&tui, 0).contains("block #"));
    tui.press(KeyCode::Backspace);
    assert_eq!(tui.app.page(), Page::Home);
    assert_eq!(selected(&tui), "Fix the parser");
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.page(), Page::Home, "nowhere further back");
}

#[test]
fn an_issue_leads_to_its_block_and_back() {
    let mut tui = Tui::new(build_demo_session());
    tui.type_keys("4a");
    let report = tui.app.lint_report().unwrap();
    let elsewhere = (report.findings.iter())
        .position(|f| f.block_turn.is_some())
        .expect("an issue about an earlier turn");
    for _ in 0..elsewhere {
        tui.press(KeyCode::Down);
    }
    let turn = tui.app.active_turn_idx;
    let finding = &report.findings[elsewhere];
    tui.press(KeyCode::Enter);
    assert_eq!(tui.app.next.tab, Tab::Context);
    assert_eq!(Some(tui.app.active_turn_idx + 1), finding.block_turn);
    assert_eq!(tui.app.context_block(), finding.block_index);
    assert!(footer(&tui).contains("Esc back to issues"));
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.next.tab, Tab::Issues);
    assert_eq!(tui.app.active_turn_idx, turn);
    assert_eq!(tui.app.lint_selected, elsewhere);
    // From here on Esc leaves the session, whatever was visited before.
    tui.press(KeyCode::Tab);
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.page(), Page::Home);
}

#[test]
fn the_list_of_turns_changes_the_turn_everywhere() {
    let mut tui = Tui::new(build_demo_session());
    tui.press(KeyCode::Tab);
    assert_eq!(tui.app.next.tab, Tab::Turns);
    assert!(line(&tui, 0).contains("turn 7 of 7"));
    tui.type_keys("kk");
    assert!(line(&tui, 0).contains("turn 5 of 7"));
    assert!(tui.screen().contains("╭ turn 5 ─"));
    tui.type_keys("<");
    assert!(tui.screen().contains("turn 5 against 3"));
    tui.type_keys(">");
    assert!(tui.screen().contains("╭ turn 5 ─"));
    tui.type_keys("1[2");
    assert_eq!(tui.app.active_turn_idx, 3);
    // Up and down skip the messages between the turns.
    assert!(tui.screen().contains("▌ Looks like"));
    tui.type_keys("k");
    assert_eq!(tui.app.active_turn_idx, 2);
    tui.press(KeyCode::Home);
    assert_eq!(tui.app.active_turn_idx, 0);
    assert!(tui.screen().contains("The first turn: all"));
    tui.type_keys("G");
    assert_eq!(tui.app.active_turn_idx, 6);
}

#[test]
fn blocks_fold_under_categories_and_servers() {
    let mut tui = Tui::new(build_demo_session());
    let rows = |tui: &Tui| tui.app.context_view().rows.len();
    let categories = tui.app.budget().unwrap().categories.len();
    let folded = |tui: &mut Tui| {
        for i in 0..categories {
            while tui.app.context_row() != i {
                tui.press(KeyCode::Down);
            }
            tui.type_keys("h");
        }
        tui.press(KeyCode::Home);
    };
    folded(&mut tui);
    assert_eq!(rows(&tui), categories);
    assert!(tui.screen().contains("Tool defs  4 of 31 used"));
    tui.type_keys("l");
    let servers = rows(&tui) - categories;
    assert!(tui.screen().contains("mcp:github  1 of 18 used"));
    tui.press(KeyCode::Down);
    tui.press(KeyCode::Enter);
    assert_eq!(rows(&tui), categories + servers + 18);
    tui.press(KeyCode::Down);
    let block = tui.app.context_block().unwrap();
    // First the server folds, then the category around it.
    tui.type_keys("h");
    assert_eq!(rows(&tui), categories + servers);
    assert_eq!(tui.app.context_block(), None);
    tui.type_keys("h");
    assert_eq!((rows(&tui), tui.app.context_row()), (categories, 0));

    // The selection survives another arrangement and another turn.
    tui.app.reveal_block(block);
    tui.type_keys("g");
    assert_eq!(tui.app.context_block(), Some(block));
    let shown: Vec<usize> = (tui.app.context_view().blocks.rows.iter())
        .map(|r| r.block)
        .collect();
    assert!(shown.is_sorted(), "conversation order");
    assert!((tui.app.context_view().rows).contains(&context::Row::Boundary));
    tui.type_keys("o");
    assert_eq!(tui.app.context_block(), Some(block));
    tui.type_keys("g[");
    assert_eq!(tui.app.context_block(), Some(block));
    assert_eq!(tui.app.active_turn_idx, 5);
}

#[test]
fn the_cursor_skips_what_cannot_be_selected() {
    let mut tui = Tui::new(build_demo_session());
    tui.type_keys("g");
    let view = tui.app.context_view();
    let boundary = (view.rows.iter())
        .position(|r| *r == context::Row::Boundary)
        .expect("a cache boundary");
    tui.press(KeyCode::Home);
    for _ in 0..boundary {
        tui.press(KeyCode::Down);
    }
    assert_eq!(tui.app.context_row(), boundary + 1);
    tui.press(KeyCode::Up);
    assert_eq!(tui.app.context_row(), boundary - 1);
}

#[test]
fn searching_blocks() {
    let mut tui = Tui::new(searchable());
    tui.type_keys("/needle");
    assert!(tui.screen().contains("4 matches in 4 blocks"));
    tui.press(KeyCode::Enter);
    assert!(footer(&tui).contains("n/N match"));
    let at = |tui: &Tui| (tui.app.context_block().unwrap(), tui.app.preview_match);
    // In the order on screen, which is by category and size.
    let order: Vec<usize> = (tui.app.context_view().blocks.rows.iter())
        .filter(|r| r.hits > 0)
        .map(|r| r.block)
        .collect();
    let mut seen = vec![at(&tui).0];
    for _ in 0..3 {
        tui.type_keys("n");
        seen.push(at(&tui).0);
    }
    seen.dedup();
    assert_eq!(seen, order);
    let block = tui.app.context_block();
    // Esc clears the search but stays on the block, although its group was folded before.
    tui.press(KeyCode::Esc);
    assert!(tui.app.inspector_search.is_empty());
    assert_eq!(tui.app.context_block(), block);
    assert_eq!(tui.app.page(), Page::Session);

    tui.type_keys("/nothing like this");
    assert!(tui.screen().contains("No blocks match this search."));
    tui.press(KeyCode::Esc);
    assert!(!tui.app.search_input_active);
    assert!(tui.app.inspector_search.is_empty());
}

#[test]
fn filtering_blocks() {
    let mut tui = Tui::new(build_demo_session());
    tui.type_keys("fs");
    assert_eq!(tui.app.inspector_filter, InspectorFilter::System);
    assert!(tui.screen().contains("only system"));
    assert!(footer(&tui).contains("Esc all blocks"));
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.inspector_filter, InspectorFilter::All);
    assert_eq!(tui.app.page(), Page::Session);
}

#[test]
fn a_block_scrolls_and_can_be_removed() {
    let mut tui = Tui::new(searchable());
    let turn = tui.app.current_turn().unwrap();
    let long = (turn.blocks.iter())
        .position(|b| b.category == BlockCategory::Assistant)
        .unwrap();
    tui.type_keys("x");
    assert!(tui.app.editor.is_none(), "a group is no block");
    tui.app.reveal_block(long);
    tui.app.mark_dirty();
    tui.settle();
    tui.press(KeyCode::Char(' '));
    let page = tui.app.inspector_scroll;
    assert!(page > 5);
    tui.type_keys("J");
    assert_eq!(tui.app.inspector_scroll, page + 6);
    tui.press(KeyCode::PageUp);
    tui.type_keys("KK");
    assert_eq!(tui.app.inspector_scroll, 0);
    let blocks = tui.app.current_turn().unwrap().blocks.len();
    tui.type_keys("x");
    tui.press(KeyCode::Enter);
    assert_eq!(tui.app.current_turn().unwrap().blocks.len(), blocks - 1);
}

#[test]
fn home_lists_this_directory_then_projects() {
    let m = Machine::with_sessions();
    let mut tui = m.open("app", (130, 36));
    let mine = ["-", "Fix the parser", "Write zebra docs", "Set up CI"];
    assert_eq!(listed(&tui), [&mine[..], &["-", "[lib]"]].concat());
    // This directory can't be folded.
    tui.type_keys("h");
    assert_eq!(listed(&tui).len(), 6);
    tui.type_keys("G");
    assert_eq!(selected(&tui), "[lib]");
    assert!(tui.screen().contains("selected project"));
    tui.press(KeyCode::Enter);
    assert_eq!(listed(&tui)[5..], ["[lib]", "Parser for lib"]);
    tui.press(KeyCode::Down);
    tui.press(KeyCode::Left);
    assert_eq!(selected(&tui), "[lib]");
    assert_eq!(listed(&tui).len(), 6);
    tui.press(KeyCode::Home);
    assert_eq!(selected(&tui), "Fix the parser");

    tui.type_keys("o");
    assert_eq!(listed(&tui)[1], "Write zebra docs", "most tokens first");
    tui.type_keys("ooo");
    tui.type_keys("t");
    assert!(listed(&tui).contains(&"Look around".to_string()));
}

#[test]
fn searching_sessions() {
    let m = Machine::with_sessions();
    let mut tui = m.open("app", (130, 36));
    tui.type_keys("/parser lib");
    assert_eq!(listed(&tui), ["-", "[lib]", "Parser for lib"]);
    assert_eq!(selected(&tui), "Parser for lib");
    assert!(tui.screen().contains("1 found"));
    // q and ? are text here.
    tui.type_keys("q?");
    assert!(!tui.app.should_quit && !tui.app.show_help);
    assert!(tui.screen().contains("No session matches."));
    tui.press(KeyCode::Backspace);
    tui.press(KeyCode::Backspace);
    tui.press(KeyCode::Enter);
    assert_eq!(selected(&tui), "Parser for lib");
    // Clearing stays on what was found.
    tui.press(KeyCode::Esc);
    assert_eq!(selected(&tui), "Parser for lib");
    assert_eq!(listed(&tui).len(), 7);
    tui.type_keys("/zebra");
    tui.press(KeyCode::Esc);
    assert!(!tui.app.next.home.typing);
    assert_eq!(selected(&tui), "Write zebra docs");
    // Opening another session and coming back does not lose the place.
    tui.press(KeyCode::Enter);
    tui.finish_loading();
    assert!(line(&tui, 0).contains("Write zebra docs"));
    tui.press(KeyCode::Esc);
    assert_eq!(selected(&tui), "Write zebra docs");
}

#[test]
fn the_usage_page_leads_to_projects_and_models() {
    let m = Machine::with_sessions();
    let mut tui = m.open("app", (130, 36));
    assert!(tui.screen().contains("usage · this project · 30 days"));
    assert!(line(&tui, 1).contains("a scope  r range  u details"));
    tui.type_keys("ar");
    assert!(tui.screen().contains("usage · everything · 90 days"));
    tui.type_keys("u");
    assert!(line(&tui, 0).starts_with("cviz › usage"));
    assert!(tui.screen().contains("tokens per day"));
    tui.press(KeyCode::Left);
    assert_eq!(tui.app.home.day_cursor, Some(0));
    tui.type_keys("c");
    assert!(tui.screen().contains("cost per day"));
    tui.press(KeyCode::Down);
    tui.press(KeyCode::Enter);
    assert_eq!(tui.app.page(), Page::Home);
    assert_eq!(selected(&tui), "Parser for lib");
    assert!(line(&tui, 0).starts_with("cviz › usage › "));

    // It was entered from the usage page, so that is where back leads.
    assert!(footer(&tui).contains("Esc back to usage"));
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.page(), Page::Usage);
    tui.press(KeyCode::Tab);
    tui.press(KeyCode::Down);
    tui.press(KeyCode::Enter);
    assert!(tui.screen().contains("gpt-5 · everything · 90 days"));
    assert_eq!(listed(&tui), ["-", "[lib]", "Parser for lib"]);
    tui.press(KeyCode::Esc);
    assert_eq!(listed(&tui).len(), 7);
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.page(), Page::Usage);

    // A selected day is undone first.
    tui.press(KeyCode::Left);
    assert!(footer(&tui).contains("Esc all days"));
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.page(), Page::Usage);
    assert_eq!(tui.app.home.day_cursor, None);
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.page(), Page::Home);
    assert_eq!(tui.app.home.day_cursor, None);
}

#[test]
fn a_directory_without_sessions_says_what_to_do() {
    let m = Machine::with_sessions();
    let mut tui = m.open("empty", (80, 24));
    assert_eq!(listed(&tui)[0], "nothing here");
    assert!(tui.screen().contains("[d]") || tui.screen().contains("d opens a demo"));
    assert_eq!(tui.app.session_row(), 2, "the first project");
    tui.type_keys("d");
    assert_eq!(tui.app.page(), Page::Session);
    // The demo is in no list, so Home keeps a way back to it.
    tui.press(KeyCode::Esc);
    assert_eq!(selected(&tui), "open");
    assert!(tui.screen().contains("open now"));
    tui.press(KeyCode::Enter);
    assert_eq!(tui.app.page(), Page::Session);

    let nothing = Machine::new();
    let tui = nothing.open("empty", (80, 24));
    assert!(tui.screen().contains("No sessions in this directory") || tui.screen().contains("yet"));
}

#[test]
fn the_header_collapses_when_there_is_little_height() {
    let mut tui = Tui::new(build_demo_session());
    assert!(tui.screen().contains('▲'));
    assert!(line(&tui, 7).starts_with("1 context"));
    tui.resize(80, 16);
    assert!(!tui.screen().contains('▲'));
    assert!(line(&tui, 2).starts_with("1 context"));
    assert!(line(&tui, 1).contains("of 200k"));
}

#[test]
fn every_screen_draws_at_every_size() {
    let m = Machine::with_sessions();
    for keys in [
        "", "/x", "u", "um", "\n", "\n2", "\n3", "\n\nj\n", "\n?", "\nf", "d", "dg", "d2", "d2\n",
        "d3", "d3g", "d3/x", "d3\n", "d4", "d4a",
    ] {
        let mut tui = m.open("app", (130, 36));
        for c in keys.chars() {
            let key = if c == '\n' {
                KeyCode::Enter
            } else {
                KeyCode::Char(c)
            };
            tui.press(key);
        }
        for (w, h) in SIZES {
            tui.resize(w, h);
            let screen = tui.screen();
            assert!(screen.contains("cviz ›"), "{keys:?} at {w}x{h}\n{screen}");
            for (area, action) in &tui.app.hit_map.buttons {
                assert!(area.right() <= w && area.bottom() <= h, "{action:?}");
            }
            // Hints and controls are dropped whole.
            let footer = footer(&tui);
            let typing = tui.app.next.home.typing || tui.app.next.lives.typing || tui.app.show_help;
            if !typing && tui.app.filter_picker.is_none() {
                assert!(footer.contains("? help"), "{keys:?} at {w}x{h}: {footer}");
            }
        }
        for (w, h) in [(59, 16), (60, 15), (40, 10), (20, 6), (3, 2), (1, 1)] {
            tui.resize(w, h);
            assert!(!tui.screen().contains("cviz ›"));
        }
    }
}

#[test]
fn the_top_line_drops_whole_items() {
    let mut tui = Tui::new(build_demo_session());
    tui.app.session = {
        let mut session = build_demo_session();
        session.title = "Investigate intermittent webhook failures in production".into();
        session.into()
    };
    for width in 60..=200 {
        tui.resize(width, 24);
        let top = line(&tui, 0);
        assert!(top.starts_with("cviz › "), "{top}");
        let known = ["turn 7 of 7", "[ ]", "? help", "q quit"];
        let mut rest = top.clone();
        for item in known {
            rest = rest.replacen(item, "", 1);
        }
        let title = rest.trim().rsplit(" › ").next().unwrap().trim();
        let whole = title.trim_end_matches('…');
        let full = "Investigate intermittent webhook failures in production ";
        assert!(full.starts_with(&format!("{whole} ")), "{width}: {top}");
    }
}

#[test]
fn clicks_do_what_keys_do() {
    let m = Machine::with_sessions();
    let mut tui = m.open("app", (130, 36));
    tui.click_button(ClickAction::Next(Click::Usage), "details");
    assert_eq!(tui.app.page(), Page::Usage);
    tui.click_button(ClickAction::Next(Click::Home), "cviz");
    assert_eq!(tui.app.page(), Page::Home);
    let list = tui.app.hit_map.next.list.unwrap();
    tui.click(list.x + 5, list.y); // a heading
    assert_eq!(selected(&tui), "Fix the parser");
    tui.click(list.x + 5, list.y + 5);
    assert_eq!(selected(&tui), "[lib]");
    tui.click(list.x + 5, list.y + 5);
    assert!(listed(&tui).contains(&"Parser for lib".to_string()));
    tui.click(list.x + 5, list.y + 1);
    tui.click(list.x + 5, list.y + 1);
    assert_eq!(tui.app.page(), Page::Session);
    tui.click_button(ClickAction::Next(Click::Tab(Tab::Issues)), "4 issues");
    assert_eq!(tui.app.next.tab, Tab::Issues);
}

#[test]
fn only_changes_are_drawn_and_derived_data_is_reused() {
    let m = Machine::with_sessions();
    let mut tui = m.open("app", (130, 36));
    tui.press(KeyCode::Enter);
    let frames = tui.frames;
    tui.app.poll_background();
    tui.app.tick(std::time::Instant::now());
    tui.press(KeyCode::Char('z'));
    assert_eq!(tui.frames, frames);
    tui.type_keys("23412");
    let misses = |tui: &Tui| {
        let d = &tui.app.derived;
        [
            d.budget.misses(),
            d.lint.misses(),
            d.tree_root.misses(),
            d.inspector.misses(),
            d.diff.misses(),
            d.history.misses(),
            tui.app.library.stats.misses(),
        ]
    };
    let warm = misses(&tui);
    tui.type_keys("1234jk123jk");
    assert_eq!(misses(&tui), warm);
}

#[test]
fn words_are_kept_whole_where_possible() {
    assert_eq!(clip_words("one two three", 13), "one two three");
    assert_eq!(clip_words("one two three", 10), "one two…");
    assert_eq!(clip_words("one two three", 8), "one two…");
    assert_eq!(clip_words("one two three", 9), "one two…");
    assert_eq!(clip_words("internationalisation", 8), "interna…");
    assert_eq!(clip_words("a internationalisation", 9), "a intern…");
}

#[test]
fn a_compaction_shows_at_every_width() {
    let mut tui = Tui::new(build_demo_session());
    assert!(footer(&tui).contains("Esc back"));
    tui.press(KeyCode::Tab);
    // The compaction is turn 6, the lost cache turn 4.
    tui.type_keys("N");
    assert_eq!(tui.app.active_turn_idx, 5);
    tui.type_keys("n");
    assert_eq!(tui.app.active_turn_idx, 3, "around the end");
    tui.press(KeyCode::Home);
    tui.type_keys("nn");
    assert_eq!(tui.app.active_turn_idx, 5);
    for (w, h) in [
        (60, 24),
        (80, 24),
        (109, 30),
        (110, 30),
        (111, 30),
        (130, 36),
        (200, 60),
    ] {
        tui.resize(w, h);
        let screen = tui.screen();
        assert!(
            screen.contains("compacted · 162.7k → 41.4k"),
            "{w}: {screen}"
        );
        assert!(
            screen.contains("compacted, -121.2k"),
            "{w}: the header says so too"
        );
        let list = tui.app.hit_map.next.list.unwrap();
        let rows: Vec<String> = (screen.lines())
            .skip(list.y as usize)
            .take(list.height as usize)
            .map(|l| l.chars().take(list.right() as usize).collect())
            .collect();
        let row = |turn: &str| {
            let of = |r: &&String| r.trim_start_matches(['│', ' ']).starts_with(turn);
            rows.iter().find(of)
        };
        assert!(row("6 ").unwrap().contains("  compacted"), "{w}: {rows:?}");
        if let Some(lost) = row("4 ") {
            assert!(lost.contains("cache lost"), "{w}: {lost}");
        }
    }
    tui.resize(130, 36);
    assert!(footer(&tui).contains("n/N compaction, lost cache"));
    let changes = tui.app.hit_map.next.changes.unwrap();
    let first = tui
        .screen()
        .lines()
        .nth(changes.y as usize)
        .unwrap()
        .to_string();
    let first: String = first.chars().skip(changes.x as usize).collect();
    assert!(
        first.starts_with(" -"),
        "what was dropped comes first: {first}"
    );

    let mut tui = Tui::new(searchable());
    tui.press(KeyCode::Tab);
    assert!(!footer(&tui).contains("compaction"));
}

/// `app` with a model that only a subagent used, which `lib` used too.
fn shared_model() -> Machine {
    let m = Machine::with_sessions();
    let rename = |lines: Vec<serde_json::Value>| -> Vec<serde_json::Value> {
        let text = serde_json::to_string(&lines).unwrap();
        serde_json::from_str(&text.replace("claude-opus-5-6", "claude-haiku-5-5")).unwrap()
    };
    let lines = rename(m.claude_lines("app", 60, "Look for typos", 7_000, 2));
    m.write(&m.claude_path("app", "a-new/subagents/agent-2"), 60, &lines);
    let lines = rename(m.claude_lines("lib", 90, "Elsewhere", 9_000, 1));
    m.write(&m.claude_path("lib", "b-two"), 90, &lines);
    m
}

#[test]
fn a_model_leads_to_exactly_the_sessions_behind_its_figure() {
    let m = shared_model();
    let mut tui = m.open("app", (80, 24));
    tui.type_keys("u");
    tui.press(KeyCode::Tab);
    let stats = tui.app.usage_stats();
    let at = stats.models.iter().position(|m| m.model.contains("haiku"));
    for _ in 0..at.unwrap() {
        tui.press(KeyCode::Down);
    }
    tui.press(KeyCode::Enter);
    assert_eq!(listed(&tui), ["-", "Look for typos"]);
    let screen = tui.screen();
    assert!(screen.contains("haiku-5-5 · this project"), "{screen}");
    let picked = tui.app.next.home.picked.clone().unwrap();
    let sum: u64 = (tui.app.library.sessions().iter())
        .filter_map(|s| Some(picked.usage(s)?.0.total()))
        .sum();
    assert_eq!(sum, stats.models[at.unwrap()].totals.tokens.total());
    // Esc removes the filter, then leads back.
    tui.press(KeyCode::Esc);
    assert!(tui.app.next.home.picked.is_none());
    assert_eq!(tui.app.page(), Page::Home);
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.page(), Page::Usage);
}

#[test]
fn a_project_from_the_usage_page_starts_at_the_top_of_the_list() {
    let m = Machine::new();
    let day = 24 * 60;
    for project in 0..12u64 {
        for nth in 0..4 {
            let (name, id) = (format!("p{project}"), format!("s{project}-{nth}"));
            let tokens = 1_000 * (project + 1);
            m.claude(&name, &id, (2 + project) * day + nth, &id, tokens);
        }
    }
    let mut tui = m.open("p0", (80, 16));
    tui.type_keys("u");
    for _ in 0..5 {
        tui.press(KeyCode::Down);
    }
    tui.press(KeyCode::Enter);
    let target = tui.app.next.home.from_usage.clone().unwrap();
    let name = target.rsplit(['/', '\\']).next().unwrap().to_string();
    assert_eq!(
        selected(&tui),
        format!("s{}-0", &name[1..]),
        "its newest session"
    );
    let list = tui.app.hit_map.next.list.unwrap();
    let top = tui
        .screen()
        .lines()
        .nth(list.y as usize)
        .unwrap()
        .to_string();
    assert!(
        top.contains('▾') && top.contains(&format!("{name} ")),
        "{top}"
    );
    for nth in 0..4 {
        assert!(tui.screen().contains(&format!("s{}-{nth}", &name[1..])));
    }
}

#[test]
fn recent_projects_are_unfolded() {
    let m = Machine::with_sessions();
    let day = 24 * 60;
    m.claude("lib", "l-now", 300, "Today in lib", 3_000);
    for nth in 0..4 {
        let title = format!("Long ago {nth}");
        m.claude("lib", &format!("l-{nth}"), (9 + nth) * day, &title, 3_000);
    }
    m.claude("old", "o", 30 * day, "Ancient", 3_000);
    let mut tui = m.open("app", (80, 24));
    assert_eq!(
        listed(&tui)[4..],
        ["-", "[lib]", "Today in lib", "5 older", "[old]"]
    );
    // The age comes first and survives where counts do not.
    let row = tui
        .screen()
        .lines()
        .find(|l| l.contains("lib "))
        .unwrap()
        .to_string();
    assert!(row.starts_with("│ ▾ 5h ago"), "{row}");

    // Going on into the older ones continues where the list stopped.
    tui.press(KeyCode::Home);
    for _ in 0..5 {
        tui.press(KeyCode::Down);
    }
    assert_eq!(selected(&tui), "5 older");
    assert!(footer(&tui).contains("Enter show them"));
    tui.press(KeyCode::Enter);
    assert_eq!(selected(&tui), "Parser for lib");
    tui.type_keys("h");
    assert_eq!(listed(&tui)[5..], ["[lib]", "[old]"]);
}

#[test]
fn controls_are_whole_or_absent() {
    let m = shared_model();
    for keys in ["", "um\n", "\n", "\ng", "\n\nj\n", "u"] {
        let mut tui = m.open("app", (130, 36));
        for c in keys.chars() {
            tui.press(match c {
                '\n' => KeyCode::Enter,
                'm' => KeyCode::Tab,
                c => KeyCode::Char(c),
            });
        }
        for width in 60..=130 {
            tui.resize(width, 24);
            for line in tui.screen().lines().filter(|l| l.starts_with('╭')) {
                let bare = |key: &str| {
                    line.contains(&format!(" {key}  ")) || line.contains(&format!(" {key} ─"))
                };
                for key in ["g", "o", "f", "t", "/", "esc", "a", "r", "c"] {
                    assert!(!bare(key), "{keys:?} at {width}: {line}");
                }
            }
        }
    }
}

#[test]
fn messages_leave_the_hints_alone_and_break_between_words() {
    let mut tui = Tui::new(build_demo_session());
    tui.resize(80, 24);
    tui.app.next.context = Context::default();
    let turn = tui.app.current_turn().unwrap();
    let call = (turn.blocks.iter()).position(|b| b.category == BlockCategory::ToolCall);
    tui.app.reveal_block(call.unwrap());
    tui.type_keys("e");
    let bottom = footer(&tui);
    assert!(bottom.contains("Not editable; x removes it"), "{bottom}");
    assert!(bottom.contains("Enter") && bottom.contains("Esc") && bottom.contains("? help"));
    tui.app
        .notify("Several words that are far too long for the end of this line");
    tui.settle();
    let bottom = footer(&tui);
    let shown = bottom.trim_end().strip_suffix('…').expect("clipped");
    let word = shown.rsplit(' ').next().unwrap();
    assert!(
        "Several words that are far too long"
            .split(' ')
            .any(|w| w == word),
        "{bottom}"
    );
}

#[test]
fn nothing_is_not_listed_and_unknown_sizes_are_explained() {
    let mut session = build_demo_session();
    let turn = session.turns.last_mut().unwrap();
    for b in turn
        .blocks
        .iter_mut()
        .filter(|b| b.category == BlockCategory::Thinking)
    {
        b.tokens = 0;
    }
    let mut nothing = crate::tui::tests::block(BlockCategory::Unitemised, "not itemised in x", "");
    nothing.tokens = 0;
    turn.blocks.insert(0, nothing);
    crate::analysis::finalize_session(&mut session);
    let mut tui = Tui::new(session);
    assert!(!tui.screen().contains("Not itemised"));
    assert!(tui.screen().contains("size unknown"));
    tui.type_keys("Gh");
    assert!(
        tui.screen()
            .contains("The content is encrypted or was not recorded")
    );
    tui.type_keys("g");
    assert!(!tui.screen().contains("not itemised"));

    use super::session_view::without_category as short;
    let gap = "not itemised in the transcript";
    assert_eq!(short(BlockCategory::Unitemised, gap), "in the transcript");
    assert_eq!(short(BlockCategory::System, "system: rules"), "rules");
    assert_eq!(
        short(BlockCategory::Assistant, "assistant: "),
        "assistant: "
    );
}

#[test]
fn a_change_leads_to_its_block_and_back() {
    let mut tui = Tui::new(build_demo_session());
    tui.type_keys("2");
    tui.type_keys("N");
    assert_eq!(tui.app.active_turn_idx, 5);
    tui.press(KeyCode::Enter);
    assert!(footer(&tui).contains("Esc back to turns"));
    tui.press(KeyCode::Down);
    // Dropped by the compaction, so only the turn before has it.
    tui.press(KeyCode::Enter);
    assert_eq!(
        (tui.app.next.tab, tui.app.active_turn_idx),
        (Tab::Context, 4)
    );
    assert!(line(&tui, 0).contains("› block #"));
    assert!(tui.screen().contains("dropped by the compaction in turn 6"));
    assert!(footer(&tui).contains("Esc back to turns"));
    tui.press(KeyCode::Esc);
    assert_eq!((tui.app.next.tab, tui.app.active_turn_idx), (Tab::Turns, 5));
    assert_eq!((tui.app.next.in_changes, tui.app.next.change), (true, 1));
    tui.press(KeyCode::Esc);
    assert!(!tui.app.next.in_changes);
    tui.press(KeyCode::Esc);
    assert_eq!(tui.app.page(), Page::Home);
}

#[test]
fn a_lost_cache_is_explained() {
    let mut tui = Tui::new(build_demo_session());
    tui.type_keys("2");
    tui.press(KeyCode::Home);
    tui.type_keys("n");
    assert_eq!(tui.app.active_turn_idx, 3);
    let screen = tui.screen();
    assert!(screen.contains("cache lost: a block changed"), "{screen}");
    assert!(screen.contains("#3"), "{screen}");
    tui.type_keys("}");
    assert_eq!(
        tui.app.active_turn_idx, 0,
        "the next message, around the end"
    );
}

#[test]
fn history_searches_the_whole_session() {
    let mut tui = Tui::new(build_demo_session());
    tui.type_keys("3/lock");
    let rows = tui.app.life_rows();
    assert!(!rows.is_empty());
    assert!(tui.screen().contains(&format!("{} found", rows.len())));
    tui.press(KeyCode::Enter);
    // Long gone from the newest turn, which is the current one.
    let history = tui.app.history();
    let life = &history.lives[rows[0].lives[0]];
    assert!(!life.is_in(6));
    tui.press(KeyCode::Enter);
    assert_eq!(tui.app.next.tab, Tab::Context);
    assert_eq!(tui.app.active_turn_idx, life.last_turn());
    assert_eq!(tui.app.context_block(), Some(life.last_index));
    tui.press(KeyCode::Esc);
    assert_eq!(
        (tui.app.next.tab, tui.app.active_turn_idx),
        (Tab::History, 6)
    );
    assert!(tui.app.inspector_search.is_empty());
    tui.press(KeyCode::Esc);
    assert!(tui.app.next.lives.search.is_empty());

    // By file and tool, into one of them and out again.
    tui.type_keys("g");
    let total: f64 = tui.app.life_rows().iter().map(|r| r.cost).sum();
    tui.type_keys("o");
    tui.type_keys("o");
    let source = tui.app.life_rows()[0].clone();
    tui.press(KeyCode::Enter);
    assert_eq!(tui.app.life_rows().len(), source.lives.len());
    tui.press(KeyCode::Esc);
    assert_eq!(
        tui.app.life_rows()[tui.app.next.lives.selected].name,
        source.name
    );
    tui.type_keys("g");
    let blocks: f64 = tui.app.life_rows().iter().map(|r| r.cost).sum();
    assert!((blocks - total).abs() < 1e-9);
}

#[test]
fn the_strip_takes_clicks_and_drags() {
    let mut tui = Tui::new(build_demo_session());
    let strip = tui.app.hit_map.next.strip.unwrap();
    let col = |turn: usize| strip.area.x + strip.axis.columns_of(turn).start as u16;
    tui.click(col(2), strip.area.y);
    assert_eq!(tui.app.active_turn_idx, 2);
    crate::tui::handle_mouse(
        &mut tui.app,
        crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Drag(crossterm::event::MouseButton::Left),
            column: col(5),
            row: strip.area.y,
            modifiers: crossterm::event::KeyModifiers::NONE,
        },
    );
    assert_eq!(tui.app.active_turn_idx, 5);
}

#[test]
fn a_block_can_be_copied() {
    let mut tui = Tui::new(searchable());
    tui.app.reveal_block(0);
    tui.type_keys("y");
    assert_eq!(tui.app.clipboard.as_deref(), Some("needle one\nNEEDLE two"));
}

#[test]
fn large_groups_show_their_largest_blocks_first() {
    let mut session = build_demo_session();
    let turn = session.turns.last_mut().unwrap();
    for i in 0..20 {
        let name = format!("result {i}");
        let block = crate::tui::tests::block(BlockCategory::ToolResult, &name, &name.repeat(i + 1));
        turn.blocks.push(block);
    }
    crate::analysis::finalize_session(&mut session);
    let mut tui = Tui::new(session);
    let more = |tui: &Tui| {
        let rows = &tui.app.context_view().rows;
        rows.iter().position(|r| matches!(r, context::Row::More(_)))
    };
    let at = more(&tui).expect("a line for the rest");
    assert!(tui.screen().contains("… 18 smaller ones"));
    while tui.app.context_row() != at {
        tui.press(KeyCode::Down);
    }
    tui.press(KeyCode::Enter);
    assert_eq!(more(&tui), None);
    assert!(tui.app.context_block().is_some());
}

#[test]
fn home_shows_usage_per_day_where_there_is_room() {
    let m = Machine::with_sessions();
    let mut tui = m.open("app", (180, 40));
    for range in 0..4 {
        for width in 76..=180 {
            tui.resize(width, 40);
            let screen = tui.screen();
            let dates = screen.lines().nth(5).unwrap();
            assert!(dates.contains("requests, "), "{width}: {dates}");
            let free = |at: usize| dates[..at].ends_with(' ');
            assert!(
                dates.find("today").is_none_or(free),
                "{range} {width}: {dates}"
            );
        }
        tui.type_keys("r");
    }
    tui.resize(80, 24);
    assert!(tui.screen().lines().nth(3).unwrap().starts_with('╰'));
}

#[test]
fn issues_of_the_whole_session_lead_to_their_turns() {
    let mut tui = Tui::new(build_demo_session());
    tui.type_keys("4");
    let screen = tui.screen();
    assert!(screen.contains("issues · whole session"), "{screen}");
    let issues = tui.app.session_issues();
    let lost = |i: &crate::insights::SessionIssue| i.title.starts_with("Cache lost");
    let at = issues.iter().position(lost).unwrap();
    while tui.app.selected_issue() != at {
        tui.press(KeyCode::Down);
    }
    tui.press(KeyCode::Enter);
    assert_eq!(
        (tui.app.next.tab, tui.app.active_turn_idx),
        (Tab::Context, 3)
    );
    assert_eq!(tui.app.context_block(), issues[at].block);
    tui.press(KeyCode::Esc);
    assert_eq!(
        (tui.app.next.tab, tui.app.active_turn_idx),
        (Tab::Issues, 6)
    );
    assert_eq!(tui.app.selected_issue(), at);

    tui.type_keys("a");
    assert!(tui.screen().contains("issues · turn 7"));
    let mut one = build_demo_session();
    one.turns.truncate(1);
    let mut tui = Tui::new(one);
    tui.type_keys("4a");
    assert!(tui.screen().contains("issues · turn 1"));
}

#[test]
fn a_lost_cache_without_a_block_leads_to_its_turn() {
    let mut session = build_demo_session();
    // The same prefix, so only the pause explains it.
    let first = session.turns[2].blocks[2].clone();
    for turn in &mut session.turns[3..] {
        turn.blocks[2] = first.clone();
    }
    session.turns[3].timestamp = session.turns[2]
        .timestamp
        .map(|t| t + chrono::TimeDelta::hours(2));
    crate::analysis::finalize_session(&mut session);
    session.turns[3].cache_prefix_tokens = 0;
    for turn in &mut session.turns {
        turn.usage.as_mut().unwrap().cache_read_tokens = turn.cache_prefix_tokens;
    }
    let mut tui = Tui::new(session);
    tui.type_keys("4");
    let issues = tui.app.session_issues();
    let at = issues
        .iter()
        .position(|i| i.title == "Cache lost once after a pause");
    let at = at.unwrap_or_else(|| panic!("{issues:#?}"));
    *tui.app.issue_slot() = at;
    tui.settle();
    tui.press(KeyCode::Enter);
    assert_eq!((tui.app.next.tab, tui.app.active_turn_idx), (Tab::Turns, 3));
    assert!(footer(&tui).contains("Esc back to issues"));
    tui.press(KeyCode::Esc);
    assert_eq!(
        (tui.app.next.tab, tui.app.active_turn_idx),
        (Tab::Issues, 6)
    );
}

#[test]
fn thinking_without_text_is_one_row() {
    let mut session = build_demo_session();
    for b in session.turns.iter_mut().flat_map(|t| &mut t.blocks) {
        if b.category == BlockCategory::Thinking {
            b.content = "".into();
            b.content_hash = crate::model::hash_str("");
        }
    }
    let mut tui = Tui::new(session);
    let spent = |tui: &Tui| tui.app.life_rows().iter().map(|r| r.cost).sum::<f64>();
    let total: f64 = tui.app.history().lives.iter().map(|l| l.cost).sum();
    tui.type_keys("3");
    let rows = tui.app.life_rows();
    let thinking: Vec<usize> = (0..rows.len())
        .filter(|&i| rows[i].category == BlockCategory::Thinking)
        .collect();
    assert_eq!(thinking.len(), 1);
    assert!((spent(&tui) - total).abs() < 1e-9);
    tui.app.next.lives.selected = thinking[0];
    tui.settle();
    assert!(tui.screen().contains("thinking, text not recorded"));
    tui.press(KeyCode::Enter);
    assert_eq!(tui.app.next.tab, Tab::History);
}

#[test]
fn launch_reads_the_directorys_newest_session_without_blocking() {
    let m = Machine::with_sessions();
    let mut tui = m.launch("app", (130, 36));
    assert_eq!(tui.app.page(), Page::Home);
    assert!(tui.app.loading.is_none(), "no overlay");
    assert!(!tui.app.has_session());
    tui.wait_for("startup", |app| {
        !app.library.is_scanning() && app.preload.is_none()
    });
    assert_eq!(tui.app.page(), Page::Home, "stays where the user is");
    assert_eq!(tui.app.session.title, "Fix the parser");
    let wake = tui.app.next_wake(std::time::Instant::now());
    assert_eq!(wake, None, "nothing left to do");
    assert!(!listed(&tui).contains(&"Look around".to_string()));

    // It is in memory already; any other one is loaded first.
    tui.press(KeyCode::Enter);
    assert_eq!(tui.app.page(), Page::Session);
    tui.press(KeyCode::Esc);
    tui.press(KeyCode::Char('j'));
    tui.press(KeyCode::Enter);
    assert!(tui.app.loading.is_some());
    tui.finish_loading();
    assert_eq!(tui.app.page(), Page::Session);
    assert_eq!(tui.app.session.title, "Write zebra docs");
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
    let usable = ["-", "Fix the parser", "Write zebra docs", "Set up CI", "-"];
    assert_eq!(listed(&tui)[..5], usable);
    assert_eq!(selected(&tui), "Fix the parser");
    assert_eq!(tui.app.session.title, "Fix the parser");
    assert!(tui.app.status.is_none());
    // Shown on request, together with subagents.
    let before = listed(&tui).len();
    tui.type_keys("t");
    assert_eq!(listed(&tui).len(), before + 3);
    assert_eq!(selected(&tui), "Fix the parser");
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
    assert_eq!(selected(&tui), "Fix the parser");
    assert!(tui.app.status.is_none(), "nothing the user has to know");
    // Asked for by hand it says why, before where.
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
fn rows_are_ordered_by_the_age_they_show() {
    let m = Machine::with_sessions();
    // Copied or touched just now, but last used long ago.
    let old = m.claude_path("app", "a-old");
    let file = std::fs::File::options().write(true).open(old).unwrap();
    file.set_modified(std::time::SystemTime::now()).unwrap();
    let tui = m.open("app", (130, 36));
    let usable = ["Fix the parser", "Write zebra docs", "Set up CI"];
    assert_eq!(listed(&tui)[1..4], usable);
}

#[test]
fn session_search_covers_what_the_index_knows() {
    let m = Machine::with_sessions();
    let mut tui = m.open("app", (130, 36));
    tui.press(KeyCode::Char('/'));
    for (query, expected) in [
        ("feature-x zebra", "Write zebra docs"), // branch + title
        ("opus ci", "Set up CI"),                // model
        ("codex", "Parser for lib"),             // agent
        ("a-old", "Set up CI"),                  // session id
    ] {
        tui.ctrl('u');
        tui.type_keys(query);
        let mut found = listed(&tui);
        found.retain(|l| l != "-" && !l.starts_with('['));
        assert_eq!(found, [expected], "{query}");
    }
    // The field keeps focus while moving, and takes pasted text.
    tui.ctrl('u');
    tui.type_keys("pars");
    tui.press(KeyCode::Down);
    assert!(tui.app.next.home.typing);
    tui.ctrl('u');
    crate::tui::handle_event(&mut tui.app, crossterm::event::Event::Paste("zebra".into()));
    assert_eq!(selected(&tui), "Write zebra docs");
}
