use crate::model::{BlockCategory, ContextBlock, Session, SourceKind, Turn, truncate_str};
use crate::parsers::anthropic::{extract_anthropic_message_blocks, parse_anthropic_usage};
use crate::parsers::gaps::{Gaps, add_gap_blocks};
use crate::parsers::parse_rfc3339;
use crate::parsers::prompt::{TITLE_CHARS, clean_prompt, collapse, command_line};
use crate::tokenizer::{count_tokens, model_context_limit};
use anyhow::{Result, bail};
use serde_json::Value;
use std::collections::HashMap;

const GAPS: Gaps = Gaps {
    fixed_label: "system prompt + tool schemas (inferred from API usage)",
    fixed_text: "Claude Code JSONL transcripts omit the built-in system prompt, CLAUDE.md injections, and MCP tool JSON schemas.\n\
         Token count inferred from the gap between API-reported input_tokens and visible transcript messages.\n\
         Tip: run `cviz proxy --tui` with ANTHROPIC_BASE_URL to inspect every raw system & tool schema block!",
    rest_text: "The API counted these tokens on top of the messages in the transcript.\n\
         They are attachments, reminders, encrypted thinking, messages kept through a compaction, and estimation error.\n\
         Tip: run `cviz proxy --tui` with ANTHROPIC_BASE_URL to inspect the real request.",
};

