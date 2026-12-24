use crate::model::{
    BlockCategory, ContextBlock, Session, SourceKind, TokenUsage, Turn, truncate_str,
};
use crate::parsers::anthropic::IMAGE_TOKENS;
use crate::parsers::{
    classify_tool_group, extract_command_preview, extract_file_path, infer_title_from_blocks,
    value_to_text,
};
use crate::tokenizer::{count_tokens, model_context_limit};
use anyhow::Result;
use serde_json::Value;
use std::collections::HashMap;

/// Parse OpenAI Chat Completions API OR OpenAI Responses API JSON (optionally `{request, response}`).
pub fn parse_openai_json(root: &Value, fallback_name: &str) -> Result<Session> {
    let req = root.get("request").unwrap_or(root);
    let resp = root.get("response");

    let model = req
        .get("model")
        .and_then(|v| v.as_str())
        .or_else(|| resp.and_then(|r| r.get("model")).and_then(|v| v.as_str()))
        .unwrap_or("gpt-4o")
        .to_string();

    let mut blocks = Vec::new();
    let mut tool_lookup: HashMap<String, (String, Option<String>, Option<String>)> = HashMap::new();

    // Top-level Responses API `instructions`
    if let Some(instr) = req.get("instructions").and_then(|i| i.as_str())
        && !instr.trim().is_empty()
    {
        let mut b = ContextBlock::new(
            BlockCategory::System,
            "developer",
            "instructions (system)",
            instr.to_string(),
            count_tokens(instr, &model),
        );
        b.source_group = Some("system_prompt".to_string());
        blocks.push(b);
    }

    // Tool definitions (`tools` or legacy `functions`)
    if let Some(tools) = req
        .get("tools")
        .or_else(|| req.get("functions"))
        .and_then(|t| t.as_array())
    {
        for tool in tools {
            let name = tool
                .pointer("/function/name")
                .or_else(|| tool.get("name"))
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
            blocks.push(b);
        }
    }

    // Chat Completions `messages`
    if let Some(messages) = req.get("messages").and_then(|m| m.as_array()) {
        for msg in messages {
            parse_chat_message(msg, &model, &mut tool_lookup, &mut blocks);
        }
    }

    // Responses API `input`
    if let Some(input) = req.get("input") {
        match input {
            Value::String(s) if !s.trim().is_empty() => {
                let mut b = ContextBlock::new(
                    BlockCategory::User,
                    "user",
                    format!("user: {}", truncate_str(s.trim(), 52)),
                    s.clone(),
                    count_tokens(s, &model),
                );
                b.source_group = Some("conversation".to_string());
                blocks.push(b);
            }
            Value::Array(items) => {
                for item in items {
                    parse_responses_item(item, &model, &mut tool_lookup, &mut blocks);
                }
            }
            _ => {}
        }
    }

    let usage = resp
        .and_then(|r| parse_openai_usage(r.get("usage")))
        .or_else(|| parse_openai_usage(root.get("usage")));

    let mut turn = Turn::new(1);
    turn.model = Some(model.clone());
    turn.blocks = blocks;
    turn.usage = usage;

    let title = infer_title_from_blocks(&turn.blocks, fallback_name);
    Ok(Session {
        id: format!("openai-{fallback_name}"),
        title,
        source: SourceKind::OpenAiApi,
        source_path: None,
        context_limit: model_context_limit(&model),
        model,
        turns: vec![turn],
    })
}

