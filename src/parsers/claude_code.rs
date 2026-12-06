use crate::model::{BlockCategory, ContextBlock, Session, SourceKind, Turn, truncate_str};
use crate::parsers::anthropic::{extract_anthropic_message_blocks, parse_anthropic_usage};
use crate::parsers::{infer_title_from_blocks, parse_rfc3339};
use crate::tokenizer::{count_tokens, model_context_limit};
use anyhow::{Result, bail};
use serde_json::Value;
use std::collections::HashMap;

/// Parse a Claude Code transcript JSONL (`~/.claude/projects/<project>/<session>.jsonl`).
///
/// Reconstructs turn-by-turn cumulative context snapshots, honors compaction summary resets,
/// correlates tool_use_id -> tool_result labels/paths, and reconciles hidden system/tool-schema
/// overhead from real API `usage` counters when present.
pub fn parse_claude_code_jsonl(trimmed: &str, fallback_name: &str) -> Result<Session> {
    let mut session_id = fallback_name.to_string();
    let mut model = "claude-sonnet-4".to_string();
    let mut tool_lookup: HashMap<String, (String, Option<String>, Option<String>)> = HashMap::new();
    let mut active_blocks: Vec<ContextBlock> = Vec::new();
    let mut turns: Vec<Turn> = Vec::new();
    let mut inferred_overhead_tokens: usize = 0;

    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(rec) = serde_json::from_str::<Value>(line) else {
            continue;
        };

        if let Some(sid) = rec.get("sessionId").and_then(|s| s.as_str()) {
            session_id = sid.to_string();
        }

        let rec_type = rec.get("type").and_then(|t| t.as_str()).unwrap_or("");
        let subtype = rec.get("subtype").and_then(|t| t.as_str()).unwrap_or("");
        let is_compact = rec
            .get("isCompactSummary")
            .and_then(|b| b.as_bool())
            .unwrap_or(false)
            || rec_type == "summary"
            || subtype == "compact_boundary";
        let is_meta = rec.get("isMeta").and_then(|b| b.as_bool()).unwrap_or(false);
        let ts = rec
            .get("timestamp")
            .and_then(|t| t.as_str())
            .and_then(parse_rfc3339);

        // Skip non-context bookkeeping events
        if matches!(
            rec_type,
            "progress" | "file-history-snapshot" | "queue-operation"
        ) {
            continue;
        }

        // Compaction summary resets the accumulated conversation history
        if is_compact {
            let summary_text = rec
                .get("summary")
                .and_then(|s| s.as_str())
                .map(ToString::to_string)
                .or_else(|| {
                    rec.pointer("/message/content")
                        .and_then(|c| c.as_str())
                        .map(ToString::to_string)
                })
                .unwrap_or_else(|| "Conversation compacted".to_string());

            // Keep only system blocks, replace older conversation history with summary
            active_blocks.retain(|b| b.category == BlockCategory::System);
            let mut b = ContextBlock::new(
                BlockCategory::System,
                "system",
                format!("compaction summary: {}", truncate_str(&summary_text, 44)),
                summary_text.clone(),
                count_tokens(&summary_text, &model),
            );
            b.source_group = Some("compaction".to_string());
            active_blocks.push(b);
            continue;
        }

        if let Some(msg) = rec.get("message") {
            if let Some(m) = msg.get("model").and_then(|v| v.as_str()) {
                model = m.to_string();
            }

            let role =
                msg.get("role")
                    .and_then(|r| r.as_str())
                    .unwrap_or(if rec_type == "assistant" {
                        "assistant"
                    } else {
                        "user"
                    });

            let effective_role = if is_meta && role == "user" {
                "system"
            } else {
                role
            };

            let mut msg_blocks = Vec::new();
            extract_anthropic_message_blocks(
                msg,
                effective_role,
                &model,
                &mut tool_lookup,
                &mut msg_blocks,
            );

            if rec_type == "assistant" || role == "assistant" {
                let usage = parse_anthropic_usage(msg.get("usage"));

                // Snapshot the context window for this turn.
                // Notice: API usage `input_tokens` represents the prompt sent *before* this assistant response,
                // while we include this turn's response blocks for full visibility and calculate hidden overhead cleanly.
                let mut turn_blocks = Vec::new();
                let visible_input_tokens: usize = active_blocks.iter().map(|b| b.tokens).sum();

                if let Some(ref u) = usage
                    && u.input_tokens > visible_input_tokens + 400
                {
                    // Estimate hidden system prompt + tool schemas omitted from Claude Code JSONL
                    let diff = u.input_tokens - visible_input_tokens;
                    if inferred_overhead_tokens == 0 || diff < inferred_overhead_tokens {
                        inferred_overhead_tokens = diff;
                    }
                }

                if inferred_overhead_tokens > 0 {
                    let mut overhead = ContextBlock::new(
                        BlockCategory::System,
                        "system",
                        "system prompt + tool schemas (inferred from API usage)",
                        "Claude Code JSONL transcripts omit the built-in system prompt, CLAUDE.md injections, and MCP tool JSON schemas.\n\
                         Token count inferred from the gap between API-reported input_tokens and visible transcript messages.\n\
                         Tip: run `cviz proxy --tui` with ANTHROPIC_BASE_URL to inspect every raw system & tool schema block!",
                        inferred_overhead_tokens,
                    );
                    overhead.source_group = Some("inferred_overhead".to_string());
                    overhead.cache_breakpoint = true;
                    turn_blocks.push(overhead);
                }

                turn_blocks.extend(active_blocks.iter().cloned());
                turn_blocks.extend(msg_blocks.iter().cloned());

                // Only emit a new turn if we have usage or distinct assistant output
                let merge_into_prev = turns.last().is_some_and(|prev| {
                    // Claude Code sometimes splits streaming thinking/text/tool_use chunks across consecutive
                    // JSONL lines with the same message.id
                    let cur_id = msg.get("id").and_then(|x| x.as_str());
                    let prev_ts_close = prev.timestamp == ts && cur_id.is_some();
                    prev_ts_close && usage.is_none()
                });

                if merge_into_prev && let Some(prev) = turns.last_mut() {
                    prev.blocks.extend(msg_blocks.iter().cloned());
                } else {
                    let mut turn = Turn::new(turns.len() + 1);
                    turn.timestamp = ts;
                    turn.model = Some(model.clone());
                    turn.blocks = turn_blocks;
                    turn.usage = usage;
                    turns.push(turn);
                }

                active_blocks.extend(msg_blocks);
            } else {
                active_blocks.extend(msg_blocks);
            }
        } else if rec_type == "system"
            && let Some(content) = rec.get("content").and_then(|c| c.as_str())
            && !content.trim().is_empty()
        {
            let mut b = ContextBlock::new(
                BlockCategory::System,
                "system",
                format!("system: {}", truncate_str(content.trim(), 52)),
                content.to_string(),
                count_tokens(content, &model),
            );
            b.source_group = Some("system_prompt".to_string());
            active_blocks.push(b);
        }
    }

    if turns.is_empty() {
        if active_blocks.is_empty() {
            bail!("no Claude Code conversation messages found in JSONL");
        }
        let mut turn = Turn::new(1);
        turn.model = Some(model.clone());
        turn.blocks = active_blocks;
        turns.push(turn);
    }

    let title = turns
        .first()
        .map(|t| infer_title_from_blocks(&t.blocks, fallback_name))
        .unwrap_or_else(|| fallback_name.to_string());

    Ok(Session {
        id: session_id,
        title,
        source: SourceKind::ClaudeCode,
        source_path: None,
        context_limit: model_context_limit(&model),
        model,
        turns,
    })
}
