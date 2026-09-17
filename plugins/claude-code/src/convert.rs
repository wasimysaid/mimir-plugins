//! Translation of Mimir model requests into Claude Code `stream-json` stdin
//! records, plus the fixed part of the CLI argv. Pure protocol logic, tested
//! on the host; the SDK glue only maps host types onto these DTOs.

use serde_json::{Value, json};

/// MCP server name the bridge serves Mimir's tools under.
pub const MCP_SERVER: &str = "claude-bridge";

/// The MCP name Claude Code sees for a Mimir tool.
#[must_use]
pub fn mcp_tool_name(name: &str) -> String {
    format!("mcp__{MCP_SERVER}__{name}")
}

/// The Mimir tool name behind an MCP tool name, if prefixed as expected.
#[must_use]
pub fn strip_mcp_tool_name(name: &str) -> Option<&str> {
    name.strip_prefix(&format!("mcp__{MCP_SERVER}__"))
}

/// A subset of Mimir content blocks the bridge consumes.
#[derive(Clone, Debug, PartialEq)]
pub enum BridgeBlock {
    /// Model-visible text.
    Text(String),
    /// Display-only text; never sent to the model.
    DisplayText(String),
    /// Base64 image.
    Image { media_type: String, data: String },
    /// A tool call the model made.
    ToolCall {
        id: String,
        name: String,
        arguments: Value,
    },
    /// Provider thinking; dropped when rebuilding history for a new turn.
    Thinking(String),
}

/// Mimir message content: either plain text or structured blocks.
#[derive(Clone, Debug, PartialEq)]
pub enum BridgeContent {
    Text(String),
    Blocks(Vec<BridgeBlock>),
}

/// One tool result Mimir executed for a call the bridge emitted.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolResultData {
    pub tool_call_id: String,
    pub content: BridgeContent,
    pub is_error: bool,
}

/// The subset of Mimir conversation messages the bridge needs.
#[derive(Clone, Debug, PartialEq)]
pub enum BridgeMessage {
    User { content: BridgeContent },
    Assistant { content: Vec<BridgeBlock> },
    ToolResult(Box<ToolResultData>),
}

/// A tool definition Mimir offered the model.
#[derive(Clone, Debug, PartialEq)]
pub struct BridgeTool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

/// Reasoning effort Mimir requested, mapped to a Claude Code flag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effort {
    /// `--thinking disabled`
    Disabled,
    /// `--effort <level>`
    Level(&'static str),
}

/// Map a Mimir reasoning-effort level onto the CLI.
#[must_use]
pub fn cli_effort(level: &str) -> Option<Effort> {
    match level {
        "off" => Some(Effort::Disabled),
        "minimal" | "low" => Some(Effort::Level("low")),
        "medium" => Some(Effort::Level("medium")),
        "high" => Some(Effort::Level("high")),
        "xhigh" => Some(Effort::Level("xhigh")),
        "max" => Some(Effort::Level("max")),
        _ => None,
    }
}