fn parse_chat_message(
    msg: &Value,
    model: &str,
    tool_lookup: &mut HashMap<String, (String, Option<String>, Option<String>)>,
    out: &mut Vec<ContextBlock>,
) {
    let role = msg.get("role").and_then(|r| r.as_str()).unwrap_or("user");

    // Reasoning content (OpenAI / DeepSeek / OpenRouter reasoning models)
    if let Some(reasoning) = msg
        .get("reasoning_content")
        .or_else(|| msg.get("reasoning"))
        .and_then(|r| r.as_str())
        && !reasoning.trim().is_empty()
    {
        let mut b = ContextBlock::new(
            BlockCategory::Thinking,
            role,
            format!("thinking: {}", truncate_str(reasoning.trim(), 48)),
            reasoning.to_string(),
            count_tokens(reasoning, model),
        );
        b.source_group = Some("reasoning".to_string());
        out.push(b);
    }

    // Main content
    if let Some(content) = msg.get("content") {
        match role {
            "tool" | "function" => {
                let text = extract_openai_content_text(content);
                let call_id = msg
                    .get("tool_call_id")
                    .and_then(|x| x.as_str())
                    .map(ToString::to_string);
                let (tool_name, file_path, cmd) = call_id
                    .as_ref()
                    .and_then(|id| tool_lookup.get(id))
                    .cloned()
                    .unwrap_or_else(|| {
                        let fallback_name = msg
                            .get("name")
                            .and_then(|n| n.as_str())
                            .unwrap_or("tool")
                            .to_string();
                        (fallback_name, None, None)
                    });
                let detail = file_path
                    .as_deref()
                    .or(cmd.as_deref())
                    .map(|d| format!(": {d}"))
                    .unwrap_or_default();
                let mut b = ContextBlock::new(
                    BlockCategory::ToolResult,
                    "tool",
                    format!("{tool_name}{detail}"),
                    text.clone(),
                    count_tokens(&text, model).max(1),
                );
                b.source_group = Some(classify_tool_group(&tool_name));
                b.tool_name = Some(tool_name);
                b.tool_call_id = call_id;
                b.file_path = file_path;
                out.push(b);
            }
            _ => {
                if let Some(parts) = content.as_array() {
                    for part in parts {
                        let ptype = part.get("type").and_then(|t| t.as_str()).unwrap_or("text");
                        if ptype == "image_url" || ptype == "input_image" {
                            let url = part
                                .pointer("/image_url/url")
                                .or_else(|| part.get("image_url"))
                                .and_then(|u| u.as_str())
                                .unwrap_or("image");
                            let mut b = ContextBlock::new(
                                BlockCategory::Attachment,
                                role,
                                format!("image: {}", truncate_str(url, 38)),
                                format!("[image attachment: {}]", truncate_str(url, 80)),
                                1_105,
                            );
                            b.source_group = Some("image".to_string());
                            out.push(b);
                        } else {
                            let text = part
                                .get("text")
                                .and_then(|t| t.as_str())
                                .map(ToString::to_string)
                                .unwrap_or_else(|| value_to_text(part));
                            if !text.trim().is_empty() {
                                push_text_role_block(role, text, model, out);
                            }
                        }
                    }
                } else {
                    let text = extract_openai_content_text(content);
                    if !text.trim().is_empty() {
                        push_text_role_block(role, text, model, out);
                    }
                }
            }
        }
    }

    // Assistant `tool_calls`
    if let Some(calls) = msg.get("tool_calls").and_then(|c| c.as_array()) {
        for call in calls {
            let id = call
                .get("id")
                .and_then(|x| x.as_str())
                .map(ToString::to_string);
            let name = call
                .pointer("/function/name")
                .or_else(|| call.get("name"))
                .and_then(|n| n.as_str())
                .unwrap_or("tool");
            let args_val = call
                .pointer("/function/arguments")
                .or_else(|| call.get("arguments"))
                .unwrap_or(&Value::Null);
            let file_path = extract_file_path(args_val);
            let cmd = extract_command_preview(args_val);
            if let Some(ref cid) = id {
                tool_lookup.insert(
                    cid.clone(),
                    (name.to_string(), file_path.clone(), cmd.clone()),
                );
            }
            let detail = file_path
                .as_deref()
                .or(cmd.as_deref())
                .map(|d| format!(" {d}"))
                .unwrap_or_default();
            let body = value_to_text(args_val);
            let tokens = count_tokens(name, model) + count_tokens(&body, model) + 6;
            let mut b = ContextBlock::new(
                BlockCategory::ToolCall,
                "assistant",
                format!("call: {name}{detail}"),
                body,
                tokens,
            );
            b.source_group = Some(classify_tool_group(name));
            b.tool_name = Some(name.to_string());
            b.tool_call_id = id;
            b.file_path = file_path;
            out.push(b);
        }
    }
}

