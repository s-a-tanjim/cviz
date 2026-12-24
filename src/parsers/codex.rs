use crate::model::{
    BlockCategory, ContextBlock, Session, SourceKind, TokenUsage, Turn, truncate_str,
};
use crate::parsers::gaps::{Gaps, add_gap_blocks};
use crate::parsers::openai::parse_responses_item;
use crate::parsers::{infer_title_from_blocks, parse_rfc3339};
use crate::tokenizer::{count_tokens, model_context_limit};
use anyhow::{Result, bail};
use serde_json::Value;
use std::collections::HashMap;

const GAPS: Gaps = Gaps {
    fixed_label: "fixed part of the prompt (inferred from API usage)",
    fixed_text: "Codex rollouts do not record everything that is sent with each request.\n\
         Token count inferred from the smallest gap between API-reported input_tokens and the recorded items.\n\
         Tip: run `cviz proxy --tui` with OPENAI_BASE_URL to inspect the real request.",
    rest_text: "The API counted these tokens on top of the items in the rollout.\n\
         They are encrypted reasoning and compaction summaries, images, and estimation error.\n\
         Tip: run `cviz proxy --tui` with OPENAI_BASE_URL to inspect the real request.",
};

/// The conversation as far as the rollout has been read.
#[derive(Default)]
struct Rollout {
    model: String,
    tools: HashMap<String, (String, Option<String>, Option<String>)>,
    /// What the next request sends.
    active: Vec<ContextBlock>,
    turns: Vec<Turn>,
    /// Per turn, how many of its blocks were sent rather than received.
    prompt_lens: Vec<usize>,
    /// While a response is coming in: where in `active` it began.
    response_start: Option<usize>,
}

