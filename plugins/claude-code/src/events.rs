//! Translation of Claude Code `stream-json` output records into Mimir model
//! stream events, plus usage and stop-reason mapping. Event shapes mirror what
//! the installed CLI emits with `--include-partial-messages`; the fixtures in
//! the tests were captured from real runs.

use serde_json::Value;

/// One Mimir `model-stream-event`, in the shape the SDK glue emits.
#[derive(Clone, Debug, PartialEq)]
pub enum MimirEvent {
    MessageStart {
        id: String,
        model: String,
    },
    ContentBlockStart {
        index: u64,
        block_type: String,
        id: Option<String>,
        name: Option<String>,
    },
    TextDelta {
        index: u64,
        text: String,
    },
    InputJsonDelta {
        index: u64,
        partial_json: String,
    },
    ThinkingDelta {
        index: u64,
        thinking: String,
    },
    ThinkingSignatureDelta {
        index: u64,
        signature: String,
    },
    ContentBlockStop {
        index: u64,
    },
    MessageDelta {
        stop_reason: Option<&'static str>,
        usage: Option<Usage>,
    },
    MessageStop,
    Ping,
}

/// Token usage for one assistant message.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub total_tokens: u64,
}

/// Map an Anthropic stop reason onto Mimir's stop-reason names.
#[must_use]
pub fn stop_reason_from_cc(reason: &str) -> Option<&'static str> {
    match reason {
        "end_turn" | "pause_turn" => Some("end_turn"),
        "tool_use" => Some("tool_use"),
        "max_tokens" => Some("max_tokens"),
        "stop_sequence" => Some("stop_sequence"),
        "refusal" => Some("content_filter"),
        _ => None,
    }
}

/// Extract token usage from a Claude Code usage object.
#[must_use]
pub fn usage_from_cc(usage: &Value) -> Option<Usage> {
    if !usage.is_object() {
        return None;
    }
    let field = |name: &str| usage.get(name).and_then(Value::as_u64).unwrap_or(0);
    let input = field("input_tokens");
    let output = field("output_tokens");
    let cache_read = field("cache_read_input_tokens");
    let cache_write = field("cache_creation_input_tokens");
    let reasoning = usage
        .get("output_tokens_details")
        .and_then(|details| details.get("thinking_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    Some(Usage {
        input_tokens: input,
        output_tokens: output,
        reasoning_tokens: reasoning,
        cache_read_tokens: cache_read,
        cache_write_tokens: cache_write,
        total_tokens: input + output + cache_read + cache_write + reasoning,
    })
}

/// Usage snapshot from a full `assistant` stdout record.
#[must_use]
pub fn assistant_usage(record: &Value) -> Option<Usage> {
    record
        .get("message")
        .and_then(|message| message.get("usage"))
        .and_then(usage_from_cc)
}

fn string_field<'a>(value: &'a Value, field: &str) -> Option<&'a str> {
    value.get(field).and_then(Value::as_str)
}

/// Translate one `stream_event` payload into a Mimir event. Tool names are
/// stripped of the bridge's MCP prefix so Mimir sees its own tool names.
/// Unknown events return `None` and are skipped.
#[must_use]
pub fn translate(event: &Value) -> Option<MimirEvent> {
    let kind = string_field(event, "type")?;
    match kind {
        "message_start" => {
            let message = event.get("message")?;
            Some(MimirEvent::MessageStart {
                id: string_field(message, "id")?.to_string(),
                model: string_field(message, "model")?.to_string(),
            })
        }
        "content_block_start" => {
            let index = event.get("index").and_then(Value::as_u64)?;
            let block = event.get("content_block")?;
            match string_field(block, "type")? {
                "text" => Some(MimirEvent::ContentBlockStart {
                    index,
                    block_type: "text".into(),
                    id: None,
                    name: None,
                }),
                "thinking" | "redacted_thinking" => Some(MimirEvent::ContentBlockStart {
                    index,
                    block_type: "thinking".into(),
                    id: None,
                    name: None,
                }),
                "tool_use" => {
                    let name = string_field(block, "name")?;
                    let stripped = crate::convert::strip_mcp_tool_name(name)
                        .unwrap_or(name)
                        .to_string();
                    Some(MimirEvent::ContentBlockStart {
                        index,
                        block_type: "tool_use".into(),
                        id: string_field(block, "id").map(str::to_string),
                        name: Some(stripped),
                    })
                }
                _ => None,
            }
        }
        "content_block_delta" => {
            let index = event.get("index").and_then(Value::as_u64)?;
            let delta = event.get("delta")?;
            match string_field(delta, "type")? {
                "text_delta" => Some(MimirEvent::TextDelta {
                    index,
                    text: string_field(delta, "text")?.to_string(),
                }),
                "input_json_delta" => Some(MimirEvent::InputJsonDelta {
                    index,
                    partial_json: string_field(delta, "partial_json")?.to_string(),
                }),
                "thinking_delta" => Some(MimirEvent::ThinkingDelta {
                    index,
                    thinking: string_field(delta, "thinking")?.to_string(),
                }),
                "signature_delta" => Some(MimirEvent::ThinkingSignatureDelta {
                    index,
                    signature: string_field(delta, "signature")?.to_string(),
                }),
                _ => None,
            }
        }
        "content_block_stop" => Some(MimirEvent::ContentBlockStop {
            index: event.get("index").and_then(Value::as_u64)?,
        }),
        "message_delta" => {
            let delta = event.get("delta")?;
            let stop_reason = string_field(delta, "stop_reason").and_then(stop_reason_from_cc);
            let usage = event.get("usage").and_then(usage_from_cc);
            Some(MimirEvent::MessageDelta { stop_reason, usage })
        }
        "message_stop" => Some(MimirEvent::MessageStop),
        "ping" => Some(MimirEvent::Ping),
        _ => None,
    }
}

