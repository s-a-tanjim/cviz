use crate::model::{
    BlockCategory, ContextBlock, Session, SourceKind, TokenUsage, Turn, truncate_str,
};
use crate::parsers::gaps::{Gaps, add_gap_blocks};
use crate::parsers::{
    InputFormat, classify_tool_group, extract_command_preview, extract_file_path,
    infer_title_from_blocks, parse_rfc3339, value_to_text,
};
use crate::tokenizer::{count_tokens, model_context_limit};
use anyhow::{Result, bail};
use serde_json::Value;

const GAPS: Gaps = Gaps {
    fixed_label: "system prompt, tools and unrecorded context (inferred from API usage)",
    fixed_text: "Antigravity transcripts do not record the system prompt, the tool schemas and much of the context.\n\
         Token count inferred from the gap between the API-reported prompt and the recorded messages.\n\
         Tip: run `cviz proxy --tui` to inspect a real request.",
    rest_text: "The API counted these tokens on top of the recorded messages.",
};

/// Parse Google Gemini `generateContent` API JSON.
pub fn parse_gemini_api_json(root: &Value, fallback_name: &str) -> Result<Session> {
    let req = root.get("request").unwrap_or(root);
    let resp = root.get("response");

    let model = req
        .get("model")
        .and_then(|v| v.as_str())
        .or_else(|| {
            resp.and_then(|r| r.get("modelVersion"))
                .and_then(|v| v.as_str())
        })
        .unwrap_or("gemini-2.5-pro")
        .to_string();

    let mut blocks = Vec::new();

    // System instruction
    if let Some(sys) = req
        .get("systemInstruction")
        .or_else(|| req.get("system_instruction"))
    {
        if let Some(parts) = sys.get("parts").and_then(|p| p.as_array()) {
            for (i, part) in parts.iter().enumerate() {
                let text = part
                    .get("text")
                    .and_then(|t| t.as_str())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| value_to_text(part));
                if !text.trim().is_empty() {
                    let mut b = ContextBlock::new(
                        BlockCategory::System,
                        "system",
                        format!("systemInstruction #{}", i + 1),
                        text.clone(),
                        count_tokens(&text, &model),
                    );
                    b.source_group = Some("system_prompt".to_string());
                    blocks.push(b);
                }
            }
        } else if let Some(s) = sys.as_str()
            && !s.trim().is_empty()
        {
            let mut b = ContextBlock::new(
                BlockCategory::System,
                "system",
                "systemInstruction",
                s.to_string(),
                count_tokens(s, &model),
            );
            b.source_group = Some("system_prompt".to_string());
            blocks.push(b);
        }
    }

    // Tool declarations
    if let Some(tools) = req.get("tools").and_then(|t| t.as_array()) {
        for tool_group in tools {
            if let Some(decls) = tool_group
                .get("functionDeclarations")
                .or_else(|| tool_group.get("function_declarations"))
                .and_then(|d| d.as_array())
            {
                for decl in decls {
                    let name = decl
                        .get("name")
                        .and_then(|n| n.as_str())
                        .unwrap_or("function");
                    let body =
                        serde_json::to_string_pretty(decl).unwrap_or_else(|_| decl.to_string());
                    let mut b = ContextBlock::new(
                        BlockCategory::ToolDefs,
                        "schema",
                        format!("schema: {name}"),
                        body.clone(),
                        count_tokens(&body, &model),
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
        }
    }

    // Contents array
    if let Some(contents) = req.get("contents").and_then(|c| c.as_array()) {
        for item in contents {
            let role = item.get("role").and_then(|r| r.as_str()).unwrap_or("user");
            if let Some(parts) = item.get("parts").and_then(|p| p.as_array()) {
                extract_gemini_parts(parts, role, &model, &mut blocks);
            }
        }
    }

    let usage = resp
        .and_then(|r| parse_gemini_usage(r.get("usageMetadata")))
        .or_else(|| parse_gemini_usage(root.get("usageMetadata")));

    let mut turn = Turn::new(1);
    turn.model = Some(model.clone());
    turn.blocks = blocks;
    turn.usage = usage;

    let title = infer_title_from_blocks(&turn.blocks, fallback_name);
    Ok(Session {
        id: format!("gemini-{fallback_name}"),
        title,
        source: SourceKind::GeminiApi,
        source_path: None,
        context_limit: model_context_limit(&model),
        model,
        turns: vec![turn],
    })
}

/// Parse Gemini CLI chat JSON or Antigravity / Gemini JSONL transcript files.
pub fn parse_gemini_or_antigravity(
    trimmed: &str,
    fallback_name: &str,
    format: InputFormat,
) -> Result<Session> {
    let source = if format == InputFormat::Antigravity {
        SourceKind::Antigravity
    } else {
        SourceKind::GeminiCli
    };

    // Single JSON document (Gemini CLI chats/*.json)
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        if val.get("contents").is_some() || val.get("systemInstruction").is_some() {
            return parse_gemini_api_json(&val, fallback_name);
        }
        return parse_gemini_cli_session_json(&val, fallback_name, source);
    }

    // JSONL transcript (Antigravity transcript.jsonl or Gemini turn logs)
    parse_gemini_jsonl(trimmed, fallback_name, source)
}

fn parse_gemini_cli_session_json(
    val: &Value,
    fallback_name: &str,
    source: SourceKind,
) -> Result<Session> {
    let session_id = val
        .get("sessionId")
        .and_then(|s| s.as_str())
        .unwrap_or(fallback_name)
        .to_string();
    let messages = val
        .get("messages")
        .or_else(|| val.get("history"))
        .and_then(|m| m.as_array())
        .cloned()
        .unwrap_or_default();

    let mut model = val
        .get("model")
        .and_then(|m| m.as_str())
        .unwrap_or("gemini-2.5-pro")
        .to_string();

    let mut running_blocks: Vec<ContextBlock> = Vec::new();
    let mut turns: Vec<Turn> = Vec::new();

    for msg in &messages {
        if let Some(m) = msg.get("model").and_then(|x| x.as_str()) {
            model = m.to_string();
        }
        let mtype = msg
            .get("type")
            .or_else(|| msg.get("role"))
            .and_then(|t| t.as_str())
            .unwrap_or("user");
        let ts = msg
            .get("timestamp")
            .and_then(|t| t.as_str())
            .and_then(parse_rfc3339);

        // Thoughts array (Gemini CLI)
        if let Some(thoughts) = msg.get("thoughts").and_then(|t| t.as_array()) {
            for th in thoughts {
                let text = th
                    .get("description")
                    .or_else(|| th.get("text"))
                    .and_then(|x| x.as_str())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| value_to_text(th));
                if !text.trim().is_empty() {
                    let mut b = ContextBlock::new(
                        BlockCategory::Thinking,
                        "assistant",
                        format!("thought: {}", truncate_str(text.trim(), 48)),
                        text.clone(),
                        count_tokens(&text, &model),
                    );
                    b.source_group = Some("reasoning".to_string());
                    running_blocks.push(b);
                }
            }
        }

        // Main content
        if let Some(content) = msg.get("content") {
            let text = match content {
                Value::String(s) => s.clone(),
                Value::Array(parts) => {
                    extract_gemini_parts(parts, mtype, &model, &mut running_blocks);
                    String::new()
                }
                other => value_to_text(other),
            };
            if !text.trim().is_empty() {
                let cat = match mtype {
                    "system" | "info" => BlockCategory::System,
                    "gemini" | "model" | "assistant" => BlockCategory::Assistant,
                    _ => BlockCategory::User,
                };
                let role = if cat == BlockCategory::Assistant {
                    "assistant"
                } else if cat == BlockCategory::System {
                    "system"
                } else {
                    "user"
                };
                let mut b = ContextBlock::new(
                    cat,
                    role,
                    format!("{role}: {}", truncate_str(text.trim(), 52)),
                    text.clone(),
                    count_tokens(&text, &model),
                );
                b.source_group = Some("conversation".to_string());
                running_blocks.push(b);
            }
        }

        // Tool calls + embedded results (Gemini CLI format)
        if let Some(tcs) = msg.get("toolCalls").and_then(|t| t.as_array()) {
            for tc in tcs {
                let name = tc.get("name").and_then(|n| n.as_str()).unwrap_or("tool");
                let args = tc.get("args").unwrap_or(&Value::Null);
                let file_path = extract_file_path(args);
                let cmd = extract_command_preview(args);
                let detail = file_path
                    .as_deref()
                    .or(cmd.as_deref())
                    .map(|d| format!(" {d}"))
                    .unwrap_or_default();
                let body = value_to_text(args);
                let mut call_b = ContextBlock::new(
                    BlockCategory::ToolCall,
                    "assistant",
                    format!("call: {name}{detail}"),
                    body.clone(),
                    count_tokens(&body, &model) + 6,
                );
                call_b.source_group = Some(classify_tool_group(name));
                call_b.tool_name = Some(name.to_string());
                call_b.file_path = file_path.clone();
                running_blocks.push(call_b);

                if let Some(res) = tc.get("result") {
                    let res_text = value_to_text(res);
                    let is_err = tc
                        .get("status")
                        .and_then(|s| s.as_str())
                        .map(|s| s.eq_ignore_ascii_case("error"))
                        .unwrap_or(false);
                    let mut res_b = ContextBlock::new(
                        BlockCategory::ToolResult,
                        "tool",
                        format!("{name}{detail}"),
                        res_text.clone(),
                        count_tokens(&res_text, &model).max(1),
                    );
                    res_b.source_group = Some(classify_tool_group(name));
                    res_b.tool_name = Some(name.to_string());
                    res_b.file_path = file_path;
                    res_b.is_error = is_err;
                    running_blocks.push(res_b);
                }
            }
        }

        // Emit a turn snapshot on every model/gemini message
        if matches!(mtype, "gemini" | "model" | "assistant") {
            let mut turn = Turn::new(turns.len() + 1);
            turn.timestamp = ts;
            turn.model = Some(model.clone());
            turn.blocks = running_blocks.clone();
            turn.usage = parse_gemini_cli_tokens(msg.get("tokens"))
                .or_else(|| parse_gemini_usage(msg.get("usageMetadata")));
            turns.push(turn);
        }
    }

    if turns.is_empty() && !running_blocks.is_empty() {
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
        id: session_id,
        title,
        source,
        source_path: None,
        context_limit: model_context_limit(&model),
        model,
        turns,
    })
}