fn user_text(content: &BridgeContent) -> String {
    match content {
        BridgeContent::Text(text) => text.clone(),
        BridgeContent::Blocks(blocks) => {
            let texts: Vec<_> = blocks
                .iter()
                .filter_map(|block| match block {
                    BridgeBlock::Text(text) | BridgeBlock::DisplayText(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            texts.join("\n")
        }
    }
}

/// Blocks Claude Code accepts in user or tool-result content.
fn claude_content_blocks(content: &BridgeContent) -> Vec<Value> {
    match content {
        BridgeContent::Text(text) => vec![json!({ "type": "text", "text": text })],
        BridgeContent::Blocks(blocks) => blocks
            .iter()
            .filter_map(|block| match block {
                BridgeBlock::Text(text) => Some(json!({ "type": "text", "text": text })),
                BridgeBlock::Image { media_type, data } => Some(json!({
                    "type": "image",
                    "source": { "type": "base64", "media_type": media_type, "data": data },
                })),
                BridgeBlock::DisplayText(_)
                | BridgeBlock::ToolCall { .. }
                | BridgeBlock::Thinking(_) => None,
            })
            .collect(),
    }
}

fn user_record(content: Value) -> Value {
    json!({ "type": "user", "message": { "role": "user", "content": content } })
}

fn assistant_record(content: Value) -> Value {
    json!({ "type": "assistant", "message": { "role": "assistant", "content": content } })
}

fn tool_result_block(result: &ToolResultData) -> Value {
    json!({
        "type": "tool_result",
        "tool_use_id": result.tool_call_id,
        "content": claude_content_blocks(&result.content),
        "is_error": result.is_error,
    })
}

/// Convert one Mimir assistant message into Claude blocks. Thinking and
/// display-only text are dropped: injected history only needs the text and
/// tool_use pairs the API requires, and thinking signatures from another
/// provider would be rejected anyway.
fn assistant_blocks(blocks: &[BridgeBlock]) -> Vec<Value> {
    blocks
        .iter()
        .filter_map(|block| match block {
            BridgeBlock::Text(text) => Some(json!({ "type": "text", "text": text })),
            BridgeBlock::ToolCall {
                id,
                name,
                arguments,
            } => Some(json!({
                "type": "tool_use",
                "id": id,
                "name": mcp_tool_name(name),
                "input": arguments,
            })),
            BridgeBlock::DisplayText(_) | BridgeBlock::Image { .. } | BridgeBlock::Thinking(_) => {
                None
            }
        })
        .collect()
}

/// Convert a full Mimir conversation into Claude Code `stream-json` stdin
/// records, one JSON value per line. Consecutive tool results merge into a
/// single user message, which is the shape Claude Code's tool pairing
/// expects; an assistant message whose blocks were all dropped keeps a
/// placeholder so its tool results still pair correctly.
#[must_use]
pub fn claude_stdin_records(messages: &[BridgeMessage]) -> Vec<Value> {
    let mut records = Vec::with_capacity(messages.len());
    let mut pending_results: Vec<Value> = Vec::new();
    for message in messages {
        match message {
            BridgeMessage::User { content } => {
                flush_results(&mut records, &mut pending_results);
                match content {
                    BridgeContent::Text(text) if !text.trim().is_empty() => {
                        records.push(user_record(json!(text)));
                    }
                    BridgeContent::Blocks(blocks) if blocks.is_empty() => {
                        records.push(user_record(json!("[empty]")));
                    }
                    BridgeContent::Blocks(blocks) => {
                        let converted = claude_content_blocks(content);
                        if converted.is_empty() {
                            records.push(user_record(json!(user_text(content))));
                        } else {
                            let text = user_text(content);
                            let _ = blocks;
                            if text.trim().is_empty() {
                                records.push(user_record(json!("[empty]")));
                            } else {
                                records.push(user_record(Value::Array(converted)));
                            }
                        }
                    }
                    BridgeContent::Text(text) => {
                        records.push(user_record(json!("[empty]")));
                        let _ = text;
                    }
                }
            }
            BridgeMessage::Assistant { content } => {
                flush_results(&mut records, &mut pending_results);
                let blocks = assistant_blocks(content);
                if content.is_empty() {
                    // An aborted turn carries no assistant output; injecting a
                    // phantom reply would poison the prefix, so drop the slot.
                    continue;
                }
                if blocks.is_empty() {
                    records.push(assistant_record(json!([
                        { "type": "text", "text": "[incompatible content omitted]" }
                    ])));
                } else {
                    records.push(assistant_record(Value::Array(blocks)));
                }
            }
            BridgeMessage::ToolResult(result) => {
                pending_results.push(tool_result_block(result));
            }
        }
    }
    flush_results(&mut records, &mut pending_results);
    records
}

fn flush_results(records: &mut Vec<Value>, pending: &mut Vec<Value>) {
    if pending.is_empty() {
        return;
    }
    let blocks = pending.drain(..).collect::<Vec<_>>();
    records.push(user_record(Value::Array(blocks)));
}

/// What Mimir appended since the last assistant message: executed tool
/// results plus any user messages (steers) it injected mid-turn.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TurnInput {
    pub tool_results: Vec<ToolResultData>,
    pub steers: Vec<String>,
}

/// Extract the trailing turn input Mimir is asking the bridge to deliver to
/// the live Claude process. Scanning stops at the last assistant message;
/// interleaved results and steers keep their relative order.
#[must_use]
pub fn trailing_turn_input(messages: &[BridgeMessage]) -> TurnInput {
    let mut trailing: Vec<&BridgeMessage> = Vec::new();
    for message in messages.iter().rev() {
        match message {
            BridgeMessage::ToolResult(_) | BridgeMessage::User { .. } => trailing.push(message),
            BridgeMessage::Assistant { .. } => break,
        }
    }
    trailing.reverse();
    let mut input = TurnInput::default();
    for message in trailing {
        match message {
            BridgeMessage::ToolResult(result) => {
                input.tool_results.push((**result).clone());
            }
            BridgeMessage::User { content } => input.steers.push(user_text(content)),
            BridgeMessage::Assistant { .. } => unreachable!("scan stopped at assistants"),
        }
    }
    input
}

/// MCP `tools/call` result content blocks for one Mimir tool result.
#[must_use]
pub fn mcp_tool_content(content: &BridgeContent) -> Vec<Value> {
    claude_content_blocks(content)
        .into_iter()
        .map(|block| match block.get("source") {
            Some(source) => json!({
                "type": "image",
                "data": source["data"],
                "mimeType": source["media_type"],
            }),
            None => block,
        })
        .collect()
}

/// A user record for steering text written straight to Claude's stdin.
#[must_use]
pub fn steer_record(text: &str) -> Value {
    user_record(json!(text))
}

const DEFAULT_INSTRUCTIONS: &str = "You are Claude, a coding agent operating \
inside the Mimir harness through the claude-bridge provider. Work through the \
tools Mimir provides and answer the user's request.";

const TOOL_NAMING_NOTE: &str = "claude-bridge provider note: the harness tools \
described in your instructions are served to you as MCP tools. The tool named \
<name> is callable as mcp__claude-bridge__<name>; for example, mcp__claude-bridge__read_file \
is the tool named read_file. Call tools through those mcp__claude-bridge__ names. \
Mimir executes every tool, enforces permissions, and returns the results to you; \
never assume a tool ran unless its result came back.";

/// Compose the full `--system-prompt` value from Mimir's instructions and the
/// fixed bridge note explaining the MCP tool naming.
#[must_use]
pub fn system_prompt(stable: Option<&str>, request_local: Option<&str>) -> String {
    let mut parts: Vec<String> = Vec::new();
    let base = stable.unwrap_or(DEFAULT_INSTRUCTIONS);
    if !base.trim().is_empty() {
        parts.push(base.to_string());
    }
    if let Some(local) = request_local {
        if !local.trim().is_empty() {
            parts.push(local.to_string());
        }
    }
    if parts.is_empty() {
        parts.push(DEFAULT_INSTRUCTIONS.to_string());
    }
    parts.push(TOOL_NAMING_NOTE.to_string());
    parts.join("\n\n")
}

/// Build the Claude Code CLI argv for one turn. The bridge pins the hermetic
/// flags it depends on: no built-in tools, no filesystem MCP or settings, no
/// session files, and every tool allowed only through the bridge server.
#[must_use]
pub fn claude_args(
    cli_model: &str,
    mcp_url: &str,
    prompt: &str,
    effort: Option<Effort>,
) -> Vec<String> {
    let mcp_config = json!({
        "mcpServers": {
            MCP_SERVER: { "type": "http", "url": mcp_url },
        },
    });
    let mut args = vec![
        "-p".to_string(),
        "--verbose".to_string(),
        "--input-format".to_string(),
        "stream-json".to_string(),
        "--output-format".to_string(),
        "stream-json".to_string(),
        "--include-partial-messages".to_string(),
        "--tools".to_string(),
        String::new(),
        "--strict-mcp-config".to_string(),
        "--no-session-persistence".to_string(),
        "--setting-sources".to_string(),
        String::new(),
        "--allowedTools".to_string(),
        format!("mcp__{MCP_SERVER}"),
        "--mcp-config".to_string(),
        mcp_config.to_string(),
        "--model".to_string(),
        cli_model.to_string(),
        "--system-prompt".to_string(),
        prompt.to_string(),
    ];
    match effort {
        Some(Effort::Disabled) => {
            args.push("--thinking".to_string());
            args.push("disabled".to_string());
        }
        Some(Effort::Level(level)) => {
            args.push("--effort".to_string());
            args.push(level.to_string());
        }
        None => {}
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_user(text: &str) -> BridgeMessage {
        BridgeMessage::User {
            content: BridgeContent::Text(text.into()),
        }
    }

    fn tool_call(id: &str, name: &str) -> BridgeBlock {
        BridgeBlock::ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: json!({ "path": "x" }),
        }
    }

    #[test]
    fn plain_history_converts_to_user_and_assistant_records() {
        let messages = vec![
            text_user("hello"),
            BridgeMessage::Assistant {
                content: vec![BridgeBlock::Text("hi".into())],
            },
            text_user("bye"),
        ];
        let records = claude_stdin_records(&messages);
        assert_eq!(records.len(), 3);
        assert_eq!(records[0]["message"]["content"], json!("hello"));
        assert_eq!(
            records[1]["message"]["content"],
            json!([{ "type": "text", "text": "hi" }])
        );
        assert_eq!(records[2]["message"]["role"], json!("user"));
    }

    #[test]
    fn tool_round_pairs_and_merges_consecutive_results() {
        let messages = vec![
            text_user("read it"),
            BridgeMessage::Assistant {
                content: vec![
                    tool_call("toolu_1", "read_file"),
                    tool_call("toolu_2", "shell"),
                ],
            },
            BridgeMessage::ToolResult(Box::new(ToolResultData {
                tool_call_id: "toolu_1".into(),
                content: BridgeContent::Text("file body".into()),
                is_error: false,
            })),
            BridgeMessage::ToolResult(Box::new(ToolResultData {
                tool_call_id: "toolu_2".into(),
                content: BridgeContent::Text("boom".into()),
                is_error: true,
            })),
        ];
        let records = claude_stdin_records(&messages);
        assert_eq!(records.len(), 3);
        assert_eq!(
            records[1]["message"]["content"][0],
            json!({
                "type": "tool_use",
                "id": "toolu_1",
                "name": "mcp__claude-bridge__read_file",
                "input": { "path": "x" },
            })
        );
        let results = &records[2]["message"]["content"];
        assert_eq!(results.as_array().map(Vec::len), Some(2));
        assert_eq!(results[0]["tool_use_id"], json!("toolu_1"));
        assert_eq!(
            results[0]["content"],
            json!([{ "type": "text", "text": "file body" }])
        );
        assert_eq!(results[1]["is_error"], json!(true));
    }

    #[test]
    fn thinking_and_display_text_are_dropped_from_injected_history() {
        let messages = vec![BridgeMessage::Assistant {
            content: vec![
                BridgeBlock::Thinking("secret reasoning".into()),
                BridgeBlock::Text("answer".into()),
            ],
        }];
        let records = claude_stdin_records(&messages);
        let content = &records[0]["message"]["content"];
        assert_eq!(content.as_array().map(Vec::len), Some(1));
        assert_eq!(content[0]["text"], json!("answer"));
    }

    #[test]
    fn aborted_assistant_turn_is_dropped_not_phantomed() {
        let messages = vec![
            text_user("go"),
            BridgeMessage::Assistant { content: vec![] },
            text_user("again"),
        ];
        let records = claude_stdin_records(&messages);
        assert_eq!(records.len(), 2);
        assert_eq!(records[1]["message"]["content"], json!("again"));
    }

    #[test]
    fn assistant_with_only_dropped_content_keeps_a_placeholder() {
        let messages = vec![BridgeMessage::Assistant {
            content: vec![BridgeBlock::Thinking("gone".into())],
        }];
        let records = claude_stdin_records(&messages);
        let content = &records[0]["message"]["content"];
        assert_eq!(content[0]["text"], json!("[incompatible content omitted]"));
    }

    #[test]
    fn empty_user_text_gets_a_placeholder() {
        let records = claude_stdin_records(&[text_user("")]);
        assert_eq!(records[0]["message"]["content"], json!("[empty]"));
    }

    #[test]
    fn trailing_turn_input_collects_results_and_steers_in_order() {
        let messages = vec![
            text_user("task"),
            BridgeMessage::Assistant {
                content: vec![tool_call("toolu_1", "read_file")],
            },
            BridgeMessage::ToolResult(Box::new(ToolResultData {
                tool_call_id: "toolu_1".into(),
                content: BridgeContent::Text("body".into()),
                is_error: false,
            })),
            BridgeMessage::User {
                content: BridgeContent::Text("steer mid-turn".into()),
            },
        ];
        let input = trailing_turn_input(&messages);
        assert_eq!(input.tool_results.len(), 1);
        assert_eq!(input.tool_results[0].tool_call_id, "toolu_1");
        assert_eq!(input.steers, vec!["steer mid-turn".to_string()]);
    }

    #[test]
    fn trailing_turn_input_stops_at_assistant() {
        let messages = vec![
            text_user("earlier"),
            BridgeMessage::Assistant {
                content: vec![BridgeBlock::Text("x".into())],
            },
            text_user("latest"),
        ];
        let input = trailing_turn_input(&messages);
        assert!(input.tool_results.is_empty());
        assert_eq!(input.steers, vec!["latest".to_string()]);
    }

    #[test]
    fn mcp_tool_content_maps_text_and_images() {
        let content = BridgeContent::Blocks(vec![
            BridgeBlock::Text("out".into()),
            BridgeBlock::Image {
                media_type: "image/png".into(),
                data: "AAAA".into(),
            },
        ]);
        let blocks = mcp_tool_content(&content);
        assert_eq!(blocks[0], json!({ "type": "text", "text": "out" }));
        assert_eq!(
            blocks[1],
            json!({ "type": "image", "data": "AAAA", "mimeType": "image/png" })
        );
    }

    #[test]
    fn system_prompt_joins_instructions_with_tool_note() {
        let prompt = system_prompt(Some("be terse"), Some("extra rule"));
        assert!(prompt.starts_with("be terse\n\nextra rule\n\nclaude-bridge provider note:"));
        let fallback = system_prompt(None, None);
        assert!(fallback.contains("Mimir harness"));
        assert!(fallback.contains("mcp__claude-bridge__read_file"));
    }

    #[test]
    fn claude_args_pin_the_hermetic_bridge_flags() {
        let args = claude_args("claude-sonnet-5", "http://127.0.0.1:9/mcp", "sys", None);
        let flags = args.iter().position(|arg| arg == "--tools").unwrap();
        assert_eq!(args[flags + 1], "");
        assert!(args.contains(&"--strict-mcp-config".to_string()));
        assert!(args.contains(&"--no-session-persistence".to_string()));
        assert!(args.contains(&"mcp__claude-bridge".to_string()));
        let config = args.iter().position(|arg| arg == "--mcp-config").unwrap();
        let parsed: Value = serde_json::from_str(&args[config + 1]).unwrap();
        assert_eq!(
            parsed["mcpServers"]["claude-bridge"],
            json!({ "type": "http", "url": "http://127.0.0.1:9/mcp" })
        );
        assert!(args.windows(2).any(|w| w == ["--model", "claude-sonnet-5"]));
        assert!(!args.iter().any(|arg| arg == "--effort"));
    }

    #[test]
    fn effort_maps_mimir_levels_onto_cli_flags() {
        assert_eq!(cli_effort("off"), Some(Effort::Disabled));
        assert_eq!(cli_effort("minimal"), Some(Effort::Level("low")));
        assert_eq!(cli_effort("xhigh"), Some(Effort::Level("xhigh")));
        assert_eq!(cli_effort("bogus"), None);
        let args = claude_args("m", "u", "s", Some(Effort::Level("high")));
        assert!(args.windows(2).any(|w| w == ["--effort", "high"]));
        let args = claude_args("m", "u", "s", Some(Effort::Disabled));
        assert!(args.windows(2).any(|w| w == ["--thinking", "disabled"]));
    }

    #[test]
    fn mcp_names_round_trip() {
        assert_eq!(mcp_tool_name("read_file"), "mcp__claude-bridge__read_file");
        assert_eq!(
            strip_mcp_tool_name("mcp__claude-bridge__read_file"),
            Some("read_file")
        );
        assert_eq!(strip_mcp_tool_name("mcp__other__read_file"), None);
        assert_eq!(strip_mcp_tool_name("read_file"), None);
    }
}