/// Parse a Claude Code transcript JSONL (`~/.claude/projects/<project>/<session>.jsonl`).
///
/// Rebuilds the context window of every model request: history accumulates until a compaction
/// replaces it, and whatever the API counted but the transcript lacks is added as separate
/// blocks, so that each turn is as large as the API says.
pub fn parse_claude_code_jsonl(trimmed: &str, fallback_name: &str) -> Result<Session> {
    let mut session_id = None;
    let mut model = "claude-sonnet-4".to_string();
    let mut tool_lookup: HashMap<String, (String, Option<String>, Option<String>)> = HashMap::new();
    let mut active_blocks: Vec<ContextBlock> = Vec::new();
    let mut turns: Vec<Turn> = Vec::new();
    let mut last_message_id: Option<String> = None;
    let mut prompt_lens: Vec<usize> = Vec::new();
    let mut peak_input: usize = 0;
    // Subagent transcripts consist of nothing but sidechain records.
    let own_chain = !trimmed.lines().any(is_main_chain_message);

    let (mut custom_title, mut ai_title) = (None, None);
    let (mut first_prompt, mut first_command) = (None, None);

    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(rec) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let text_of = |key: &str| rec.get(key).and_then(Value::as_str);
        let flag = |key: &str| rec.get(key).and_then(Value::as_bool) == Some(true);

        if session_id.is_none() {
            session_id = text_of("sessionId").map(ToString::to_string);
        }
        let rec_type = text_of("type").unwrap_or("");
        let subtype = text_of("subtype").unwrap_or("");
        match rec_type {
            "custom-title" => custom_title = text_of("customTitle").map(ToString::to_string),
            "ai-title" => ai_title = text_of("aiTitle").map(ToString::to_string),
            _ => {}
        }
        // Everything else is bookkeeping. Some of it (`api-request-blob`) repeats messages that
        // are already in the transcript.
        if !matches!(rec_type, "user" | "assistant" | "system" | "summary" | "")
            || (flag("isSidechain") && !own_chain)
        {
            continue;
        }

        // A compaction replaces the whole conversation. It is logged twice: as a boundary and
        // as the summary itself.
        if flag("isCompactSummary") || rec_type == "summary" || subtype == "compact_boundary" {
            let summary = text_of("summary")
                .map(ToString::to_string)
                .or_else(|| rec.get("message").map(message_text))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Conversation compacted".to_string());
            active_blocks.clear();
            let mut b = ContextBlock::new(
                BlockCategory::System,
                "system",
                format!("compaction summary: {}", truncate_str(&summary, 44)),
                summary.clone(),
                count_tokens(&summary, &model),
            );
            b.source_group = Some("compaction".to_string());
            active_blocks.push(b);
            continue;
        }

        if rec_type == "system" {
            // Other subtypes are notes to the user: durations, hook results, away summaries.
            if matches!(subtype, "" | "local_command")
                && let Some(content) = text_of("content").filter(|c| !c.trim().is_empty())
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
            continue;
        }

        let Some(msg) = rec.get("message") else {
            continue;
        };
        let is_assistant =
            rec_type == "assistant" || msg.get("role").and_then(Value::as_str) == Some("assistant");
        // Written by Claude Code itself, e.g. after an error; no model was involved.
        let synthetic = msg.get("model").and_then(Value::as_str) == Some("<synthetic>");
        if !synthetic && let Some(m) = msg.get("model").and_then(Value::as_str) {
            model = m.to_string();
        }
        let role = match (is_assistant, flag("isMeta")) {
            (true, _) => "assistant",
            (false, true) => "system",
            (false, false) => "user",
        };
        if role == "user" && first_prompt.is_none() {
            let texts = message_texts(msg);
            first_prompt = texts.iter().find_map(|t| clean_prompt(t));
            if first_command.is_none() {
                first_command = texts.iter().find_map(|t| command_line(t));
            }
        }

        let mut msg_blocks = Vec::new();
        extract_anthropic_message_blocks(msg, role, &model, &mut tool_lookup, &mut msg_blocks);
        if !is_assistant || synthetic {
            active_blocks.extend(msg_blocks);
            continue;
        }

        let usage = parse_anthropic_usage(msg.get("usage"));
        let message_id = msg.get("id").and_then(Value::as_str).map(str::to_string);
        // One response is written as several lines, one per content part.
        if message_id.is_some()
            && message_id == last_message_id
            && let Some(turn) = turns.last_mut()
        {
            turn.blocks.extend(msg_blocks.iter().cloned());
            if usage.is_some() {
                turn.usage = usage;
            }
            active_blocks.extend(msg_blocks);
            continue;
        }
        last_message_id = message_id;

        peak_input = peak_input.max(usage.as_ref().map_or(0, |u| u.input_tokens));
        prompt_lens.push(active_blocks.len());
        let mut turn = Turn::new(turns.len() + 1);
        turn.blocks.extend(active_blocks.iter().cloned());
        turn.blocks.extend(msg_blocks.iter().cloned());
        turn.timestamp = rec
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339);
        turn.model = Some(model.clone());
        turn.usage = usage;
        turns.push(turn);
        active_blocks.extend(msg_blocks);
    }

    if turns.is_empty() {
        if active_blocks.is_empty() {
            bail!("no Claude Code conversation messages found in JSONL");
        }
        let mut turn = Turn::new(1);
        turn.model = Some(model.clone());
        prompt_lens.push(active_blocks.len());
        turn.blocks = active_blocks;
        turns.push(turn);
    }
    add_gap_blocks(&mut turns, &prompt_lens, &GAPS);

    let title = custom_title
        .or(ai_title)
        .or(first_prompt)
        .or(first_command)
        .map(|t| collapse(&t, TITLE_CHARS))
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| fallback_name.to_string());
    let mut context_limit = model_context_limit(&model);
    if peak_input > context_limit {
        // Some older models have an optional 1M window, which only shows by its use.
        context_limit = peak_input.max(1_000_000);
    }

    Ok(Session {
        id: session_id.unwrap_or_else(|| fallback_name.to_string()),
        title,
        source: SourceKind::ClaudeCode,
        source_path: None,
        context_limit,
        model,
        turns,
    })
}

