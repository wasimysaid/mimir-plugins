#[cfg(any(
    not(any(feature = "model", feature = "child", feature = "mcp")),
    all(feature = "model", feature = "child"),
    all(feature = "model", feature = "mcp"),
    all(feature = "child", feature = "mcp")
))]
compile_error!("select exactly one focused Service probe feature");

#[cfg(feature = "model")]
#[path = "model.rs"]
mod work;
#[cfg(feature = "child")]
#[path = "child.rs"]
mod work;
#[cfg(feature = "mcp")]
#[path = "mcp.rs"]
mod work;

use mimir_plugin_sdk::raw::{agent_handlers, agent_types as ai, presentation, tool_catalog};
use mimir_plugin_sdk::{CallContext, Plugin, Tools};
use serde_json::json;

struct Probe {
    _tools: tool_catalog::Registration,
}

use mimir_plugin_sdk::json::encode as wire;

impl Plugin for Probe {
    async fn activate(_: &CallContext) -> Result<Self, String> {
        let tools = tool_catalog::publish(vec![tool_catalog::Contribution {
            callback: agent_handlers::AgentInterceptor::new("probe"),
            descriptor: tool_catalog::Descriptor {
                name: "service_probe".into(),
                summary: "Run the installed focused live Service verification once.".into(),
                usage: "Call once with an empty object. Report the exact returned evidence.".into(),
                input_schema: wire(
                    json!({"type":"object","properties":{},"additionalProperties":false}),
                ),
                examples: vec![],
                recovery: "Report failure; do not silently substitute another tool.".into(),
                permission_level: tool_catalog::PermissionLevel::ReadOnly,
                use_scope: tool_catalog::UseScope::AllModes,
                presentation: ai::ToolPresentation {
                    title: "Service probe".into(),
                    display_kind: presentation::ToolDisplayKind::Generic,
                    summary: None,
                    locations: vec![],
                    result_state: presentation::ToolResultState::Normal,
                    preview: presentation::ToolPreviewPolicy::Full,
                    subagent: None,
                },
            },
            expected_generation: None,
            pin_predecessor: false,
        }])
        .map_err(|error| format!("register focused Service fixture: {error}"))?;
        Ok(Self { _tools: tools })
    }
}

impl Tools for Probe {
    async fn intercept_tool_execution(
        &self,
        context: &CallContext,
        _: &str,
        _: ai::ToolExecution,
    ) -> Result<ai::ToolResult, String> {
        let result = work::run(context).await;
        Ok(ai::ToolResult {
            is_error: result.is_err(),
            content: result.unwrap_or_else(|error| error),
            model_content: None,
            display_content: vec![],
            metadata: None,
            output_profile: wire(json!({"profile":"generic"})),
            presentation: None,
            retry_policy: ai::ToolRetryPolicy::Retryable,
            model_guidance: None,
        })
    }
}

mimir_plugin_sdk::export!(Probe, tools);
