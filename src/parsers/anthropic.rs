use crate::model::{
    BlockCategory, ContextBlock, Session, SourceKind, TokenUsage, Turn, truncate_str,
};
use crate::parsers::{
    classify_tool_group, extract_command_preview, extract_file_path, infer_title_from_blocks,
    value_to_text,
};
use crate::tokenizer::{count_tokens, model_context_limit};
use anyhow::Result;
use serde_json::Value;
use std::collections::HashMap;

/// Parse an Anthropic Messages API request JSON (optionally wrapped as `{request, response}`).
pub fn parse_anthropic_json(root: &Value, fallback_name: &str) -> Result<Session> {
    let req = root.get("request").unwrap_or(root);
    let resp = root.get("response");

    let model = req
        .get("model")
        .and_then(|v| v.as_str())
        .or_else(|| resp.and_then(|r| r.get("model")).and_then(|v| v.as_str()))
        .unwrap_or("claude-sonnet-4")
        .to_string();

    let mut blocks = Vec::new();
    let mut tool_lookup: HashMap<String, (String, Option<String>, Option<String>)> = HashMap::new();

    // 1. System prompt (string or array of content blocks)
    if let Some(sys) = req.get("system") {
        match sys {
            Value::String(s) if !s.is_empty() => {
                let mut b = ContextBlock::new(
                    BlockCategory::System,
                    "system",
                    "system prompt",
                    s.clone(),
                    count_tokens(s, &model),
                );
                b.source_group = Some("system_prompt".to_string());
                blocks.push(b);
            }
            Value::Array(arr) => {
                for (i, item) in arr.iter().enumerate() {
                    let text = item
                        .get("text")
                        .and_then(|t| t.as_str())
                        .map(ToString::to_string)
                        .unwrap_or_else(|| value_to_text(item));
                    if text.is_empty() {
                        continue;
                    }
                    let mut b = ContextBlock::new(
                        BlockCategory::System,
                        "system",
                        format!("system block #{}", i + 1),
                        text.clone(),
                        count_tokens(&text, &model),
                    );
                    b.source_group = Some("system_prompt".to_string());
                    b.cache_breakpoint = item.get("cache_control").is_some();
                    blocks.push(b);
                }
            }
            _ => {}
        }
    }

    // 2. Tool definitions
    if let Some(tools) = req.get("tools").and_then(|t| t.as_array()) {
        for tool in tools {
            let name = tool
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or("unnamed_tool");
            let content = serde_json::to_string_pretty(tool).unwrap_or_else(|_| tool.to_string());
            let mut b = ContextBlock::new(
                BlockCategory::ToolDefs,
                "schema",
                format!("schema: {name}"),
                content.clone(),
                count_tokens(&content, &model),
            );
            let group = classify_tool_group(name);
            b.source_group = Some(if group == name {
                "builtin".to_string()
            } else {
                group
            });
            b.tool_name = Some(name.to_string());
            b.cache_breakpoint = tool.get("cache_control").is_some();
            blocks.push(b);
        }
    }

    // 3. Messages array
    if let Some(messages) = req.get("messages").and_then(|m| m.as_array()) {
        for msg in messages {
            let role = msg.get("role").and_then(|r| r.as_str()).unwrap_or("user");
            extract_anthropic_message_blocks(msg, role, &model, &mut tool_lookup, &mut blocks);
        }
    }

    // 4. Optional response content + usage
    let mut usage = None;
    if let Some(r) = resp {
        usage = parse_anthropic_usage(r.get("usage"));
    } else if root.get("usage").is_some() {
        usage = parse_anthropic_usage(root.get("usage"));
    }

    let mut turn = Turn::new(1);
    turn.model = Some(model.clone());
    turn.blocks = blocks;
    turn.usage = usage;

    let title = infer_title_from_blocks(&turn.blocks, fallback_name);
    Ok(Session {
        id: format!("anthropic-{fallback_name}"),
        title,
        source: SourceKind::AnthropicApi,
        source_path: None,
        context_limit: model_context_limit(&model),
        model,
        turns: vec![turn],
    })
}

