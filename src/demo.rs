use crate::model::{BlockCategory, ContextBlock, Session, SourceKind, TokenUsage, Turn};
use chrono::{Duration, Utc};

/// Build a rich, realistic 7-turn coding-agent session demonstrating:
/// - System prompt + CLAUDE.md + skills
/// - Built-in tools + bloated MCP server schemas (24 GitHub tools loaded, 1 used)
/// - Normal prompt cache prefix growth across turns 1..3
/// - A huge `bash: cargo test` stderr spike on Turn 3
/// - A duplicate read of `Cargo.lock` on Turn 4 + a cache-busting timestamp mutation in System
/// - A failed tool retry loop on Turn 5
/// - Context compaction on Turn 6 (-68% tokens!)
/// - Clean recovery and final patch verification on Turn 7
pub fn build_demo_session() -> Session {
    let base_time = Utc::now() - Duration::minutes(18);
    let model = "claude-sonnet-4-20250514".to_string();

    let sys_core = make_block(
        BlockCategory::System,
        "system",
        "system: core agent instructions",
        Some("system_prompt"),
        None,
        None,
        "You are an expert Rust software engineering agent working in /workspace/payments-api.\n\
         Always inspect tests before editing, keep changes minimal, verify with `cargo test`, and never skip error handling.\n\
         Follow workspace conventions in CLAUDE.md and respect strict async cancellation safety.",
        5_400,
        true,
        false,
    );

    let sys_claude_md = make_block(
        BlockCategory::System,
        "system",
        "CLAUDE.md (project guidelines)",
        Some("project_rules"),
        None,
        Some("CLAUDE.md"),
        "# Payments API Engineering Rules\n\
         - Use sqlx compile-time checked queries.\n\
         - Never log raw PAN/CVV or webhook HMAC secrets.\n\
         - Idempotency keys must be stored with serializable isolation.\n\
         - All migrations live under migrations/ with rollback scripts.",
        2_900,
        false,
        false,
    );

    let mut sys_dynamic_t1 = make_block(
        BlockCategory::System,
        "system",
        "system: workspace env & git status",
        Some("dynamic_env"),
        None,
        None,
        "cwd: /workspace/payments-api\nbranch: feat/idempotency-retry\ntimestamp: 2026-11-28T14:30:00Z",
        650,
        false,
        false,
    );

    // Built-in tools
    let builtin_tools = vec![
        ("Read", 1_150),
        ("Edit", 1_400),
        ("Write", 950),
        ("Bash", 1_650),
        ("Grep", 1_200),
        ("Glob", 820),
        ("WebSearch", 980),
    ]
    .into_iter()
    .map(|(name, toks)| {
        make_block(
            BlockCategory::ToolDefs,
            "schema",
            format!("tool: {name}"),
            Some("builtin"),
            Some(name),
            None,
            format!(
                "{{\"name\": \"{name}\", \"description\": \"Built-in agent tool {name}\", \"input_schema\": {{\"type\": \"object\", \"properties\": {{...}}}}}}"
            ),
            toks,
            false,
            false,
        )
    })
    .collect::<Vec<_>>();

    // Bloated MCP GitHub server (20 tool definitions, only 1 ever invoked)
    let github_tool_names = [
        "mcp__github__get_issue",
        "mcp__github__create_issue",
        "mcp__github__update_issue",
        "mcp__github__list_issues",
        "mcp__github__create_pull_request",
        "mcp__github__get_pull_request",
        "mcp__github__merge_pull_request",
        "mcp__github__list_commits",
        "mcp__github__get_file_contents",
        "mcp__github__create_or_update_file",
        "mcp__github__push_files",
        "mcp__github__search_code",
        "mcp__github__search_repositories",
        "mcp__github__fork_repository",
        "mcp__github__create_branch",
        "mcp__github__list_workflows",
        "mcp__github__trigger_workflow",
        "mcp__github__get_workflow_logs",
    ];
    let mut mcp_github_tools: Vec<ContextBlock> = github_tool_names
        .iter()
        .enumerate()
        .map(|(idx, name)| {
            let mut b = make_block(
                BlockCategory::ToolDefs,
                "schema",
                format!("schema: {name}"),
                Some("mcp:github"),
                Some(name),
                None,
                format!(
                    "{{\"name\": \"{name}\", \"description\": \"GitHub MCP endpoint for {name} with pagination, filters, and auth params\", \"input_schema\": {{\"type\": \"object\", \"required\": [\"owner\", \"repo\"]}}}}"
                ),
                740 + (idx % 4) * 90,
                false,
                false,
            );
            if idx == github_tool_names.len() - 1 {
                b.cache_breakpoint = true;
            }
            b
        })
        .collect();

    // MCP Postgres server (6 tools, 0 used)
    let mcp_pg_tools: Vec<ContextBlock> = [
        "mcp__postgres__query",
        "mcp__postgres__list_tables",
        "mcp__postgres__describe_table",
        "mcp__postgres__explain_query",
        "mcp__postgres__list_indexes",
        "mcp__postgres__table_stats",
    ]
    .iter()
    .map(|name| {
        make_block(
            BlockCategory::ToolDefs,
            "schema",
            format!("schema: {name}"),
            Some("mcp:postgres"),
            Some(name),
            None,
            format!("{{\"name\": \"{name}\", \"description\": \"PostgreSQL MCP tool\"}}"),
            680,
            false,
            false,
        )
    })
    .collect();
    mcp_github_tools.extend(mcp_pg_tools);

    // Base static prefix
    let mut base_prefix = vec![
        sys_core.clone(),
        sys_claude_md.clone(),
        sys_dynamic_t1.clone(),
    ];
    base_prefix.extend(builtin_tools.clone());
    base_prefix.extend(mcp_github_tools.clone());

    // Conversation blocks introduced over turns
    let u1 = make_block(
        BlockCategory::User,
        "user",
        "user: Fix duplicate webhook charge race condition",
        Some("conversation"),
        None,
        None,
        "Investigate why concurrent Stripe webhook retries create duplicate ledger entries in `src/webhooks/handler.rs`, check GitHub issue #418 for repro logs, and add a regression test.",
        180,
        false,
        false,
    );
    let th1 = make_block(
        BlockCategory::Thinking,
        "assistant",
        "thinking: plan investigation & read handler",
        Some("reasoning"),
        None,
        None,
        "I should fetch issue #418 from GitHub MCP, inspect `src/webhooks/handler.rs` and `src/ledger/store.rs`, and examine Cargo.lock to check sqlx/tokio versions.",
        1_450,
        false,
        false,
    );
    let tc1_gh = make_block(
        BlockCategory::ToolCall,
        "assistant",
        "call: mcp__github__get_issue (#418)",
        Some("mcp:github"),
        Some("mcp__github__get_issue"),
        None,
        "{\"owner\": \"acme\", \"repo\": \"payments-api\", \"issue_number\": 418}",
        95,
        false,
        false,
    );
    let tr1_gh = make_block(
        BlockCategory::ToolResult,
        "tool",
        "mcp__github__get_issue: issue #418",
        Some("mcp:github"),
        Some("mcp__github__get_issue"),
        None,
        "Issue #418: Duplicate ledger rows when two webhook deliveries arrive within 8ms.\nStack trace points to `handler.rs:142` missing `ON CONFLICT (idempotency_key) DO NOTHING`.",
        1_820,
        false,
        false,
    );
    let tc1_read = make_block(
        BlockCategory::ToolCall,
        "assistant",
        "call: Read src/webhooks/handler.rs",
        Some("Read"),
        Some("Read"),
        Some("src/webhooks/handler.rs"),
        "{\"file_path\": \"src/webhooks/handler.rs\"}",
        60,
        false,
        false,
    );
    let tr1_read = make_block(
        BlockCategory::ToolResult,
        "tool",
        "Read: src/webhooks/handler.rs",
        Some("Read"),
        Some("Read"),
        Some("src/webhooks/handler.rs"),
        "pub async fn handle_stripe_event(pool: &PgPool, evt: StripeEvent) -> Result<StatusCode> {\n    // FIXME: check-then-insert race condition!\n    if store::exists_key(pool, &evt.idempotency_key).await? {\n        return Ok(StatusCode::OK);\n    }\n    store::insert_ledger_entry(pool, &evt).await?;\n    Ok(StatusCode::CREATED)\n}\n// ... (412 lines)",
        6_400,
        false,
        false,
    );

    // Turn 2: reads Cargo.lock (huge!) + ledger store
    let th2 = make_block(
        BlockCategory::Thinking,
        "assistant",
        "thinking: inspect Cargo.lock and ledger store",
        Some("reasoning"),
        None,
        None,
        "Let's inspect `Cargo.lock` to verify sqlx feature flags and also read `src/ledger/store.rs`.",
        1_120,
        false,
        false,
    );
    let tc2_lock = make_block(
        BlockCategory::ToolCall,
        "assistant",
        "call: Read Cargo.lock",
        Some("Read"),
        Some("Read"),
        Some("Cargo.lock"),
        "{\"file_path\": \"Cargo.lock\"}",
        55,
        false,
        false,
    );
    let tr2_lock = make_block(
        BlockCategory::ToolResult,
        "tool",
        "Read: Cargo.lock (3,420 lines)",
        Some("Read"),
        Some("Read"),
        Some("Cargo.lock"),
        "# This file is automatically @generated by Cargo.\nversion = 4\n\n[[package]]\nname = \"sqlx\"\nversion = \"0.8.3\"\n...\n(3,420 lines of dependency graph checksums)",
        22_800,
        false,
        false,
    );
    let tc2_store = make_block(
        BlockCategory::ToolCall,
        "assistant",
        "call: Read src/ledger/store.rs",
        Some("Read"),
        Some("Read"),
        Some("src/ledger/store.rs"),
        "{\"file_path\": \"src/ledger/store.rs\"}",
        58,
        false,
        false,
    );
    let tr2_store = make_block(
        BlockCategory::ToolResult,
        "tool",
        "Read: src/ledger/store.rs",
        Some("Read"),
        Some("Read"),
        Some("src/ledger/store.rs"),
        "pub async fn insert_ledger_entry(pool: &PgPool, evt: &StripeEvent) -> Result<InsertOutcome> {\n    sqlx::query!(\"INSERT INTO ledger_entries ...\")\n}\n// ... (280 lines)",
        5_200,
        false,
        false,
    );

    // Turn 3: Edits store + runs `cargo test -- --nocapture` -> massive 48k stderr trace spike!
    let th3 = make_block(
        BlockCategory::Thinking,
        "assistant",
        "thinking: switch to atomic INSERT ON CONFLICT",
        Some("reasoning"),
        None,
        None,
        "Replacing check-then-insert with `INSERT INTO ledger_entries ... ON CONFLICT (idempotency_key) DO NOTHING RETURNING id`. Now running the full integration suite with verbose SQL logging.",
        2_340,
        false,
        false,
    );
    let tc3_edit = make_block(
        BlockCategory::ToolCall,
        "assistant",
        "call: Edit src/ledger/store.rs",
        Some("Edit"),
        Some("Edit"),
        Some("src/ledger/store.rs"),
        "{\"file_path\": \"src/ledger/store.rs\", \"old_string\": \"INSERT INTO ledger_entries\", \"new_string\": \"INSERT INTO ledger_entries ... ON CONFLICT (idempotency_key) DO NOTHING\"}",
        410,
        false,
        false,
    );
    let tr3_edit = make_block(
        BlockCategory::ToolResult,
        "tool",
        "Edit: src/ledger/store.rs (ok)",
        Some("Edit"),
        Some("Edit"),
        Some("src/ledger/store.rs"),
        "Successfully updated src/ledger/store.rs (+18 -9 lines).",
        140,
        false,
        false,
    );
    let tc3_bash = make_block(
        BlockCategory::ToolCall,
        "assistant",
        "call: Bash `RUST_LOG=trace cargo test -- --nocapture`",
        Some("Bash"),
        Some("Bash"),
        None,
        "{\"command\": \"RUST_LOG=trace cargo test -- --nocapture\"}",
        72,
        false,
        false,
    );
    let tr3_bash = make_block(
        BlockCategory::ToolResult,
        "tool",
        "Bash: RUST_LOG=trace cargo test (full trace stderr)",
        Some("Bash"),
        Some("Bash"),
        None,
        "   Compiling payments-api v0.14.2\nTRACE sqlx::query: summary=\"SELECT ...\" elapsed=1.2ms\nTRACE hyper_util::client: pooled connection\n... [14,820 lines of trace logs truncated] ...\nFAILED: tests::webhook_concurrent_retry panicked at assertion left == right (left: 201, right: 200)",
        48_600,
        false,
        true,
    );

    // Turn 4: CACHE BUSTER! Dynamic system block timestamp mutates + duplicate read of Cargo.lock!
    let mut sys_dynamic_t4 = sys_dynamic_t1.clone();
    sys_dynamic_t4.content =
        "cwd: /workspace/payments-api\nbranch: feat/idempotency-retry\ntimestamp: 2026-11-28T14:39:12Z (dirty: 2 files)"
            .into();
    sys_dynamic_t4.content_hash = crate::model::hash_str(&sys_dynamic_t4.content);
    sys_dynamic_t4.id = format!("{:016x}", sys_dynamic_t4.content_hash);
    sys_dynamic_t4.tokens = 665;

    let u4 = make_block(
        BlockCategory::User,
        "user",
        "user: Check why returning 201 instead of 200 on conflict",
        Some("conversation"),
        None,
        None,
        "Looks like the test expects 200 OK when the idempotency key already existed, not 201 Created.",
        110,
        false,
        false,
    );
    let th4 = make_block(
        BlockCategory::Thinking,
        "assistant",
        "thinking: inspect handler & re-check Cargo.lock",
        Some("reasoning"),
        None,
        None,
        "Right, when `ON CONFLICT DO NOTHING` returns 0 rows we should return `InsertOutcome::AlreadyExists` -> `StatusCode::OK`. Let me re-read Cargo.lock and handler.rs to be sure.",
        1_680,
        false,
        false,
    );
    let tc4_lock_dup = make_block(
        BlockCategory::ToolCall,
        "assistant",
        "call: Read Cargo.lock (duplicate)",
        Some("Read"),
        Some("Read"),
        Some("Cargo.lock"),
        "{\"file_path\": \"Cargo.lock\"}",
        55,
        false,
        false,
    );
    let tr4_lock_dup = tr2_lock.clone(); // Exact duplicate 22.8k read!

    // Turn 5: Repeated Bash failure loop before fixing handler.rs (pushes over 160k -> 82%!)
    let tc5_bash_err = make_block(
        BlockCategory::ToolCall,
        "assistant",
        "call: Bash `cargo test webhook_concurrent_retry`",
        Some("Bash"),
        Some("Bash"),
        None,
        "{\"command\": \"cargo test webhook_concurrent_retry\"}",
        65,
        false,
        false,
    );
    let tr5_bash_err = make_block(
        BlockCategory::ToolResult,
        "tool",
        "Bash: cargo test webhook_concurrent_retry (compile err)",
        Some("Bash"),
        Some("Bash"),
        None,
        "error[E0308]: mismatched types in src/webhooks/handler.rs:148\n  expected `StatusCode`, found `Option<Uuid>`\nhelp: match on `InsertOutcome::{Created, Duplicate}`",
        9_800,
        false,
        true,
    );
    let a5 = make_block(
        BlockCategory::Assistant,
        "assistant",
        "assistant: diagnosed return type mismatch",
        Some("conversation"),
        None,
        None,
        "Found the return type mismatch in `handler.rs:148`. Context is getting full (83%), compacting older trace output before applying final fix.",
        620,
        false,
        false,
    );

    // Turn 6: COMPACTION! Older tool results + trace logs summarized down from 166k -> 51k!
    let compacted_summary = make_block(
        BlockCategory::System,
        "system",
        "compaction_summary (turns 1-5 condensed)",
        Some("compaction"),
        None,
        None,
        "## Compacted Session Summary\n\
         - Issue #418: Concurrent webhook race in `src/webhooks/handler.rs`.\n\
         - Updated `src/ledger/store.rs` to use `INSERT ... ON CONFLICT (idempotency_key) DO NOTHING RETURNING id`.\n\
         - Pending: map `None` -> `StatusCode::OK` in `handler.rs:148` and re-run `cargo test webhook_concurrent_retry`.",
        3_200,
        true,
        false,
    );
    let th6 = make_block(
        BlockCategory::Thinking,
        "assistant",
        "thinking: patch handler.rs status code mapping",
        Some("reasoning"),
        None,
        None,
        "Applying the match arm in `src/webhooks/handler.rs` and running the targeted regression test without `RUST_LOG=trace`.",
        980,
        false,
        false,
    );
    let tc6_edit = make_block(
        BlockCategory::ToolCall,
        "assistant",
        "call: Edit src/webhooks/handler.rs",
        Some("Edit"),
        Some("Edit"),
        Some("src/webhooks/handler.rs"),
        "{\"file_path\": \"src/webhooks/handler.rs\", \"old_string\": \"store::insert_ledger_entry\", \"new_string\": \"match store::insert_ledger_entry(pool, &evt).await? { ... }\"}",
        380,
        false,
        false,
    );
    let tr6_edit = make_block(
        BlockCategory::ToolResult,
        "tool",
        "Edit: src/webhooks/handler.rs (ok)",
        Some("Edit"),
        Some("Edit"),
        Some("src/webhooks/handler.rs"),
        "Successfully updated src/webhooks/handler.rs (+7 -3 lines).",
        120,
        false,
        false,
    );

    // Turn 7: Final passing test + clean answer
    let tc7_bash = make_block(
        BlockCategory::ToolCall,
        "assistant",
        "call: Bash `cargo test --quiet`",
        Some("Bash"),
        Some("Bash"),
        None,
        "{\"command\": \"cargo test --quiet\"}",
        52,
        false,
        false,
    );
    let tr7_bash = make_block(
        BlockCategory::ToolResult,
        "tool",
        "Bash: cargo test --quiet (48 passed)",
        Some("Bash"),
        Some("Bash"),
        None,
        "running 48 tests\n................................................\ntest result: ok. 48 passed; 0 failed; 0 ignored; finished in 1.84s",
        420,
        false,
        false,
    );
    let a7 = make_block(
        BlockCategory::Assistant,
        "assistant",
        "assistant: final fix summary & verification",
        Some("conversation"),
        None,
        None,
        "Fixed the duplicate webhook charge race condition from issue #418:\n1. Replaced check-then-insert in `src/ledger/store.rs` with atomic `INSERT ... ON CONFLICT (idempotency_key) DO NOTHING RETURNING id`.\n2. Mapped duplicate inserts to `200 OK` (and new inserts to `201 Created`) in `src/webhooks/handler.rs`.\n3. Added concurrent retry test `webhook_concurrent_retry`; all 48 tests pass.",
        540,
        false,
        false,
    );

    // Assemble Turn 1..7 cumulative context snapshots
    let mut t1_blocks = base_prefix.clone();
    t1_blocks.extend([
        u1.clone(),
        th1.clone(),
        tc1_gh.clone(),
        tr1_gh.clone(),
        tc1_read.clone(),
        tr1_read.clone(),
    ]);

    let mut t2_blocks = t1_blocks.clone();
    t2_blocks.extend([
        th2.clone(),
        tc2_lock.clone(),
        tr2_lock.clone(),
        tc2_store.clone(),
        tr2_store.clone(),
    ]);

    let mut t3_blocks = t2_blocks.clone();
    t3_blocks.extend([
        th3.clone(),
        tc3_edit.clone(),
        tr3_edit.clone(),
        tc3_bash.clone(),
        tr3_bash.clone(),
    ]);

    // Turn 4 mutates index 2 (sys_dynamic) -> breaks prefix cache right after CLAUDE.md!
    let mut t4_blocks = t3_blocks.clone();
    t4_blocks[2] = sys_dynamic_t4.clone();
    t4_blocks.extend([
        u4.clone(),
        th4.clone(),
        tc4_lock_dup.clone(),
        tr4_lock_dup.clone(),
    ]);

    let mut t5_blocks = t4_blocks.clone();
    t5_blocks.extend([tc5_bash_err.clone(), tr5_bash_err.clone(), a5.clone()]);

    // Turn 6 compacts history cleanly
    let mut t6_blocks = vec![
        sys_core.clone(),
        sys_claude_md.clone(),
        sys_dynamic_t4.clone(),
    ];
    t6_blocks.extend(builtin_tools.clone());
    t6_blocks.extend(mcp_github_tools.clone());
    t6_blocks.extend([
        compacted_summary.clone(),
        th6.clone(),
        tc6_edit.clone(),
        tr6_edit.clone(),
    ]);

    let mut t7_blocks = t6_blocks.clone();
    t7_blocks.extend([tc7_bash.clone(), tr7_bash.clone(), a7.clone()]);

    let raw_turns = [
        (t1_blocks, 0, 1_920),
        (t2_blocks, 3, 1_410),
        (t3_blocks, 6, 2_890),
        (t4_blocks, 9, 2_120),
        (t5_blocks, 12, 1_350),
        (t6_blocks, 15, 1_640),
        (t7_blocks, 17, 890),
    ];

    let turns: Vec<Turn> = raw_turns
        .into_iter()
        .enumerate()
        .map(|(i, (blocks, mins, out_toks))| {
            let mut turn = Turn::new(i + 1);
            turn.timestamp = Some(base_time + Duration::minutes(mins));
            turn.model = Some(model.clone());
            let sum: usize = blocks.iter().map(|b| b.tokens).sum();
            turn.blocks = blocks;
            turn.usage = Some(TokenUsage {
                input_tokens: sum,
                output_tokens: out_toks,
                cache_read_tokens: 0, // computed accurately by analysis::finalize_session via LCP
                cache_write_tokens: if i == 0 || i == 3 || i == 5 { sum } else { 0 },
                reasoning_tokens: turn
                    .blocks
                    .iter()
                    .filter(|b| b.category == BlockCategory::Thinking)
                    .map(|b| b.tokens)
                    .sum(),
            });
            turn
        })
        .collect();

    let mut session = Session {
        id: "demo-payments-race-418".to_string(),
        title: "Fix duplicate webhook charge race (#418)".to_string(),
        source: SourceKind::Demo,
        source_path: None,
        model,
        context_limit: 200_000,
        turns,
    };

    // Keep sys_dynamic_t1 lint-clean
    let _ = &mut sys_dynamic_t1;
    crate::analysis::finalize_session(&mut session);
    session
}

#[allow(clippy::too_many_arguments)]
fn make_block(
    category: BlockCategory,
    role: &str,
    label: impl Into<String>,
    source_group: Option<&str>,
    tool_name: Option<&str>,
    file_path: Option<&str>,
    content: impl Into<crate::model::Text>,
    tokens: usize,
    cache_breakpoint: bool,
    is_error: bool,
) -> ContextBlock {
    let mut b = ContextBlock::new(category, role, label, content, tokens);
    b.chars = b.chars.max((tokens as f64 * 3.85) as usize);
    b.source_group = source_group.map(ToString::to_string);
    b.tool_name = tool_name.map(ToString::to_string);
    b.file_path = file_path.map(ToString::to_string);
    b.cache_breakpoint = cache_breakpoint;
    b.is_error = is_error;
    b
}
