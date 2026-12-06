use crate::model::{
    BlockCategory, ContextBlock, ProxyCaptureRecord, Session, SourceKind, Turn, truncate_str,
};
use crate::parsers::{
    classify_tool_group, extract_file_path, infer_title_from_blocks, parse_api_request_value,
    value_to_text,
};
use crate::tokenizer::{count_tokens, model_context_limit};
use anyhow::{Result, bail};
use serde_json::Value;

/// Parse a `cviz proxy` JSONL capture file into a multi-turn `Session`.
pub fn parse_proxy_capture_jsonl(trimmed: &str, fallback_name: &str) -> Result<Session> {
    let mut turns = Vec::new();
    let mut model = "unknown".to_string();
    let mut title = fallback_name.to_string();

    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(rec) = serde_json::from_str::<ProxyCaptureRecord>(line) else {
            continue;
        };
        if let Ok(mut parsed) =
            parse_api_request_value(&rec.request, Some(rec.provider.as_str()), fallback_name)
            && let Some(mut turn) = parsed.turns.pop()
        {
            turn.index = turns.len() + 1;
            turn.timestamp = Some(rec.timestamp);
            if rec.usage.is_some() {
                turn.usage = rec.usage;
            }
            if let Some(ref m) = turn.model {
                model = m.clone();
            }
            if turns.is_empty() {
                title = parsed.title;
            }
            turns.push(turn);
        }
    }

    if turns.is_empty() {
        bail!("no valid proxy capture records found");
    }

    Ok(Session {
        id: format!("proxy-{fallback_name}"),
        title,
        source: SourceKind::ProxyCapture,
        source_path: None,
        context_limit: model_context_limit(&model),
        model,
        turns,
    })
}

/// Parse OpenCode session exports, already-serialized `Session` JSON, or generic JSON/JSONL logs.
pub fn parse_opencode_or_generic(trimmed: &str, fallback_name: &str) -> Result<Session> {
    // Single JSON document
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        // Check if this is our own exported Session JSON
        if val.get("turns").and_then(|t| t.as_array()).is_some()
            && val.get("context_limit").is_some()
            && let Ok(sess) = serde_json::from_value::<Session>(val.clone())
        {
            return Ok(sess);
        }
        return parse_generic_value(&val, fallback_name);
    }

    // Generic JSONL (each line is a message or a full turn request)
    let mut model = "unknown".to_string();
    let mut running_blocks = Vec::new();
    let mut turns = Vec::new();

    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };

        // If each line is a full API request with `messages` or `contents`, treat each line as a turn!
        if v.get("messages").and_then(|m| m.as_array()).is_some()
            || v.get("contents").and_then(|c| c.as_array()).is_some()
        {
            if let Ok(mut sub) = parse_api_request_value(&v, None, fallback_name)
                && let Some(mut t) = sub.turns.pop()
            {
                t.index = turns.len() + 1;
                if let Some(ref m) = t.model {
                    model = m.clone();
                }
                turns.push(t);
            }
            continue;
        }

        if let Some(m) = v.get("model").and_then(|x| x.as_str()) {
            model = m.to_string();
        }
        extract_generic_record(&v, &model, &mut running_blocks);
        let role = v.get("role").and_then(|r| r.as_str()).unwrap_or("");
        if role == "assistant" {
            let mut turn = Turn::new(turns.len() + 1);
            turn.model = Some(model.clone());
            turn.blocks = running_blocks.clone();
            turns.push(turn);
        }
    }

    if turns.is_empty() {
        if running_blocks.is_empty() {
            bail!("unable to parse input as JSON/JSONL agent context");
        }
        let mut turn = Turn::new(1);
        turn.model = Some(model.clone());
        turn.blocks = running_blocks;
        turns.push(turn);
    }

    let title = turns
        .first()
        .map(|t| infer_title_from_blocks(&t.blocks, fallback_name))
        .unwrap_or_else(|| fallback_name.to_string());

    Ok(Session {
        id: format!("generic-{fallback_name}"),
        title,
        source: SourceKind::GenericJson,
        source_path: None,
        context_limit: model_context_limit(&model),
        model,
        turns,
    })
}

pub fn parse_generic_value(val: &Value, fallback_name: &str) -> Result<Session> {
    let model = val
        .get("model")
        .or_else(|| val.pointer("/model/modelID"))
        .and_then(|m| m.as_str())
        .unwrap_or("unknown")
        .to_string();

    let is_opencode = val.get("parts").is_some()
        || val.pointer("/info/sessionID").is_some()
        || val
            .get("messages")
            .and_then(|m| m.as_array())
            .is_some_and(|arr| arr.iter().any(|x| x.get("parts").is_some()));

    let mut blocks = Vec::new();
    let mut turns = Vec::new();

    if let Some(arr) = val.as_array() {
        for item in arr {
            extract_generic_record(item, &model, &mut blocks);
        }
    } else if let Some(msgs) = val.get("messages").and_then(|m| m.as_array()) {
        for msg in msgs {
            extract_generic_record(msg, &model, &mut blocks);
            let role = msg
                .get("role")
                .or_else(|| msg.pointer("/info/role"))
                .and_then(|r| r.as_str())
                .unwrap_or("");
            if role == "assistant" && is_opencode {
                let mut turn = Turn::new(turns.len() + 1);
                turn.model = Some(model.clone());
                turn.blocks = blocks.clone();
                turns.push(turn);
            }
        }
    } else {
        extract_generic_record(val, &model, &mut blocks);
    }

    if turns.is_empty() {
        if blocks.is_empty() {
            let pretty = value_to_text(val);
            blocks.push(ContextBlock::new(
                BlockCategory::Other,
                "json",
                fallback_name,
                pretty.clone(),
                count_tokens(&pretty, &model),
            ));
        }
        let mut turn = Turn::new(1);
        turn.model = Some(model.clone());
        turn.blocks = blocks;
        turns.push(turn);
    }

    let title = val
        .get("title")
        .and_then(|t| t.as_str())
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            turns
                .first()
                .map(|t| infer_title_from_blocks(&t.blocks, fallback_name))
                .unwrap_or_else(|| fallback_name.to_string())
        });

    Ok(Session {
        id: val
            .get("id")
            .and_then(|i| i.as_str())
            .unwrap_or(fallback_name)
            .to_string(),
        title,
        source: if is_opencode {
            SourceKind::OpenCode
        } else {
            SourceKind::GenericJson
        },
        source_path: None,
        context_limit: model_context_limit(&model),
        model,
        turns,
    })
}