/// Cheap test on the raw line; keys are written without spaces.
fn is_main_chain_message(line: &str) -> bool {
    line.contains(r#""type":"assistant""#) && !line.contains(r#""isSidechain":true"#)
}

fn message_texts(msg: &Value) -> Vec<&str> {
    match msg.get("content") {
        Some(Value::String(s)) => vec![s],
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect(),
        _ => Vec::new(),
    }
}

fn message_text(msg: &Value) -> String {
    message_texts(msg).join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::finalize_session;
    use serde_json::json;

    fn parse(lines: &[Value]) -> Session {
        let text: Vec<String> = lines.iter().map(Value::to_string).collect();
        let mut session = parse_claude_code_jsonl(&text.join("\n"), "file").unwrap();
        finalize_session(&mut session);
        session
    }

    fn user(content: Value) -> Value {
        json!({"type": "user", "isSidechain": false,
            "message": {"role": "user", "content": content}})
    }

    fn assistant(id: &str, part: Value, input: u64) -> Value {
        json!({"type": "assistant", "isSidechain": false,
            "message": {"id": id, "role": "assistant", "model": "claude-opus-5-6",
                "content": [part],
                "usage": {"input_tokens": 2, "cache_read_input_tokens": input - 2,
                    "output_tokens": 50}}})
    }

    fn text(s: &str) -> Value {
        json!({"type": "text", "text": s})
    }

    #[test]
    fn context_matches_what_the_api_reported() {
        let long = "word ".repeat(20_000);
        let base64 = "iVBORw0KGgo".repeat(40_000);
        let image = json!([{"type": "tool_result", "tool_use_id": "t", "content":
            [{"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": base64}}]}]);
        let mut sidechain = user(json!(long));
        sidechain["isSidechain"] = json!(true);
        let session = parse(&[
            user(json!("hello")),
            // The request log repeats messages.
            json!({"type": "api-request-blob", "hash": "x",
                "message": {"role": "user", "content": [{"type": "text", "text": long}]}}),
            json!({"type": "system", "subtype": "away_summary", "content": long}),
            sidechain,
            // One response in three lines.
            assistant("m1", json!({"type": "thinking", "thinking": ""}), 20_000),
            assistant("m1", text("I will look"), 20_000),
            assistant(
                "m1",
                json!({"type": "tool_use", "id": "t", "name": "Read", "input": {}}),
                20_000,
            ),
            user(image),
            assistant("m2", text("nice"), 30_000),
            json!({"type": "system", "subtype": "compact_boundary", "content": "Conversation compacted"}),
            json!({"type": "user", "isCompactSummary": true,
                "message": {"role": "user", "content": "what happened"}}),
            assistant("m3", text("go on"), 12_000),
        ]);
        let totals: Vec<usize> = session.turns.iter().map(|t| t.total_tokens).collect();
        assert_eq!(totals.len(), 3, "one turn per response");
        for (total, reported) in totals.iter().zip([20_000, 30_000, 12_000]) {
            assert!(total.abs_diff(reported) < 100, "{total} vs {reported}");
        }
        assert!(session.turns.iter().all(|t| !t.approximate));
        assert_eq!(
            session.turns[0]
                .blocks
                .iter()
                .filter(|b| b.role == "assistant")
                .count(),
            3
        );
        let result = session.turns[1]
            .blocks
            .iter()
            .find(|b| b.tool_name.is_some() && b.role == "tool");
        assert_eq!(result.unwrap().content, "[image: image/png]");
        let kept: Vec<&str> = session.turns[2]
            .blocks
            .iter()
            .map(|b| &*b.content)
            .collect();
        assert!(kept.contains(&"what happened") && !kept.contains(&"hello"));
        assert_eq!(
            session.turns[2]
                .blocks
                .iter()
                .filter(|b| b.source_group.as_deref() == Some("compaction"))
                .count(),
            1
        );
    }

    #[test]
    fn an_oversized_reconstruction_is_scaled_to_the_reported_size() {
        let long = "word ".repeat(50_000);
        let mut session = parse(&[user(json!(long)), assistant("m1", text("ok"), 10_000)]);
        let turn = &session.turns[0];
        assert!(turn.approximate);
        assert!(
            turn.total_tokens.abs_diff(10_050) < 5,
            "{}",
            turn.total_tokens
        );
        finalize_session(&mut session);
        assert!(
            session.turns[0].total_tokens.abs_diff(10_050) < 5,
            "scaled once"
        );
    }

    #[test]
    fn titles_are_what_the_lists_show() {
        let command = "<command-name>/goal</command-name><command-args>ship it</command-args>";
        let mut lines = vec![user(json!(command)), assistant("m1", text("ok"), 5_000)];
        assert_eq!(parse(&lines).title, "/goal ship it");
        lines.push(user(json!("<system-reminder>x</system-reminder>Fix\n it")));
        assert_eq!(parse(&lines).title, "Fix it");
        lines.push(json!({"type": "ai-title", "aiTitle": "Shipping"}));
        assert_eq!(parse(&lines).title, "Shipping");
        lines.push(json!({"type": "custom-title", "customTitle": "Mine"}));
        lines.push(json!({"type": "ai-title", "aiTitle": "Other"}));
        assert_eq!(parse(&lines).title, "Mine");
    }
}