fn parse_gemini_jsonl(trimmed: &str, fallback_name: &str, source: SourceKind) -> Result<Session> {
    let mut model = "gemini-2.5-pro".to_string();
    let mut running_blocks: Vec<ContextBlock> = Vec::new();
    let mut turns: Vec<Turn> = Vec::new();
    // Antigravity counts tokens in the records themselves: the newest count, and how many blocks
    // were there before its answer.
    let mut counted: Option<(TokenUsage, usize)> = None;

    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };

        if let Some(m) = v
            .get("model")
            .or_else(|| v.get("modelVersion"))
            .and_then(|x| x.as_str())
        {
            model = m.to_string();
        }

        let ts = v
            .get("timestamp")
            .or_else(|| v.get("created_at"))
            .and_then(|t| t.as_str())
            .and_then(parse_rfc3339);

        let role = v
            .get("role")
            .or_else(|| v.get("author"))
            .or_else(|| v.get("type"))
            .and_then(|r| r.as_str())
            .unwrap_or("user");

        if let Some(usage) = parse_antigravity_usage(&v) {
            counted = Some((usage, running_blocks.len()));
        }

        // Handle Gemini `parts`
        if let Some(parts) = v.get("parts").and_then(|p| p.as_array()) {
            extract_gemini_parts(parts, role, &model, &mut running_blocks);
        } else if let Some(content) = v
            .get("content")
            .or_else(|| v.get("text"))
            .or_else(|| v.get("message"))
        {
            let text = value_to_text(content);
            if !text.trim().is_empty() {
                let rlow = role.to_lowercase();
                let cat = if rlow.contains("system") {
                    BlockCategory::System
                } else if rlow.contains("thought") || rlow.contains("reason") {
                    BlockCategory::Thinking
                } else if rlow.contains("tool_result")
                    || rlow.contains("function_response")
                    || rlow == "tool"
                {
                    BlockCategory::ToolResult
                } else if rlow.contains("tool_call") || rlow.contains("function_call") {
                    BlockCategory::ToolCall
                } else if rlow.contains("model")
                    || rlow.contains("assistant")
                    || rlow.contains("gemini")
                {
                    BlockCategory::Assistant
                } else {
                    BlockCategory::User
                };
                let mut b = ContextBlock::new(
                    cat,
                    role,
                    format!("{role}: {}", truncate_str(text.trim(), 52)),
                    text.clone(),
                    count_tokens(&text, &model),
                );
                b.source_group = Some(cat.key().to_string());
                running_blocks.push(b);
            }
        }

        // Emit turn snapshot on model/assistant records or records carrying usageMetadata
        let rlow = role.to_lowercase();
        let usage = parse_gemini_usage(v.get("usageMetadata"));
        if usage.is_some()
            || rlow.contains("model")
            || rlow.contains("assistant")
            || rlow.contains("gemini")
        {
            let mut turn = Turn::new(turns.len() + 1);
            turn.timestamp = ts;
            turn.model = Some(model.clone());
            turn.blocks = running_blocks.clone();
            turn.usage = usage;
            turns.push(turn);
        }
    }

    if turns.is_empty() {
        if running_blocks.is_empty() {
            bail!("no parseable records found in Gemini/Antigravity transcript");
        }
        let mut turn = Turn::new(1);
        turn.model = Some(model.clone());
        turn.blocks = running_blocks;
        let title = infer_title_from_blocks(&turn.blocks, fallback_name);
        if let Some((usage, prompt_len)) = counted {
            turn.usage = Some(usage);
            add_gap_blocks(std::slice::from_mut(&mut turn), &[prompt_len], &GAPS);
        }
        turns.push(turn);
        return Ok(Session {
            id: format!("gemini-{fallback_name}"),
            title,
            source,
            source_path: None,
            context_limit: model_context_limit(&model),
            model,
            turns,
        });
    }

    let title = turns
        .first()
        .map(|t| infer_title_from_blocks(&t.blocks, fallback_name))
        .unwrap_or_else(|| fallback_name.to_string());

    Ok(Session {
        id: format!("gemini-{fallback_name}"),
        title,
        source,
        source_path: None,
        context_limit: model_context_limit(&model),
        model,
        turns,
    })
}