pub(crate) fn extract_anthropic_message_blocks(
    msg: &Value,
    role: &str,
    model: &str,
    tool_lookup: &mut HashMap<String, (String, Option<String>, Option<String>)>,
    out: &mut Vec<ContextBlock>,
) {
    let Some(content) = msg.get("content") else {
        return;
    };

    match content {
        Value::String(s) => {
            if s.trim().is_empty() {
                return;
            }
            let cat = match role {
                "system" => BlockCategory::System,
                "assistant" => BlockCategory::Assistant,
                _ => BlockCategory::User,
            };
            let label = format!("{role}: {}", truncate_str(s.trim(), 52));
            let mut b = ContextBlock::new(cat, role, label, s.clone(), count_tokens(s, model));
            b.source_group = Some("conversation".to_string());
            out.push(b);
        }
        Value::Array(parts) => {
            for part in parts {
                let ptype = part.get("type").and_then(|t| t.as_str()).unwrap_or("text");
                let has_cache_ctrl = part.get("cache_control").is_some();

                match ptype {
                    "text" => {
                        let text = part.get("text").and_then(|t| t.as_str()).unwrap_or("");
                        if text.trim().is_empty() {
                            continue;
                        }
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
                        b.cache_breakpoint = has_cache_ctrl;
                        out.push(b);
                    }
                    "thinking" | "redacted_thinking" => {
                        let text = part
                            .get("thinking")
                            .or_else(|| part.get("data"))
                            .and_then(|t| t.as_str())
                            .unwrap_or("[redacted thinking]");
                        let mut b = ContextBlock::new(
                            BlockCategory::Thinking,
                            role,
                            format!("thinking: {}", truncate_str(text.trim(), 48)),
                            text.to_string(),
                            count_tokens(text, model),
                        );
                        b.source_group = Some("reasoning".to_string());
                        b.cache_breakpoint = has_cache_ctrl;
                        out.push(b);
                    }
                    "tool_use" | "server_tool_use" => {
                        let name = part.get("name").and_then(|n| n.as_str()).unwrap_or("tool");
                        let id = part
                            .get("id")
                            .and_then(|x| x.as_str())
                            .map(ToString::to_string);
                        let input = part.get("input").unwrap_or(&Value::Null);
                        let file_path = extract_file_path(input);
                        let cmd_preview = extract_command_preview(input);
                        if let Some(ref cid) = id {
                            tool_lookup.insert(
                                cid.clone(),
                                (name.to_string(), file_path.clone(), cmd_preview.clone()),
                            );
                        }
                        let detail = file_path
                            .as_deref()
                            .or(cmd_preview.as_deref())
                            .map(|d| format!(" {d}"))
                            .unwrap_or_default();
                        let body = value_to_text(input);
                        let tokens = count_tokens(name, model) + count_tokens(&body, model) + 8;
                        let mut b = ContextBlock::new(
                            BlockCategory::ToolCall,
                            role,
                            format!("call: {name}{detail}"),
                            body,
                            tokens,
                        );
                        b.source_group = Some(classify_tool_group(name));
                        b.tool_name = Some(name.to_string());
                        b.tool_call_id = id;
                        b.file_path = file_path;
                        b.cache_breakpoint = has_cache_ctrl;
                        out.push(b);
                    }
                    "tool_result" => {
                        let tool_use_id = part
                            .get("tool_use_id")
                            .and_then(|x| x.as_str())
                            .map(ToString::to_string);
                        let is_error = part
                            .get("is_error")
                            .and_then(|x| x.as_bool())
                            .unwrap_or(false);
                        let result_text = extract_tool_result_text(part.get("content"));
                        let (tool_name, file_path, cmd_preview) = tool_use_id
                            .as_ref()
                            .and_then(|id| tool_lookup.get(id))
                            .cloned()
                            .unwrap_or_else(|| ("tool_result".to_string(), None, None));

                        let detail = file_path
                            .as_deref()
                            .or(cmd_preview.as_deref())
                            .map(|d| format!(": {d}"))
                            .unwrap_or_default();
                        let err_suffix = if is_error { " [error]" } else { "" };
                        let images = count_images(part.get("content"));
                        let tokens =
                            count_tokens(&result_text, model).max(1) + images * IMAGE_TOKENS;
                        let mut b = ContextBlock::new(
                            BlockCategory::ToolResult,
                            "tool",
                            format!("{tool_name}{detail}{err_suffix}"),
                            result_text,
                            tokens,
                        );
                        b.source_group = Some(classify_tool_group(&tool_name));
                        b.tool_name = Some(tool_name);
                        b.tool_call_id = tool_use_id;
                        b.file_path = file_path;
                        b.is_error = is_error;
                        b.cache_breakpoint = has_cache_ctrl;
                        out.push(b);
                    }
                    "image" | "document" => {
                        let media = part
                            .pointer("/source/media_type")
                            .and_then(|v| v.as_str())
                            .unwrap_or(ptype);
                        let raw_len = part
                            .pointer("/source/data")
                            .and_then(|v| v.as_str())
                            .map(|s| s.len())
                            .unwrap_or(0);
                        // Rough standard image/document token budget estimate
                        let est_tokens = if ptype == "image" {
                            IMAGE_TOKENS
                        } else {
                            (raw_len / 6).clamp(500, 12_000)
                        };
                        let preview = format!("[{ptype}: {media}, payload {raw_len} bytes]");
                        let mut b = ContextBlock::new(
                            BlockCategory::Attachment,
                            role,
                            format!("{ptype}: {media}"),
                            preview,
                            est_tokens,
                        );
                        b.source_group = Some(ptype.to_string());
                        b.cache_breakpoint = has_cache_ctrl;
                        out.push(b);
                    }
                    other => {
                        let body = value_to_text(part);
                        let mut b = ContextBlock::new(
                            BlockCategory::Other,
                            role,
                            format!("{other}: {}", truncate_str(&body, 40)),
                            body.clone(),
                            count_tokens(&body, model),
                        );
                        b.source_group = Some(other.to_string());
                        b.cache_breakpoint = has_cache_ctrl;
                        out.push(b);
                    }
                }
            }
        }
        other => {
            let body = value_to_text(other);
            let b = ContextBlock::new(
                BlockCategory::Other,
                role,
                format!("{role}: {}", truncate_str(&body, 48)),
                body.clone(),
                count_tokens(&body, model),
            );
            out.push(b);
        }
    }
}