/// Parse an OpenAI Codex CLI rollout JSONL (`~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl`).
///
/// Every response becomes a turn. Its items are followed by its usage: in a
/// `token_usage_record`, or in versions without those in a `token_count` event, which may also
/// come later and repeat.
pub fn parse_codex_jsonl(trimmed: &str, fallback_name: &str) -> Result<Session> {
    let mut session_id = None;
    let mut window = None;
    let mut base_instructions = None;
    let mut counted_total = None;
    let has_records = trimmed.contains(r#""type":"token_usage_record""#);
    let mut rollout = Rollout {
        model: "gpt-5-codex".to_string(),
        ..Rollout::default()
    };

    for line in trimmed.lines() {
        let Ok(rec) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let payload = rec.get("payload").unwrap_or(&rec);
        let text_of = |key: &str| payload.get(key).and_then(Value::as_str);
        let kind = text_of("type").unwrap_or("");

        match rec.get("type").and_then(Value::as_str).unwrap_or("") {
            // A forked thread repeats its parent's meta after its own.
            "session_meta" if session_id.is_none() => {
                session_id = text_of("id").map(str::to_string);
                if let Some(m) = text_of("model") {
                    rollout.model = m.to_string();
                }
                base_instructions = text_of("instructions")
                    .or_else(|| payload.pointer("/base_instructions/text")?.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_string);
            }
            "turn_context" => {
                if let Some(m) = text_of("model") {
                    rollout.model = m.to_string();
                }
            }
            "response_item" => {
                if let Some(text) = base_instructions.take_if(|_| is_output(payload)) {
                    rollout.add_base_instructions(&text);
                }
                if is_base_instructions(payload) {
                    base_instructions = None; // recorded as sent, which may differ slightly
                }
                let at = rec.get("timestamp").and_then(Value::as_str);
                rollout.item(payload, at);
            }
            "compacted" => rollout.compact(payload),
            "token_usage_record" => rollout.usage(parse_usage(payload.get("usage"))),
            "event_msg" if kind == "token_count" => {
                let info = |key: &str| payload.get("info")?.get(key);
                window = info("model_context_window")
                    .and_then(Value::as_u64)
                    .or(window);
                if has_records {
                    continue;
                }
                // Events repeat; the running total tells whether there was a request.
                let total = info("total_token_usage").cloned();
                if total.is_some() && total == counted_total {
                    continue;
                }
                let usage = info("last_token_usage").or(payload.get("usage"));
                rollout.usage(parse_usage(usage.or(total.as_ref())));
                counted_total = total;
            }
            // Versions that log a `compacted` record as well announce it here afterwards.
            "event_msg" if kind == "context_compacted" && !rollout.just_compacted() => {
                rollout.compact(payload);
            }
            _ => {}
        }
    }

    let Rollout {
        model,
        active,
        mut turns,
        mut prompt_lens,
        ..
    } = rollout;
    if turns.is_empty() {
        if active.is_empty() {
            bail!("no Codex CLI events found in JSONL");
        }
        let mut turn = Turn::new(1);
        turn.model = Some(model.clone());
        prompt_lens.push(active.len());
        turn.blocks = active;
        turns.push(turn);
    }
    let title = infer_title_from_blocks(&turns[0].blocks, fallback_name);
    let peak = turns.iter().flat_map(|t| &t.usage).map(|u| u.input_tokens);
    let peak = peak.max().unwrap_or(0);
    add_gap_blocks(&mut turns, &prompt_lens, &GAPS);

    Ok(Session {
        id: session_id.unwrap_or_else(|| fallback_name.to_string()),
        title,
        source: SourceKind::Codex,
        source_path: None,
        context_limit: window
            .filter(|w| *w > 0)
            .map_or_else(|| model_context_limit(&model), |w| w as usize)
            .max(peak),
        model,
        turns,
    })
}

/// Whether an item was produced by the model.
fn is_output(item: &Value) -> bool {
    match item.get("type").and_then(Value::as_str).unwrap_or("") {
        "message" => item.get("role").and_then(Value::as_str) == Some("assistant"),
        "reasoning" => true,
        other => other.ends_with("_call"),
    }
}

fn is_base_instructions(item: &Value) -> bool {
    item.pointer("/internal_chat_message_metadata_passthrough/content_item_kinds")
        .and_then(Value::as_array)
        .is_some_and(|kinds| kinds.iter().any(|k| k == "model.base_instructions"))
}

/// Reasoning that is only there in encrypted form. Its size is in the usage.
fn is_sealed(b: &ContextBlock) -> bool {
    b.category == BlockCategory::Thinking && b.content.starts_with("[encrypted")
}

impl Rollout {
    fn item(&mut self, item: &Value, timestamp: Option<&str>) {
        let mut blocks = self.parse(item);
        if blocks.is_empty() {
            return;
        }
        if !is_output(item) {
            // The results of parallel calls arrive while others are still being made, but
            // anything else means that the response is over, e.g. because it was interrupted.
            if item.get("type").and_then(Value::as_str) == Some("message") {
                self.response_start = None;
            }
            self.active.append(&mut blocks);
            return;
        }
        if self.response_start.is_none() {
            self.response_start = Some(self.active.len());
            let mut turn = Turn::new(self.turns.len() + 1);
            turn.timestamp = timestamp.and_then(parse_rfc3339);
            turn.model = Some(self.model.clone());
            turn.blocks = self.active.clone();
            self.prompt_lens.push(self.active.len());
            self.turns.push(turn);
        }
        if let Some(turn) = self.turns.last_mut() {
            turn.blocks.extend(blocks.iter().cloned());
        }
        self.active.append(&mut blocks);
    }

    /// End the response that is coming in, if any. Usage without one is a compaction's.
    fn usage(&mut self, usage: Option<TokenUsage>) {
        let Some(usage) = usage else {
            return;
        };
        let Some(start) = self.response_start.take() else {
            return;
        };
        let Some(turn) = self.turns.last_mut() else {
            return;
        };
        let prompt_len = self.prompt_lens.last().copied().unwrap_or(0);
        for blocks in [&mut turn.blocks[prompt_len..], &mut self.active[start..]] {
            let sealed = blocks.iter().filter(|b| is_sealed(b)).count();
            for b in blocks.iter_mut().filter(|b| is_sealed(b)) {
                b.tokens = (usage.reasoning_tokens / sealed).max(1);
            }
        }
        turn.usage = Some(usage);
    }

    /// Continue with what the compaction left of the conversation.
    fn compact(&mut self, record: &Value) {
        self.response_start = None;
        let history = record.get("replacement_history").and_then(Value::as_array);
        let mut kept: Vec<ContextBlock> = match history {
            Some(items) => items.iter().flat_map(|item| self.parse(item)).collect(),
            // Older versions only log the summary.
            None => {
                let mut blocks = std::mem::take(&mut self.active);
                blocks.retain(|b| {
                    matches!(b.category, BlockCategory::System | BlockCategory::ToolDefs)
                        && b.source_group.as_deref() != Some("compaction")
                });
                blocks
            }
        };
        if !kept.iter().any(is_summary) {
            let text = ["message", "summary"]
                .iter()
                .find_map(|k| record.get(k)?.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("Codex context compacted");
            kept.push(self.summary(text, None));
        } else if let Some(tokens) = record
            .pointer("/latest_token_usage_record/usage/output_tokens")
            .and_then(Value::as_u64)
        {
            // The summary is what that request put out.
            for b in kept.iter_mut().filter(|b| is_summary(b)) {
                b.tokens = tokens as usize;
            }
        }
        self.active = kept;
    }

    fn just_compacted(&self) -> bool {
        self.active.last().is_some_and(is_summary)
    }

    fn summary(&self, text: &str, tokens: Option<usize>) -> ContextBlock {
        let mut b = ContextBlock::new(
            BlockCategory::System,
            "system",
            format!("compaction: {}", truncate_str(text, 44)),
            text,
            tokens.unwrap_or_else(|| count_tokens(text, &self.model)),
        );
        b.source_group = Some("compaction".to_string());
        b
    }

    /// Unless they were recorded as a message too.
    fn add_base_instructions(&mut self, text: &str) {
        if self.active.iter().any(|b| *b.content == *text) {
            return;
        }
        let mut b = ContextBlock::new(
            BlockCategory::System,
            "system",
            "codex session instructions",
            text,
            count_tokens(text, &self.model),
        );
        b.source_group = Some("system_prompt".to_string());
        self.active.insert(0, b);
    }

    fn parse(&mut self, item: &Value) -> Vec<ContextBlock> {
        let mut out = Vec::new();
        match item.get("type").and_then(Value::as_str).unwrap_or("") {
            "additional_tools" => {
                for tool in item
                    .get("tools")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    match tool.get("tools").and_then(Value::as_array) {
                        Some(tools) => {
                            let group = tool.get("name").and_then(Value::as_str);
                            out.extend(tools.iter().map(|t| self.schema(t, group)));
                        }
                        None => out.push(self.schema(tool, None)),
                    }
                }
            }
            "compaction" | "compaction_summary" => {
                let size = item.get("encrypted_content").and_then(Value::as_str);
                let size = size.map_or(0, str::len);
                out.push(self.summary(&format!("[encrypted summary, {size} bytes]"), Some(0)));
            }
            // Settings, not content.
            "configuration_update" => {}
            _ => parse_responses_item(item, &self.model, &mut self.tools, &mut out),
        }
        out
    }

    fn schema(&self, tool: &Value, group: Option<&str>) -> ContextBlock {
        let name = tool.get("name").and_then(Value::as_str).unwrap_or("tool");
        let text = serde_json::to_string_pretty(tool).unwrap_or_default();
        // The model sees the definition itself, not our indentation.
        let tokens = count_tokens(&tool.to_string(), &self.model);
        let mut b = ContextBlock::new(
            BlockCategory::ToolDefs,
            "schema",
            format!("schema: {name}"),
            text,
            tokens,
        );
        b.source_group = Some(match group {
            Some(g) if g != "functions" => g.replacen("mcp__", "mcp:", 1),
            _ => "builtin".to_string(),
        });
        b.tool_name = Some(name.to_string());
        b
    }
}

fn is_summary(b: &ContextBlock) -> bool {
    b.source_group.as_deref() == Some("compaction")
}

fn parse_usage(v: Option<&Value>) -> Option<TokenUsage> {
    let u = v?;
    let get = |key: &str| u.get(key).and_then(Value::as_u64).unwrap_or(0) as usize;
    let usage = TokenUsage {
        input_tokens: get("input_tokens"),
        output_tokens: get("output_tokens"),
        cache_read_tokens: get("cached_input_tokens"),
        cache_write_tokens: get("cache_write_input_tokens"),
        reasoning_tokens: get("reasoning_output_tokens"),
    };
    (usage.input_tokens + usage.output_tokens > 0).then_some(usage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::finalize_session;
    use serde_json::json;

    fn item(payload: Value) -> Value {
        json!({"timestamp": "2026-12-01T10:00:00Z", "type": "response_item", "payload": payload})
    }

    fn said(role: &str, text: &str) -> Value {
        item(json!({"type": "message", "role": role,
            "content": [{"type": "input_text", "text": text}]}))
    }

    fn call(id: &str) -> Value {
        item(json!({"type": "custom_tool_call", "call_id": id, "name": "exec", "input": "ls"}))
    }

    fn output(id: &str, output: Value) -> Value {
        item(json!({"type": "custom_tool_call_output", "call_id": id, "output": output}))
    }

    fn usage(input: u64, output: u64, reasoning: u64) -> Value {
        json!({"type": "token_usage_record", "payload": {"usage": {"input_tokens": input,
            "output_tokens": output, "reasoning_output_tokens": reasoning}}})
    }

    fn parse(lines: &[Value]) -> Session {
        let text: Vec<String> = lines.iter().map(Value::to_string).collect();
        let mut s = parse_codex_jsonl(&text.join("\n"), "fallback").unwrap();
        finalize_session(&mut s);
        s
    }

    #[test]
    fn a_request_is_one_turn_and_a_compaction_replaces_the_history() {
        let long = "many words of output ".repeat(4_000);
        let sealed = "A".repeat(80_000);
        let reasoning = json!({"type": "reasoning", "summary": [], "encrypted_content": sealed});
        let image = json!([{"type": "input_text", "text": "a picture"},
            {"type": "input_image", "image_url": format!("data:image/png;base64,{sealed}")}]);
        let counted = json!({"type": "event_msg", "payload": {"type": "token_count", "info": {
            "last_token_usage": {"input_tokens": 20_000, "output_tokens": 500},
            "model_context_window": 258_400}}});
        let s = parse(&[
            json!({"type": "session_meta", "payload": {"id": "mine", "cwd": "/w",
                "base_instructions": {"text": "Be accurate"}}}),
            said("user", "hello"),
            item(reasoning),
            call("a"),
            call("b"),
            usage(20_000, 500, 400),
            output("a", json!(long)),
            output("b", image),
            counted,
            said("assistant", "done"),
            usage(40_500, 20, 0),
            // The compaction's own request has no response in the rollout.
            usage(41_000, 3_000, 0),
            json!({"type": "compacted", "payload": {"message": "", "replacement_history": [
                    {"type": "message", "role": "user",
                        "content": [{"type": "input_text", "text": "hello"}]},
                    {"type": "compaction", "encrypted_content": sealed}],
                "latest_token_usage_record": {"usage": {"input_tokens": 41_000,
                    "output_tokens": 3_000}}}}),
            said("user", "go on"),
            // Interrupted, so it has no usage.
            said("assistant", "going"),
            said("user", "continue"),
            said("assistant", "gone"),
            usage(23_100, 10, 0),
        ]);
        assert_eq!((s.id.as_str(), s.context_limit), ("mine", 258_400));
        let totals: Vec<usize> = s.turns.iter().map(|t| t.total_tokens).collect();
        assert_eq!(s.turns.len(), 4, "{totals:?}");
        for (turn, reported) in s.turns.iter().zip([20_500, 40_520, 23_110, 23_110]) {
            let off = turn.total_tokens.abs_diff(reported);
            assert!(off < 700, "turn {}: {totals:?}", turn.index);
            assert!(!turn.approximate);
        }
        let compacted = s.turns.iter().filter(|t| t.compaction.is_some());
        assert_eq!(compacted.map(|t| t.index).collect::<Vec<_>>(), [3]);

        let has = |turn: usize, text: &str| {
            let blocks = &s.turns[turn - 1].blocks;
            blocks.iter().any(|b| b.content.contains(text))
        };
        assert!(has(2, "many words") && !has(3, "many words"));
        assert!(!has(2, "AAAA"), "encoded data is not context");
        let thinking = (s.turns[0].blocks.iter()).find(|b| b.category == BlockCategory::Thinking);
        assert_eq!(thinking.unwrap().tokens, 400);
    }

    #[test]
    fn older_rollouts_are_measured_by_their_token_counts() {
        let count = |input: u64, total: u64| {
            json!({"type": "event_msg", "payload": {"type": "token_count", "info": {
                "total_token_usage": {"input_tokens": total},
                "last_token_usage": {"input_tokens": input, "output_tokens": 5}}}})
        };
        let s = parse(&[
            said("user", "one"),
            call("a"),
            output("a", json!("fine")),
            count(9_000, 9_000),
            count(9_000, 9_000),
            said("assistant", "two"),
            count(9_100, 18_100),
            json!({"type": "event_msg", "payload": {"type": "context_compacted"}}),
            said("user", "three"),
            said("assistant", "four"),
            count(8_900, 27_000),
        ]);
        let usage: Vec<_> = s.turns.iter().flat_map(|t| &t.usage).collect();
        let inputs: Vec<usize> = usage.iter().map(|u| u.input_tokens).collect();
        assert_eq!(inputs, [9_000, 9_100, 8_900]);
        assert_eq!(s.turns.len(), 3);
        assert!(s.turns[2].compaction.is_some());
        assert!(s.turns[2].blocks.iter().all(|b| *b.content != *"one"));
    }
}
