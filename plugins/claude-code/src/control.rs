//! The line protocol between the plugin and the node shim it spawns. The
//! shim owns the localhost HTTP MCP server Claude Code connects to; this
//! protocol carries tool definitions down and tool calls and results back.

use crate::convert::{BridgeTool, ToolResultData, mcp_tool_content};
use serde_json::{Value, json};

/// Messages the shim reports on its stdout.
#[derive(Clone, Debug, PartialEq)]
pub enum ShimMessage {
    /// The HTTP server is listening; carries the port.
    Ready { port: u16 },
    /// Claude Code invoked a tool. `tool_use_id` matches the `toolu_…` id the
    /// bridge streamed to Mimir.
    Call {
        tool_use_id: String,
        name: String,
        arguments: Value,
    },
    /// A shim diagnostic.
    Log(String),
}

/// Parse one shim stdout line.
#[must_use]
pub fn parse_shim_line(line: &str) -> Option<ShimMessage> {
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    match value.get("type").and_then(Value::as_str)? {
        "ready" => Some(ShimMessage::Ready {
            port: value.get("port").and_then(Value::as_u64)? as u16,
        }),
        "call" => Some(ShimMessage::Call {
            tool_use_id: value.get("toolUseId").and_then(Value::as_str)?.to_string(),
            name: value.get("name").and_then(Value::as_str)?.to_string(),
            arguments: value.get("arguments").cloned().unwrap_or_else(|| json!({})),
        }),
        "log" => Some(ShimMessage::Log(
            value
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        )),
        _ => None,
    }
}

/// The configure line announcing this turn's tool catalog to the shim.
#[must_use]
pub fn tools_line(tools: &[BridgeTool]) -> String {
    let tools: Vec<Value> = tools
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "inputSchema": tool.input_schema,
            })
        })
        .collect();
    json!({ "type": "tools", "tools": tools }).to_string()
}

/// The line resolving one pending tool call with Mimir's executed result.
#[must_use]
pub fn resolve_line(result: &ToolResultData) -> String {
    json!({
        "type": "resolve",
        "toolUseId": result.tool_call_id,
        "content": mcp_tool_content(&result.content),
        "isError": result.is_error,
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::BridgeContent;

    #[test]
    fn ready_and_call_lines_round_trip() {
        assert_eq!(
            parse_shim_line(r#"{"type":"ready","port":39281}"#),
            Some(ShimMessage::Ready { port: 39_281 })
        );
        let call = parse_shim_line(
            r#"{"type":"call","toolUseId":"toolu_01","name":"read_file","arguments":{"path":"a"}}"#,
        );
        assert_eq!(
            call,
            Some(ShimMessage::Call {
                tool_use_id: "toolu_01".into(),
                name: "read_file".into(),
                arguments: json!({ "path": "a" }),
            })
        );
        assert_eq!(
            parse_shim_line(r#"{"type":"log","message":"mcp connected"}"#),
            Some(ShimMessage::Log("mcp connected".into()))
        );
    }

    #[test]
    fn malformed_lines_are_ignored() {
        assert_eq!(parse_shim_line(""), None);
        assert_eq!(parse_shim_line("not json"), None);
        assert_eq!(parse_shim_line(r#"{"type":"nope"}"#), None);
        assert_eq!(parse_shim_line(r#"{"type":"ready"}"#), None);
    }

    #[test]
    fn tools_line_carries_definitions_verbatim() {
        let tools = vec![BridgeTool {
            name: "read_file".into(),
            description: "Read a file".into(),
            input_schema: json!({ "type": "object", "properties": { "path": { "type": "string" } } }),
        }];
        let line: Value = serde_json::from_str(&tools_line(&tools)).unwrap();
        assert_eq!(line["type"], json!("tools"));
        assert_eq!(line["tools"][0]["name"], json!("read_file"));
        assert_eq!(line["tools"][0]["inputSchema"]["type"], json!("object"));
    }

    #[test]
    fn resolve_line_carries_result_content_and_error_flag() {
        let result = ToolResultData {
            tool_call_id: "toolu_9".into(),
            content: BridgeContent::Text("done".into()),
            is_error: true,
        };
        let line: Value = serde_json::from_str(&resolve_line(&result)).unwrap();
        assert_eq!(line["type"], json!("resolve"));
        assert_eq!(line["toolUseId"], json!("toolu_9"));
        assert_eq!(line["content"], json!([{ "type": "text", "text": "done" }]));
        assert_eq!(line["isError"], json!(true));
    }
}
