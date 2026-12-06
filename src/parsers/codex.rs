use crate::model::{
    BlockCategory, ContextBlock, Session, SourceKind, TokenUsage, Turn, truncate_str,
};
use crate::parsers::openai::parse_responses_item;
use crate::parsers::{infer_title_from_blocks, parse_rfc3339};
use crate::tokenizer::{count_tokens, model_context_limit};
use anyhow::{Result, bail};
use serde_json::Value;
use std::collections::HashMap;

/// Parse an OpenAI Codex CLI rollout JSONL (`~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl`).
pub fn parse_codex_jsonl(trimmed: &str, fallback_name: &str) -> Result<Session> {
    let mut session_id = fallback_name.to_string();
    let mut model = "gpt-5-codex".to_string();
    let mut tool_lookup: HashMap<String, (String, Option<String>, Option<String>)> = HashMap::new();
    let mut active_blocks: Vec<ContextBlock> = Vec::new();
    let mut turns: Vec<Turn> = Vec::new();
    let mut pending_usage: Option<TokenUsage> = None;

    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(rec) = serde_json::from_str::<Value>(line) else {
            continue;
        };

        let rec_type = rec.get("type").and_then(|t| t.as_str()).unwrap_or("");
        let ts = rec
            .get("timestamp")
            .and_then(|t| t.as_str())
            .and_then(parse_rfc3339);
        let payload = rec.get("payload").unwrap_or(&rec);

        match rec_type {
            "session_meta" => {
                if let Some(id) = payload.get("id").and_then(|x| x.as_str()) {
                    session_id = id.to_string();
                }
                if let Some(m) = payload
                    .get("model")
                    .or_else(|| payload.get("model_provider"))
                    .and_then(|x| x.as_str())
                {
                    model = m.to_string();
                }
                if let Some(instr) = payload.get("instructions").and_then(|x| x.as_str())
                    && !instr.trim().is_empty()
                {
                    let mut b = ContextBlock::new(
                        BlockCategory::System,
                        "system",
                        "codex session instructions",
                        instr.to_string(),
                        count_tokens(instr, &model),
                    );
                    b.source_group = Some("system_prompt".to_string());
                    active_blocks.push(b);
                }
            }
            "turn_context" => {
                if let Some(m) = payload.get("model").and_then(|x| x.as_str()) {
                    model = m.to_string();
                }
            }
            "response_item" => {
                let before = active_blocks.len();
                parse_responses_item(payload, &model, &mut tool_lookup, &mut active_blocks);
                let item_type = payload.get("type").and_then(|t| t.as_str()).unwrap_or("");
                let role = payload.get("role").and_then(|r| r.as_str()).unwrap_or("");

                // Emit a turn snapshot whenever the assistant produces an answer or tool call
                if active_blocks.len() > before
                    && (item_type == "function_call"
                        || item_type == "custom_tool_call"
                        || (item_type == "message" && role == "assistant"))
                {
                    let mut turn = Turn::new(turns.len() + 1);
                    turn.timestamp = ts;
                    turn.model = Some(model.clone());
                    turn.blocks = active_blocks.clone();
                    turn.usage = pending_usage.take();
                    turns.push(turn);
                }
            }
            "event_msg" => {
                let ev_type = payload.get("type").and_then(|t| t.as_str()).unwrap_or("");
                match ev_type {
                    "token_count" => {
                        let info = payload
                            .pointer("/info/last_token_usage")
                            .or_else(|| payload.pointer("/info/total_token_usage"))
                            .or_else(|| payload.get("usage"));
                        if let Some(u) = parse_codex_token_count(info) {
                            if let Some(last_turn) = turns.last_mut()
                                && last_turn.usage.is_none()
                            {
                                last_turn.usage = Some(u);
                            } else {
                                pending_usage = Some(u);
                            }
                        }
                    }
                    "context_compacted" => {
                        let summary = payload
                            .get("summary")
                            .or_else(|| payload.get("message"))
                            .and_then(|s| s.as_str())
                            .unwrap_or("Codex context compacted");
                        active_blocks.retain(|b| b.category == BlockCategory::System);
                        let mut b = ContextBlock::new(
                            BlockCategory::System,
                            "system",
                            format!("compaction: {}", truncate_str(summary, 44)),
                            summary.to_string(),
                            count_tokens(summary, &model),
                        );
                        b.source_group = Some("compaction".to_string());
                        active_blocks.push(b);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    if turns.is_empty() {
        if active_blocks.is_empty() {
            bail!("no Codex CLI events found in JSONL");
        }
        let mut turn = Turn::new(1);
        turn.model = Some(model.clone());
        turn.blocks = active_blocks;
        turn.usage = pending_usage;
        turns.push(turn);
    }

    let title = turns
        .first()
        .map(|t| infer_title_from_blocks(&t.blocks, fallback_name))
        .unwrap_or_else(|| fallback_name.to_string());

    Ok(Session {
        id: session_id,
        title,
        source: SourceKind::Codex,
        source_path: None,
        context_limit: model_context_limit(&model),
        model,
        turns,
    })
}

fn parse_codex_token_count(v: Option<&Value>) -> Option<TokenUsage> {
    let u = v?;
    let input = u.get("input_tokens").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
    let cached = u
        .get("cached_input_tokens")
        .and_then(|x| x.as_u64())
        .unwrap_or(0) as usize;
    let output = u.get("output_tokens").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
    let reasoning = u
        .get("reasoning_output_tokens")
        .and_then(|x| x.as_u64())
        .unwrap_or(0) as usize;

    if input == 0 && output == 0 {
        return None;
    }

    Some(TokenUsage {
        input_tokens: input,
        output_tokens: output,
        cache_read_tokens: cached,
        cache_write_tokens: 0,
        reasoning_tokens: reasoning,
    })
}