fn extract_generic_record(v: &Value, model: &str, out: &mut Vec<ContextBlock>) {
    let role = v
        .get("role")
        .or_else(|| v.pointer("/info/role"))
        .and_then(|r| r.as_str())
        .unwrap_or("user");

    // OpenCode parts array
    if let Some(parts) = v.get("parts").and_then(|p| p.as_array()) {
        for part in parts {
            let ptype = part.get("type").and_then(|t| t.as_str()).unwrap_or("text");
            match ptype {
                "text" => {
                    let text = part.get("text").and_then(|t| t.as_str()).unwrap_or("");
                    if !text.trim().is_empty() {
                        let cat = match role {
                            "system" => BlockCategory::System,
                            "assistant" => BlockCategory::Assistant,
                            _ => BlockCategory::User,
                        };
                        let mut b = ContextBlock::new(
                            cat,
                            role,
                            format!("{role}: {}", truncate_str(text.trim(), 52)),
                            text.to_string(),
                            count_tokens(text, model),
                        );
                        b.source_group = Some("conversation".to_string());
                        out.push(b);
                    }
                }
                "reasoning" => {
                    let text = part
                        .get("text")
                        .or_else(|| part.get("reasoning"))
                        .and_then(|t| t.as_str())
                        .unwrap_or("");
                    if !text.trim().is_empty() {
                        let mut b = ContextBlock::new(
                            BlockCategory::Thinking,
                            "assistant",
                            format!("thinking: {}", truncate_str(text.trim(), 48)),
                            text.to_string(),
                            count_tokens(text, model),
                        );
                        b.source_group = Some("reasoning".to_string());
                        out.push(b);
                    }
                }
                "tool" | "tool-invocation" => {
                    let name = part
                        .get("tool")
                        .or_else(|| part.get("toolName"))
                        .and_then(|n| n.as_str())
                        .unwrap_or("tool");
                    let args = part
                        .pointer("/state/input")
                        .or_else(|| part.get("args"))
                        .unwrap_or(&Value::Null);
                    let file_path = extract_file_path(args);
                    let args_text = value_to_text(args);
                    let mut call_b = ContextBlock::new(
                        BlockCategory::ToolCall,
                        "assistant",
                        format!("call: {name}"),
                        args_text.clone(),
                        count_tokens(&args_text, model) + 6,
                    );
                    call_b.source_group = Some(classify_tool_group(name));
                    call_b.tool_name = Some(name.to_string());
                    call_b.file_path = file_path.clone();
                    out.push(call_b);

                    if let Some(output) =
                        part.pointer("/state/output").or_else(|| part.get("result"))
                    {
                        let res_text = value_to_text(output);
                        let mut res_b = ContextBlock::new(
                            BlockCategory::ToolResult,
                            "tool",
                            format!("{name}: {}", truncate_str(&res_text, 40)),
                            res_text.clone(),
                            count_tokens(&res_text, model).max(1),
                        );
                        res_b.source_group = Some(classify_tool_group(name));
                        res_b.tool_name = Some(name.to_string());
                        res_b.file_path = file_path;
                        out.push(res_b);
                    }
                }
                _ => {
                    let body = value_to_text(part);
                    if !body.trim().is_empty() {
                        out.push(ContextBlock::new(
                            BlockCategory::Other,
                            role,
                            format!("{ptype}: {}", truncate_str(&body, 40)),
                            body.clone(),
                            count_tokens(&body, model),
                        ));
                    }
                }
            }
        }
        return;
    }

    if let Some(content) = v
        .get("content")
        .or_else(|| v.get("text"))
        .or_else(|| v.get("prompt"))
    {
        let text = value_to_text(content);
        if !text.trim().is_empty() {
            let cat = match role {
                "system" | "developer" => BlockCategory::System,
                "assistant" | "model" => BlockCategory::Assistant,
                "tool" => BlockCategory::ToolResult,
                _ => BlockCategory::User,
            };
            let mut b = ContextBlock::new(
                cat,
                role,
                format!("{role}: {}", truncate_str(text.trim(), 52)),
                text.clone(),
                count_tokens(&text, model),
            );
            b.source_group = Some(cat.key().to_string());
            out.push(b);
        }
    }
}
