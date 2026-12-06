//! Process-local replacements for tool outputs replayed in later API requests.
use serde_json::Value;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, RwLock};

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct ToolTarget {
    scope: u64,
    call_id: String,
    pub original: Arc<str>,
}

#[derive(Clone, Default)]
pub struct ProxyEdits(Arc<RwLock<HashMap<ToolTarget, String>>>);

impl ProxyEdits {
    pub fn replacement(&self, target: &ToolTarget) -> Option<String> {
        self.0.read().unwrap().get(target).cloned()
    }

    pub fn has_override(&self, target: &ToolTarget) -> bool {
        self.0.read().unwrap().contains_key(target)
    }

    pub fn set(&self, target: ToolTarget, text: String) {
        let mut rules = self.0.write().unwrap();
        if text == target.original.as_ref() {
            rules.remove(&target);
        } else {
            rules.insert(target, text);
        }
    }

    /// Return the original identity of each editable result, even after rewriting it.
    pub fn apply(
        &self,
        req: &mut Value,
        provider: &str,
        path: &str,
        headers: &http::HeaderMap,
    ) -> (HashMap<String, ToolTarget>, bool) {
        let mut scope = DefaultHasher::new();
        (provider, path).hash(&mut scope);
        for name in [
            "authorization",
            "x-api-key",
            "api-key",
            "session_id",
            "x-session-id",
            "openai-project",
            "openai-organization",
        ] {
            headers.get(name).hash(&mut scope);
        }
        let scope = scope.finish();

        let mut fields = Vec::new();
        if let Some(messages) = req.get("messages").and_then(Value::as_array) {
            for (i, msg) in messages.iter().enumerate() {
                match provider {
                    "openai" if msg["role"] == "tool" => {
                        fields.push((&msg["tool_call_id"], format!("/messages/{i}/content")));
                    }
                    "anthropic" => {
                        if let Some(parts) = msg["content"].as_array() {
                            for (j, part) in parts.iter().enumerate() {
                                if part["type"] == "tool_result" {
                                    fields.push((
                                        &part["tool_use_id"],
                                        format!("/messages/{i}/content/{j}/content"),
                                    ));
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        if provider == "openai"
            && let Some(input) = req["input"].as_array()
        {
            for (i, item) in input.iter().enumerate() {
                if matches!(
                    item["type"].as_str(),
                    Some("function_call_output" | "custom_tool_call_output")
                ) {
                    fields.push((&item["call_id"], format!("/input/{i}/output")));
                }
            }
        }

        // A reused ID in one payload cannot identify a selected block unambiguously.
        let mut unique = HashMap::new();
        for (id, pointer) in fields {
            if let Some(id) = id.as_str().filter(|s| !s.is_empty()) {
                unique
                    .entry(id.to_owned())
                    .and_modify(|p| *p = None)
                    .or_insert(Some(pointer));
            }
        }

        let rules = self.0.read().unwrap();
        let mut targets = HashMap::new();
        let mut changed = false;
        for (call_id, pointer) in unique {
            let Some(field) = pointer.and_then(|p| req.pointer_mut(&p)) else {
                continue;
            };
            let text = match field {
                Value::String(s) => s,
                Value::Array(parts) if parts.len() == 1 => {
                    let part = &mut parts[0];
                    if !matches!(
                        part["type"].as_str(),
                        Some("text" | "input_text" | "output_text")
                    ) {
                        continue;
                    }
                    let Some(Value::String(s)) = part.get_mut("text") else {
                        continue;
                    };
                    s
                }
                _ => continue,
            };
            let target = ToolTarget {
                scope,
                call_id: call_id.clone(),
                original: Arc::from(text.as_str()),
            };
            if let Some(replacement) = rules.get(&target) {
                text.clone_from(replacement);
                changed = true;
            }
            targets.insert(call_id, target);
        }
        (targets, changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn supported_envelopes_keep_call_ids_and_sibling_content() {
        let cases = [
            (
                "anthropic",
                json!({"messages":[{"role":"user","content":[
                    {"type":"tool_result","tool_use_id":"a","content":[{"type":"text","text":"old","cache_control":{"type":"ephemeral"}}]},
                    {"type":"text","text":"old"}
                ]}]}),
                "/messages/0/content/0/content/0/text",
            ),
            (
                "openai",
                json!({"messages":[{"role":"tool","tool_call_id":"a","content":"old"},
                {"role":"user","content":"old"}]}),
                "/messages/0/content",
            ),
            (
                "openai",
                json!({"input":[{"type":"function_call_output","call_id":"a","output":"old"},
                {"type":"function_call_output","call_id":"b","output":"old"}]}),
                "/input/0/output",
            ),
            (
                "openai",
                json!({"input":[{"type":"custom_tool_call_output","call_id":"a","output":[{"type":"input_text","text":"old"}]}]}),
                "/input/0/output/0/text",
            ),
        ];
        for (provider, source, pointer) in cases {
            let edits = ProxyEdits::default();
            let headers = http::HeaderMap::new();
            let (targets, changed) = edits.apply(&mut source.clone(), provider, "/test", &headers);
            assert!(!changed);
            let target = &targets["a"];
            edits.set(target.clone(), "summary".into());
            let mut effective = source.clone();
            let (again, changed) = edits.apply(&mut effective, provider, "/test", &headers);
            assert!(changed);
            assert_eq!(again["a"], *target);
            let mut expected = source.clone();
            *expected.pointer_mut(pointer).unwrap() = json!("summary");
            assert_eq!(effective, expected);
            assert!(!edits.apply(&mut expected, provider, "/test", &headers).1);
            let mut other_headers = headers.clone();
            other_headers.insert("authorization", "another-client".parse().unwrap());
            assert!(
                !edits
                    .apply(&mut source.clone(), provider, "/test", &other_headers)
                    .1
            );
            assert!(
                !edits
                    .apply(&mut source.clone(), provider, "/elsewhere", &headers)
                    .1
            );
            edits.set(again["a"].clone(), "old".into());
            assert!(
                !edits
                    .apply(&mut source.clone(), provider, "/test", &headers)
                    .1
            );
        }
    }

    #[test]
    fn duplicate_ids_and_structured_or_missing_outputs_are_ineligible() {
        let edits = ProxyEdits::default();
        let mut req = json!({"input":[
            {"type":"function_call_output","call_id":"a","output":"same"},
            {"type":"function_call_output","call_id":"a","output":"different"},
            {"type":"function_call_output","call_id":"b","output":[{"type":"input_image","image_url":"url"}]},
            {"type":"function_call_output","output":"orphan"}
        ]});
        let (targets, changed) =
            edits.apply(&mut req, "openai", "/responses", &http::HeaderMap::new());
        assert!(targets.is_empty());
        assert!(!changed);
    }
}