fn extract_gemini_parts(parts: &[Value], role: &str, model: &str, out: &mut Vec<ContextBlock>) {
    for part in parts {
        if part.get("thought").and_then(|t| t.as_bool()) == Some(true)
            && let Some(text) = part.get("text").and_then(|t| t.as_str())
        {
            let mut b = ContextBlock::new(
                BlockCategory::Thinking,
                "assistant",
                format!("thought: {}", truncate_str(text.trim(), 48)),
                text.to_string(),
                count_tokens(text, model),
            );
            b.source_group = Some("reasoning".to_string());
            out.push(b);
            continue;
        }

        if let Some(fc) = part
            .get("functionCall")
            .or_else(|| part.get("function_call"))
        {
            let name = fc
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or("function");
            let args = fc.get("args").unwrap_or(&Value::Null);
            let file_path = extract_file_path(args);
            let cmd = extract_command_preview(args);
            let detail = file_path
                .as_deref()
                .or(cmd.as_deref())
                .map(|d| format!(" {d}"))
                .unwrap_or_default();
            let body = value_to_text(args);
            let mut b = ContextBlock::new(
                BlockCategory::ToolCall,
                "assistant",
                format!("call: {name}{detail}"),
                body.clone(),
                count_tokens(name, model) + count_tokens(&body, model) + 6,
            );
            b.source_group = Some(classify_tool_group(name));
            b.tool_name = Some(name.to_string());
            b.file_path = file_path;
            out.push(b);
            continue;
        }

        if let Some(fr) = part
            .get("functionResponse")
            .or_else(|| part.get("function_response"))
        {
            let name = fr
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or("function");
            let resp = fr.get("response").unwrap_or(&Value::Null);
            let body = value_to_text(resp);
            let mut b = ContextBlock::new(
                BlockCategory::ToolResult,
                "tool",
                format!("{name}: {}", truncate_str(&body, 40)),
                body.clone(),
                count_tokens(&body, model).max(1),
            );
            b.source_group = Some(classify_tool_group(name));
            b.tool_name = Some(name.to_string());
            out.push(b);
            continue;
        }

        if let Some(inline) = part.get("inlineData").or_else(|| part.get("inline_data")) {
            let mime = inline
                .get("mimeType")
                .or_else(|| inline.get("mime_type"))
                .and_then(|m| m.as_str())
                .unwrap_or("binary");
            let mut b = ContextBlock::new(
                BlockCategory::Attachment,
                role,
                format!("inlineData: {mime}"),
                format!("[inline attachment: {mime}]"),
                1_290,
            );
            b.source_group = Some("attachment".to_string());
            out.push(b);
            continue;
        }

        if let Some(text) = part.get("text").and_then(|t| t.as_str())
            && !text.trim().is_empty()
        {
            let cat = match role {
                "system" => BlockCategory::System,
                "model" | "assistant" | "gemini" => BlockCategory::Assistant,
                _ => BlockCategory::User,
            };
            let norm_role = if cat == BlockCategory::Assistant {
                "assistant"
            } else {
                role
            };
            let mut b = ContextBlock::new(
                cat,
                norm_role,
                format!("{norm_role}: {}", truncate_str(text.trim(), 52)),
                text.to_string(),
                count_tokens(text, model),
            );
            b.source_group = Some("conversation".to_string());
            out.push(b);
        }
    }
}