pub(crate) fn parse_responses_item(
    item: &Value,
    model: &str,
    tool_lookup: &mut HashMap<String, (String, Option<String>, Option<String>)>,
    out: &mut Vec<ContextBlock>,
) {
    let itype = item
        .get("type")
        .and_then(|t| t.as_str())
        .unwrap_or("message");
    match itype {
        "message" => {
            let role = item.get("role").and_then(|r| r.as_str()).unwrap_or("user");
            if let Some(content) = item.get("content") {
                let text = extract_openai_content_text(content);
                if !text.trim().is_empty() {
                    push_text_role_block(role, text, model, out);
                    if let Some(b) = out.last_mut() {
                        b.tokens += count_images(content) * IMAGE_TOKENS;
                    }
                }
            }
        }
        "reasoning" => {
            let text = item
                .get("summary")
                .and_then(|s| s.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.get("text").and_then(|t| t.as_str()))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    let content = item.get("content").filter(|c| !c.is_null())?;
                    Some(extract_openai_content_text(content)).filter(|s| !s.is_empty())
                })
                .unwrap_or_else(|| {
                    let sealed = item.get("encrypted_content").and_then(|c| c.as_str());
                    match sealed {
                        Some(c) => format!("[encrypted reasoning, {} bytes]", c.len()),
                        None => "[encrypted reasoning]".to_string(),
                    }
                });
            let mut b = ContextBlock::new(
                BlockCategory::Thinking,
                "assistant",
                format!("reasoning: {}", truncate_str(text.trim(), 48)),
                text.clone(),
                count_tokens(&text, model).max(16),
            );
            b.source_group = Some("reasoning".to_string());
            out.push(b);
        }
        "function_call" | "custom_tool_call" => {
            let name = item.get("name").and_then(|n| n.as_str()).unwrap_or("tool");
            let call_id = item
                .get("call_id")
                .or_else(|| item.get("id"))
                .and_then(|x| x.as_str())
                .map(ToString::to_string);
            let args = item
                .get("arguments")
                .or_else(|| item.get("input"))
                .unwrap_or(&Value::Null);
            let file_path = extract_file_path(args);
            let cmd = extract_command_preview(args);
            if let Some(ref cid) = call_id {
                tool_lookup.insert(
                    cid.clone(),
                    (name.to_string(), file_path.clone(), cmd.clone()),
                );
            }
            let detail = file_path
                .as_deref()
                .or(cmd.as_deref())
                .map(|d| format!(" {d}"))
                .unwrap_or_default();
            let body = value_to_text(args);
            let tokens = count_tokens(name, model) + count_tokens(&body, model) + 6;
            let mut b = ContextBlock::new(
                BlockCategory::ToolCall,
                "assistant",
                format!("call: {name}{detail}"),
                body,
                tokens,
            );
            b.source_group = Some(classify_tool_group(name));
            b.tool_name = Some(name.to_string());
            b.tool_call_id = call_id;
            b.file_path = file_path;
            out.push(b);
        }
        "function_call_output" | "custom_tool_call_output" => {
            let call_id = item
                .get("call_id")
                .and_then(|x| x.as_str())
                .map(ToString::to_string);
            let output_text = item
                .get("output")
                .map(extract_openai_content_text)
                .unwrap_or_default();
            let (tool_name, file_path, cmd) = call_id
                .as_ref()
                .and_then(|id| tool_lookup.get(id))
                .cloned()
                .unwrap_or_else(|| ("tool_output".to_string(), None, None));
            let detail = file_path
                .as_deref()
                .or(cmd.as_deref())
                .map(|d| format!(": {d}"))
                .unwrap_or_default();
            let mut b = ContextBlock::new(
                BlockCategory::ToolResult,
                "tool",
                format!("{tool_name}{detail}"),
                output_text.clone(),
                count_tokens(&output_text, model).max(1)
                    + item.get("output").map_or(0, count_images) * IMAGE_TOKENS,
            );
            b.source_group = Some(classify_tool_group(&tool_name));
            b.tool_name = Some(tool_name);
            b.tool_call_id = call_id;
            b.file_path = file_path;
            out.push(b);
        }
        other => {
            let body = value_to_text(item);
            let mut b = ContextBlock::new(
                BlockCategory::Other,
                "item",
                format!("{other}: {}", truncate_str(&body, 40)),
                body.clone(),
                count_tokens(&body, model),
            );
            b.source_group = Some(other.to_string());
            out.push(b);
        }
    }
}

fn push_text_role_block(role: &str, text: String, model: &str, out: &mut Vec<ContextBlock>) {
    let cat = match role {
        "system" | "developer" => BlockCategory::System,
        "assistant" => BlockCategory::Assistant,
        _ => BlockCategory::User,
    };
    let group = if cat == BlockCategory::System {
        "system_prompt"
    } else {
        "conversation"
    };
    let mut b = ContextBlock::new(
        cat,
        role,
        format!("{role}: {}", truncate_str(text.trim(), 52)),
        text.clone(),
        count_tokens(&text, model),
    );
    b.source_group = Some(group.to_string());
    out.push(b);
}

fn is_image(part: &Value) -> bool {
    matches!(
        part.get("type").and_then(|t| t.as_str()),
        Some("input_image" | "image_url" | "output_image")
    )
}

fn count_images(content: &Value) -> usize {
    let parts = content.as_array();
    parts.map_or(0, |parts| parts.iter().filter(|p| is_image(p)).count())
}

pub(crate) fn extract_openai_content_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(arr) => arr
            .iter()
            .map(|p| {
                if is_image(p) {
                    // A data URL is not text the model reads, and can be megabytes long.
                    return "[image]".to_string();
                }
                p.get("text")
                    .or_else(|| p.get("output_text"))
                    .or_else(|| p.get("input_text"))
                    .and_then(|t| t.as_str())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| value_to_text(p))
            })
            .collect::<Vec<_>>()
            .join("\n"),
        other => value_to_text(other),
    }
}

pub(crate) fn parse_openai_usage(v: Option<&Value>) -> Option<TokenUsage> {
    let u = v?;
    let input = u
        .get("prompt_tokens")
        .or_else(|| u.get("input_tokens"))
        .and_then(|x| x.as_u64())
        .unwrap_or(0) as usize;
    let output = u
        .get("completion_tokens")
        .or_else(|| u.get("output_tokens"))
        .and_then(|x| x.as_u64())
        .unwrap_or(0) as usize;
    let cached = u
        .pointer("/prompt_tokens_details/cached_tokens")
        .or_else(|| u.pointer("/input_tokens_details/cached_tokens"))
        .or_else(|| u.get("cached_input_tokens"))
        .and_then(|x| x.as_u64())
        .unwrap_or(0) as usize;
    let reasoning = u
        .pointer("/completion_tokens_details/reasoning_tokens")
        .or_else(|| u.pointer("/output_tokens_details/reasoning_tokens"))
        .or_else(|| u.get("reasoning_output_tokens"))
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
