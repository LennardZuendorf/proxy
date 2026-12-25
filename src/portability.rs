//! One answer to "may this request's history be replayed on another target?"
use serde_json::{Map, Value};

/// History that points at state the first provider holds.
pub(crate) fn stored(payload: &Map<String, Value>) -> bool {
    ["previous_response_id", "conversation"]
        .iter()
        .any(|key| payload.get(*key).is_some_and(|v| !v.is_null()))
        || payload.get("store") == Some(&Value::Bool(true))
        || payload
            .get("input")
            .and_then(Value::as_array)
            .is_some_and(|items| items.iter().any(|item| item["type"] == "item_reference"))
}

// Tool and thinking blocks (server and MCP variants too) belong to one provider.
fn provider_bound(value: &Value) -> bool {
    match value {
        Value::Array(values) => values.iter().any(provider_bound),
        Value::Object(object) => {
            object
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| {
                    ["tool_use", "tool_result", "thinking"]
                        .iter()
                        .any(|suffix| kind.ends_with(suffix))
                })
                || object.values().any(provider_bound)
        }
        _ => false,
    }
}

/// Responses history moves when it is self-contained: no stored references, no
/// encrypted items, and every tool result follows its call. Messages history
/// moves within a provider, and to another one only without tool or thinking blocks.
pub(crate) fn portable(payload: &Map<String, Value>, same_provider: bool) -> bool {
    // A stored prompt may not exist elsewhere, though it is not stored history.
    if stored(payload) || payload.get("prompt").is_some_and(|v| !v.is_null()) {
        return false;
    }
    let Some(input) = payload.get("input") else {
        return payload
            .get("messages")
            .is_some_and(|v| v.is_array() && (same_provider || !provider_bound(v)));
    };
    if input.is_string() {
        return true;
    }
    let Some(items) = input.as_array() else {
        return false;
    };
    let mut calls = std::collections::HashSet::new();
    for item in items {
        // Reasoning, compaction or anything else that only its provider can open.
        if item.get("encrypted_content").is_some_and(|v| !v.is_null()) {
            return false;
        }
        match item["type"].as_str() {
            Some("function_call" | "custom_tool_call") => {
                if let Some(id) = item["call_id"].as_str() {
                    calls.insert(id);
                }
            }
            Some("function_call_output" | "custom_tool_call_output")
                if !item["call_id"]
                    .as_str()
                    .is_some_and(|id| calls.contains(id)) =>
            {
                return false;
            }
            _ => {}
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn payload(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn responses_self_contained_history_moves() {
        for input in [
            json!("hello"),
            json!([
                {"type":"function_call","call_id":"a","name":"f","arguments":"{}"},
                {"type":"function_call_output","call_id":"a","output":"ok"},
            ]),
            json!([
                {"type":"custom_tool_call","call_id":"b","name":"f","input":"x"},
                {"type":"custom_tool_call_output","call_id":"b","output":"ok"},
            ]),
            json!([{"type":"reasoning","summary":[],"encrypted_content":null}]),
        ] {
            let p = payload(json!({"input": input, "store": false}));
            assert!(portable(&p, true), "{p:?}");
            assert!(portable(&p, false), "{p:?}");
        }
    }

    #[test]
    fn responses_bound_history_stays() {
        for body in [
            json!({"input":"hi","previous_response_id":"r"}),
            json!({"input":"hi","conversation":"c"}),
            json!({"input":"hi","prompt":{"id":"p"}}),
            json!({"input":"hi","store":true}),
            json!({"input":[{"type":"item_reference","id":"m"}]}),
            json!({"input":[{"type":"reasoning","encrypted_content":"opaque"}]}),
            json!({"input":[{"type":"compaction","encrypted_content":"opaque"}]}),
            json!({"input":["hi", {"type":"future_item","encrypted_content":"opaque"}]}),
            json!({"input":[{"type":"function_call_output","call_id":"a","output":"ok"}]}),
            json!({"input":[{"type":"custom_tool_call_output","call_id":"a","output":"ok"}]}),
            json!({}),
        ] {
            let p = payload(body);
            assert!(!portable(&p, true), "{p:?}");
            assert!(!portable(&p, false), "{p:?}");
        }
    }

    #[test]
    fn messages_tools_move_only_within_provider() {
        for block in [
            json!({"type":"tool_use","id":"a","name":"f","input":{}}),
            json!({"type":"tool_result","tool_use_id":"a","content":"ok"}),
            json!({"type":"thinking","thinking":"t","signature":"s"}),
            json!({"type":"redacted_thinking","data":"d"}),
        ] {
            let p = payload(json!({"messages":[{"role":"assistant","content":[block]}]}));
            assert!(portable(&p, true), "{p:?}");
            assert!(!portable(&p, false), "{p:?}");
        }
        let text = payload(json!({"messages":[{"role":"user","content":"hi"}]}));
        assert!(portable(&text, false));
    }
}