/// The MCP connection state the `system/init` record reports for the bridge
/// server, as `(server, status)`.
#[must_use]
pub fn mcp_server_status(init_record: &Value) -> Vec<(String, String)> {
    init_record
        .get("mcp_servers")
        .and_then(Value::as_array)
        .map(|servers| {
            servers
                .iter()
                .filter_map(|server| {
                    Some((
                        string_field(server, "name")?.to_string(),
                        string_field(server, "status")?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Failure text for a `result` record that ended the run in error, if any.
#[must_use]
pub fn result_failure(record: &Value) -> Option<String> {
    let is_error = record
        .get("is_error")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let subtype = string_field(record, "subtype").unwrap_or("success");
    if !is_error && subtype == "success" {
        return None;
    }
    let text = string_field(record, "result").unwrap_or_default();
    Some(if text.is_empty() {
        format!("claude run failed ({subtype})")
    } else {
        format!("claude run failed ({subtype}): {text}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn translates_text_stream_events() {
        assert_eq!(
            translate(&json!({
                "type": "message_start",
                "message": { "id": "msg_1", "model": "claude-sonnet-5", "role": "assistant" },
            })),
            Some(MimirEvent::MessageStart {
                id: "msg_1".into(),
                model: "claude-sonnet-5".into(),
            })
        );
        assert_eq!(
            translate(&json!({
                "type": "content_block_start", "index": 0,
                "content_block": { "type": "text", "text": "" },
            })),
            Some(MimirEvent::ContentBlockStart {
                index: 0,
                block_type: "text".into(),
                id: None,
                name: None,
            })
        );
        assert_eq!(
            translate(&json!({
                "type": "content_block_delta", "index": 0,
                "delta": { "type": "text_delta", "text": "hi" },
            })),
            Some(MimirEvent::TextDelta {
                index: 0,
                text: "hi".into()
            })
        );
        assert_eq!(
            translate(&json!({ "type": "content_block_stop", "index": 0 })),
            Some(MimirEvent::ContentBlockStop { index: 0 })
        );
    }

    #[test]
    fn translates_tool_use_blocks_with_stripped_names() {
        assert_eq!(
            translate(&json!({
                "type": "content_block_start", "index": 1,
                "content_block": {
                    "type": "tool_use",
                    "id": "toolu_01AbCdEfGhIjKlMnOpQrStUv",
                    "name": "mcp__claude-bridge__read_file",
                    "input": {},
                },
            })),
            Some(MimirEvent::ContentBlockStart {
                index: 1,
                block_type: "tool_use".into(),
                id: Some("toolu_01AbCdEfGhIjKlMnOpQrStUv".into()),
                name: Some("read_file".into()),
            })
        );
        assert_eq!(
            translate(&json!({
                "type": "content_block_delta", "index": 1,
                "delta": { "type": "input_json_delta", "partial_json": "{\"path\":" },
            })),
            Some(MimirEvent::InputJsonDelta {
                index: 1,
                partial_json: "{\"path\":".into(),
            })
        );
    }

    #[test]
    fn forwards_ping_events() {
        assert_eq!(
            translate(&json!({ "type": "ping" })),
            Some(MimirEvent::Ping)
        );
    }

    #[test]
    fn translates_thinking_events() {
        assert_eq!(
            translate(&json!({
                "type": "content_block_start", "index": 0,
                "content_block": { "type": "thinking", "thinking": "" },
            })),
            Some(MimirEvent::ContentBlockStart {
                index: 0,
                block_type: "thinking".into(),
                id: None,
                name: None,
            })
        );
        assert_eq!(
            translate(&json!({
                "type": "content_block_delta", "index": 0,
                "delta": { "type": "thinking_delta", "thinking": "hmm" },
            })),
            Some(MimirEvent::ThinkingDelta {
                index: 0,
                thinking: "hmm".into()
            })
        );
        assert_eq!(
            translate(&json!({
                "type": "content_block_delta", "index": 0,
                "delta": { "type": "signature_delta", "signature": "sig" },
            })),
            Some(MimirEvent::ThinkingSignatureDelta {
                index: 0,
                signature: "sig".into()
            })
        );
    }

    #[test]
    fn translates_message_delta_with_usage_and_stop_reason() {
        let event = translate(&json!({
            "type": "message_delta",
            "delta": { "stop_reason": "tool_use" },
            "usage": {
                "input_tokens": 2,
                "output_tokens": 77,
                "cache_read_input_tokens": 18656,
                "cache_creation_input_tokens": 8509,
                "output_tokens_details": { "thinking_tokens": 5 },
            },
        }));
        let MimirEvent::MessageDelta { stop_reason, usage } = event.unwrap() else {
            panic!("expected message delta");
        };
        assert_eq!(stop_reason, Some("tool_use"));
        let usage = usage.unwrap();
        assert_eq!(usage.input_tokens, 2);
        assert_eq!(usage.output_tokens, 77);
        assert_eq!(usage.cache_read_tokens, 18_656);
        assert_eq!(usage.cache_write_tokens, 8_509);
        assert_eq!(usage.reasoning_tokens, 5);
        assert_eq!(usage.total_tokens, 2 + 77 + 18_656 + 8_509 + 5);
    }

    #[test]
    fn message_stop_and_unknown_events() {
        assert_eq!(
            translate(&json!({ "type": "message_stop" })),
            Some(MimirEvent::MessageStop)
        );
        assert_eq!(translate(&json!({ "type": "weird_event" })), None);
        assert_eq!(
            translate(
                &json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "cite_delta" } })
            ),
            None
        );
        assert_eq!(translate(&json!({})), None);
    }

    #[test]
    fn stop_reasons_map_onto_mimir_names() {
        assert_eq!(stop_reason_from_cc("end_turn"), Some("end_turn"));
        assert_eq!(stop_reason_from_cc("tool_use"), Some("tool_use"));
        assert_eq!(stop_reason_from_cc("max_tokens"), Some("max_tokens"));
        assert_eq!(stop_reason_from_cc("refusal"), Some("content_filter"));
        assert_eq!(stop_reason_from_cc("pause_turn"), Some("end_turn"));
        assert_eq!(stop_reason_from_cc("weird"), None);
    }

    #[test]
    fn assistant_records_expose_usage_snapshots() {
        let record = json!({
            "type": "assistant",
            "message": {
                "content": [{ "type": "text", "text": "I'll read the file now." }],
                "usage": {
                    "input_tokens": 2,
                    "output_tokens": 4,
                    "cache_creation_input_tokens": 8854,
                    "cache_read_input_tokens": 0,
                },
            },
        });
        let usage = assistant_usage(&record).unwrap();
        assert_eq!(usage.output_tokens, 4);
        assert_eq!(usage.cache_write_tokens, 8_854);
        assert_eq!(usage.total_tokens, 8_860);
        assert_eq!(assistant_usage(&json!({ "type": "assistant" })), None);
    }

    #[test]
    fn result_failures_carry_subtype_and_text() {
        assert!(result_failure(&json!({ "subtype": "success", "is_error": false })).is_none());
        let failure = result_failure(&json!({
            "subtype": "error_during_execution",
            "is_error": true,
            "result": "api_error",
        }))
        .unwrap();
        assert_eq!(
            failure,
            "claude run failed (error_during_execution): api_error"
        );
        assert_eq!(
            result_failure(&json!({ "subtype": "error_during_execution", "is_error": true })),
            Some("claude run failed (error_during_execution)".into())
        );
    }

    #[test]
    fn init_record_mcp_status_is_readable() {
        let record = json!({
            "type": "system",
            "subtype": "init",
            "mcp_servers": [
                { "name": "claude-bridge", "status": "connected", "source": "dynamic" },
            ],
        });
        assert_eq!(
            mcp_server_status(&record),
            vec![("claude-bridge".to_string(), "connected".to_string())]
        );
        assert!(mcp_server_status(&json!({ "type": "system", "subtype": "init" })).is_empty());
    }
}