pub(crate) fn parse_gemini_usage(v: Option<&Value>) -> Option<TokenUsage> {
    let u = v?;
    let input = u
        .get("promptTokenCount")
        .or_else(|| u.get("prompt_token_count"))
        .and_then(|x| x.as_u64())
        .unwrap_or(0) as usize;
    let output = u
        .get("candidatesTokenCount")
        .or_else(|| u.get("candidates_token_count"))
        .and_then(|x| x.as_u64())
        .unwrap_or(0) as usize;
    let cached = u
        .get("cachedContentTokenCount")
        .or_else(|| u.get("cached_content_token_count"))
        .and_then(|x| x.as_u64())
        .unwrap_or(0) as usize;
    let reasoning = u
        .get("thoughtsTokenCount")
        .or_else(|| u.get("thoughts_token_count"))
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

/// `input_tokens` leaves out what came from the cache.
fn parse_antigravity_usage(record: &Value) -> Option<TokenUsage> {
    let get = |key: &str| record.get(key).and_then(Value::as_u64).unwrap_or(0) as usize;
    let cached = get("cache_read_tokens");
    let input = get("input_tokens") + cached;
    (input > 0).then(|| TokenUsage {
        input_tokens: input,
        output_tokens: get("output_tokens"),
        cache_read_tokens: cached,
        cache_write_tokens: 0,
        reasoning_tokens: 0,
    })
}

fn parse_gemini_cli_tokens(v: Option<&Value>) -> Option<TokenUsage> {
    let u = v?;
    let input = u.get("input").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
    let output = u.get("output").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
    let cached = u.get("cached").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
    let thoughts = u.get("thoughts").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
    if input == 0 && output == 0 {
        return None;
    }
    Some(TokenUsage {
        input_tokens: input,
        output_tokens: output,
        cache_read_tokens: cached,
        cache_write_tokens: 0,
        reasoning_tokens: thoughts,
    })
}