/// Rough cost of one image, which is billed by its dimensions rather than its bytes.
pub(crate) const IMAGE_TOKENS: usize = 1_600;

fn is_image(part: &Value) -> bool {
    part.get("type").and_then(Value::as_str) == Some("image")
}

fn count_images(content: Option<&Value>) -> usize {
    content
        .and_then(Value::as_array)
        .map_or(0, |parts| parts.iter().filter(|p| is_image(p)).count())
}

pub(crate) fn extract_tool_result_text(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(arr)) => arr
            .iter()
            .map(|item| {
                if let Some(t) = item.get("text").and_then(|x| x.as_str()) {
                    t.to_string()
                } else if is_image(item) {
                    // The base64 data is not text the model reads, and can be megabytes long.
                    let media = item
                        .pointer("/source/media_type")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown type");
                    format!("[image: {media}]")
                } else {
                    value_to_text(item)
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Some(other) => value_to_text(other),
    }
}

pub(crate) fn parse_anthropic_usage(v: Option<&Value>) -> Option<TokenUsage> {
    let u = v?;
    let base_in = u.get("input_tokens").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
    let cache_read = u
        .get("cache_read_input_tokens")
        .and_then(|x| x.as_u64())
        .unwrap_or(0) as usize;
    let cache_write = u
        .get("cache_creation_input_tokens")
        .and_then(|x| x.as_u64())
        .unwrap_or(0) as usize;
    let out = u.get("output_tokens").and_then(|x| x.as_u64()).unwrap_or(0) as usize;

    let total_input = base_in + cache_read + cache_write;
    if total_input == 0 && out == 0 {
        return None;
    }

    Some(TokenUsage {
        input_tokens: total_input,
        output_tokens: out,
        cache_read_tokens: cache_read,
        cache_write_tokens: cache_write,
        reasoning_tokens: 0,
    })
}
