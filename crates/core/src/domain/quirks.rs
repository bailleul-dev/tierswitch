//! The changes a catalogue provider needs on a Chat Completions request
//! From tiersurf.

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::domain::catalog::Quirks;

/// Google accepts this in place of a signature it did not issue, which is
/// what happens when a conversation moves between models.
const SKIP_SIGNATURE: &str = "skip_thought_signature_validator";

/// `request` made fit for a provider with `quirks`, for `model`, sent with
/// `key`.
pub fn adjust(quirks: &Quirks, mut request: Value, model: &str, key: &str) -> Value {
    if let Some(messages) = request.get("messages") {
        let adjusted = messages_for(quirks, messages);
        request["messages"] = adjusted;
    }
    if let Some(body) = request.as_object_mut() {
        body.insert("model".into(), model.into());
        apply(quirks, key, body);
    }
    request
}

fn messages_for(quirks: &Quirks, messages: &Value) -> Value {
    let Some(list) = messages.as_array() else {
        return messages.clone();
    };
    list.iter()
        .map(|message| {
            let mut message = message.clone();
            if quirks.strict_messages {
                message = whitelisted(&message);
            }
            if quirks.flatten_content
                && let Some(parts) = message["content"].as_array()
                && parts.iter().all(|p| p["type"] != "image_url")
            {
                message["content"] = flatten(parts).into();
            }
            if quirks.thought_signatures
                && let Some(calls) = message.get_mut("tool_calls").and_then(Value::as_array_mut)
            {
                for call in calls {
                    if call["extra_content"]["google"]["thought_signature"].is_null() {
                        call["extra_content"] =
                            json!({"google": {"thought_signature": SKIP_SIGNATURE}});
                    }
                }
            }
            message
        })
        .collect()
}

fn flatten(parts: &[Value]) -> String {
    parts
        .iter()
        .filter_map(|p| p.as_str().or_else(|| p.get("text")?.as_str()))
        .collect()
}

fn whitelisted(message: &Value) -> Value {
    let mut out = Map::new();
    for key in ["role", "content", "name", "tool_call_id", "tool_calls"] {
        if let Some(v) = message.get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    if let Some(Value::Array(calls)) = out.get_mut("tool_calls") {
        for call in calls {
            *call = json!({
                "id": call["id"],
                "type": "function",
                "function": {
                    "name": call["function"]["name"],
                    "arguments": call["function"]["arguments"],
                },
            });
        }
    }
    Value::Object(out)
}

fn strip_keys(schema: &mut Value) {
    match schema {
        Value::Object(map) => {
            map.remove("$schema");
            map.remove("additionalProperties");
            map.values_mut().for_each(strip_keys);
        }
        Value::Array(items) => items.iter_mut().for_each(strip_keys),
        _ => {}
    }
}

fn apply(quirks: &Quirks, key: &str, body: &mut Map<String, Value>) {
    for name in &quirks.drop_params {
        body.remove(name);
    }
    if quirks.strip_schema_keys
        && let Some(Value::Array(tools)) = body.get_mut("tools")
    {
        for tool in tools {
            if let Some(parameters) = tool.pointer_mut("/function/parameters") {
                strip_keys(parameters);
            }
        }
    }
    let has_tools = body
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|t| !t.is_empty());
    if quirks.force_single_tool_call && has_tools {
        body.insert("parallel_tool_calls".into(), false.into());
    }
    if quirks.stop_array
        && let Some(stop) = body.get_mut("stop")
        && stop.is_string()
    {
        *stop = json!([stop]);
    }
    if quirks.max_completion_tokens
        && let Some(n) = body.remove("max_tokens")
    {
        body.insert("max_completion_tokens".into(), n);
    }
    for field in ["max_tokens", "max_completion_tokens"] {
        if let Some(n) = body.get(field).and_then(Value::as_u64) {
            let capped = n
                .max(quirks.min_output_tokens.unwrap_or(0))
                .min(quirks.max_output_tokens.unwrap_or(u64::MAX));
            body.insert(field.into(), capped.into());
        }
    }
    if quirks.safety_identifier {
        let digest = Sha256::digest(key.as_bytes());
        let id: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        body.insert("safety_identifier".into(), id.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_gets_the_providers_adjustments_and_its_model() {
        let quirks = Quirks {
            drop_params: vec!["seed".into()],
            strip_schema_keys: true,
            stop_array: true,
            max_output_tokens: Some(10),
            ..Quirks::default()
        };
        let body = json!({
            "model": "tier/medium",
            "seed": 1, "stop": "x", "max_tokens": 50,
            "tools": [{"function": {"parameters": {
                "$schema": "s", "properties": {"a": {"additionalProperties": false}},
            }}}],
        });
        assert_eq!(
            adjust(&quirks, body, "llama", "key"),
            json!({
                "model": "llama",
                "stop": ["x"], "max_tokens": 10,
                "tools": [{"function": {"parameters": {"properties": {"a": {}}}}}],
            })
        );
    }

    #[test]
    fn messages_are_flattened_whitelisted_and_signed() {
        let quirks = Quirks {
            flatten_content: true,
            strict_messages: true,
            thought_signatures: true,
            max_completion_tokens: true,
            ..Quirks::default()
        };
        let out = adjust(
            &quirks,
            json!({"max_tokens": 5, "messages": [
                {"role": "user", "content": [{"type": "text", "text": "a"}], "reasoning": "x"},
                {"role": "assistant", "tool_calls": [{"id": "1", "function": {"name": "f", "arguments": "{}"}}]},
            ]}),
            "m",
            "k",
        );
        assert_eq!(out["messages"][0], json!({"role": "user", "content": "a"}));
        assert_eq!(
            out["messages"][1]["tool_calls"][0]["extra_content"]["google"]["thought_signature"],
            SKIP_SIGNATURE
        );
        assert_eq!(out["max_completion_tokens"], 5);
        assert!(out.get("max_tokens").is_none());
    }

    #[test]
    fn a_safety_identifier_is_the_hash_of_the_key() {
        let quirks = Quirks {
            safety_identifier: true,
            ..Quirks::default()
        };
        let out = adjust(&quirks, json!({}), "m", "abc");
        assert_eq!(
            out["safety_identifier"],
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
