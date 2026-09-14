use mimir_plugin_sdk::raw::{
    agent_handlers, agent_interception, agent_types as ai, plugin_runtime as runtime,
    plugin_state as state, prompt_context, tool_catalog,
};
use mimir_plugin_sdk::{CallContext, Plugin, Tools, TurnInput};
use serde_json::{Value, json};
use std::cell::RefCell;

use crate::document;

struct Memory {
    section: RefCell<Option<(prompt_context::Section, u64)>>,

    _tools: tool_catalog::Registration,
}
const KEY: &[u8] = b"MEMORY.md";

fn read() -> Result<Option<(u64, String)>, String> {
    state::get(state::StateScope::Global, KEY)
        .map_err(|error| format!("Memory storage: {error:?}"))?
        .map(|entry| {
            String::from_utf8(entry.value)
                .map(|text| (entry.revision, text))
                .map_err(|error| format!("MEMORY.md is not UTF-8: {error}"))
        })
        .transpose()
}

impl Memory {
    fn refresh(&self) -> Result<(), String> {
        let current = read()?;
        {
            let mut section = self.section.borrow_mut();
            match current {
                Some((revision, text)) => {
                    if section
                        .as_ref()
                        .is_some_and(|(_, known)| *known == revision)
                    {
                        return Ok(());
                    }
                    let content = document::prompt(&text);
                    if let Some((handle, known)) = section.as_mut() {
                        handle.update(&content, prompt_context::SectionStability::Stable, 20)?;
                        *known = revision;
                    } else {
                        let handle = prompt_context::add_section(
                            "memory",
                            &content,
                            prompt_context::SectionStability::Stable,
                            20,
                        )?;
                        *section = Some((handle, revision));
                    }
                }
                None => {
                    *section = None;
                }
            }
            Ok(())
        }
    }

    fn refresh_or_warn(&self, context: &CallContext) {
        if let Err(error) = self.refresh() {
            let _ = context.emit_diagnostic(runtime::Severity::Warning, "memory-prompt", &error);
        }
    }
}

// The public contract carries arbitrary JSON as an indexed tree.
use mimir_plugin_sdk::json::encode as to_wire;

impl Memory {
    fn write(&self, context: &CallContext, request: document::Write) -> Result<String, String> {
        let old = read()?;
        let revision = old.as_ref().map(|(revision, _)| *revision);
        let existing = old.as_ref().map_or("", |(_, text)| text.as_str());
        let updated = document::update(existing, request)?;
        if context.is_cancelled() {
            return Err("Memory write cancelled before committing.".into());
        }
        let message = if let Some(text) = updated {
            let revision = state::put(state::StateScope::Global, KEY, revision, text.as_bytes())
            .map_err(|error| {
                format!(
                    "Memory was not written: {error:?}. Read the latest document before retrying."
                )
            })?;
            format!(
                "Saved global MEMORY.md ({} bytes, revision {revision}). Survives session restart.",
                text.len()
            )
        } else {
            if let Some(revision) = revision {
                state::delete(state::StateScope::Global, KEY, revision)
                    .map_err(|error| format!("Memory was not deleted: {error:?}"))?;
            }
            "Deleted global MEMORY.md. There is no recovery copy; previous conversation messages remain.".into()
        };
        // A prompt refresh failure must never misreport a completed durable write.
        self.refresh_or_warn(context);
        Ok(message)
    }
}

fn contribution(
    name: &str,
    summary: &str,
    schema: Value,
    permission: tool_catalog::PermissionLevel,
) -> tool_catalog::Contribution {
    tool_catalog::Contribution {
        callback: agent_handlers::AgentInterceptor::new(name),
        descriptor: tool_catalog::Descriptor {
            name: name.into(),
            summary: summary.into(),
            usage: summary.into(),
            input_schema: to_wire(schema),
            examples: vec![],
            recovery:
                "Read the current document and correct the input; do not repeat a completed write."
                    .into(),
            permission_level: permission,
            use_scope: tool_catalog::UseScope::AllModes,
            presentation: ai::ToolPresentation {
                title: if name == "memory_read" {
                    "Read memory"
                } else {
                    "Update memory"
                }
                .into(),
                display_kind: if name == "memory_read" {
                    mimir_plugin_sdk::raw::presentation::ToolDisplayKind::FileRead
                } else {
                    mimir_plugin_sdk::raw::presentation::ToolDisplayKind::FileChange
                },
                summary: None,
                locations: vec![],
                result_state: mimir_plugin_sdk::raw::presentation::ToolResultState::Normal,
                preview: mimir_plugin_sdk::raw::presentation::ToolPreviewPolicy::Compact,
                subagent: None,
            },
        },
        expected_generation: None,
        pin_predecessor: false,
    }
}

impl Plugin for Memory {
    async fn activate(_: &CallContext) -> Result<Self, String> {
        let tools = tool_catalog::publish(vec![
            contribution(
                "memory_write",
                "Remember an explicit fact or source in global MEMORY.md. Default: append content. Use mode replace to replace the whole document, or mode delete with omitted or empty content to permanently forget all stored memory.",
                json!({
                    "type": "object", "properties": {
                        "content": {"type": "string", "description": "Markdown to remember; for mode delete, omit this field or use an empty string."},
                        "mode": {"type": "string", "enum": ["append", "replace", "delete"], "description": "Default append; replace overwrites the whole document; delete removes it permanently."}
                    }, "additionalProperties": false
                }),
                tool_catalog::PermissionLevel::Write,
            ),
            contribution(
                "memory_read",
                "Read the full durable global MEMORY.md, including facts from previous sessions. Takes no arguments.",
                json!({"type": "object", "properties": {}, "additionalProperties": false}),
                tool_catalog::PermissionLevel::ReadOnly,
            ),
        ])?;
        let plugin = Self {
            section: RefCell::new(None),
            _tools: tools,
        };
        plugin.refresh()?;
        agent_interception::register(
            agent_handlers::AgentInterceptor::new("refresh-memory"),
            agent_interception::Point::TurnInput,
            agent_interception::Placement::Normal,
        )
        .map_err(|error| format!("register memory refresh: {error}"))?;
        Ok(plugin)
    }
}

impl TurnInput for Memory {
    async fn intercept_turn_input(
        &self,
        context: &CallContext,
        _: &str,
        input: ai::TurnInput,
    ) -> Result<ai::TurnInputOutcome, String> {
        self.refresh_or_warn(context);
        Ok(ai::TurnInputOutcome::Continue(input))
    }
}

impl Tools for Memory {
    async fn intercept_tool_execution(
        &self,
        context: &CallContext,
        handler: &str,
        input: ai::ToolExecution,
    ) -> Result<ai::ToolResult, String> {
        let result = match handler {
            "memory_write" => mimir_plugin_sdk::json::from_wire(input.input)
                .and_then(|request| self.write(context, request)),
            "memory_read" => read().map(|entry| match entry {
                Some((revision, text)) => {
                    format!("Global MEMORY.md (revision {revision})\n\n{text}")
                }
                None => "Global MEMORY.md is empty; no facts have been stored.".into(),
            }),
            name => Err(format!("Unknown memory handler: {name}")),
        };
        let is_error = result.is_err();
        Ok(ai::ToolResult {
            content: result.unwrap_or_else(|error| error),
            model_content: None,
            is_error,
            metadata: None,
            output_profile: to_wire(json!({"profile": "generic"})),
            presentation: None,
            display_content: vec![],
            retry_policy: ai::ToolRetryPolicy::Retryable,
            model_guidance: None,
        })
    }
}

mimir_plugin_sdk::export!(Memory, tools, turn_input);
