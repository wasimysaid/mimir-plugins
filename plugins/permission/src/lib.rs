use mimir_plugin_sdk::raw::{agent_handlers, agent_interception, agent_types as types};
use mimir_plugin_sdk::{CallContext, Plugin, ToolPreExecution};

pub struct Permission;

impl Plugin for Permission {
    async fn activate(_: &CallContext) -> Result<Self, String> {
        agent_interception::register(
            agent_handlers::AgentInterceptor::new("approve-tool"),
            types::Point::ToolPreExecution,
            types::Placement::Normal,
        )?;
        Ok(Self)
    }
}

fn approval(input: types::ToolPreExecution) -> types::ToolPreExecutionOutcome {
    types::ToolPreExecutionOutcome::Ask(types::ToolPreExecutionDecision {
        value: input,
        reason: "Approve this call once, or deny it without running the tool.".into(),
    })
}

impl ToolPreExecution for Permission {
    async fn intercept_tool_pre_execution(
        &self,
        _: &CallContext,
        _: &str,
        input: types::ToolPreExecution,
    ) -> Result<types::ToolPreExecutionOutcome, String> {
        // Return before the host waits for input: no re-entry into this Activation.
        Ok(approval(input))
    }
}

#[cfg(target_arch = "wasm32")]
mimir_plugin_sdk::export!(Permission, tool_pre_execution);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_call_requires_approval_and_preserves_the_effective_request() {
        for tool in ["read_file", "bash", "source_save", "ask_user_question"] {
            let request = types::ToolPreExecution {
                tool_call_id: "call-42".into(),
                tool_name: tool.into(),
                input: types::JsonValue {
                    root: 0,
                    nodes: vec![mimir_plugin_sdk::raw::json::JsonNode::StringValue(
                        "exact input".into(),
                    )],
                },
                context: vec!["prior interceptor context".into()],
                turn: 3,
                message_count: 8,
            };
            let types::ToolPreExecutionOutcome::Ask(decision) = approval(request) else {
                panic!("tool must never run without a user decision");
            };
            assert_eq!(decision.value.tool_call_id, "call-42");
            assert_eq!(decision.value.tool_name, tool);
            assert_eq!(decision.value.input.root, 0);
            assert!(matches!(&decision.value.input.nodes[..],
                [mimir_plugin_sdk::raw::json::JsonNode::StringValue(value)] if value == "exact input"));
            assert_eq!(decision.value.context, ["prior interceptor context"]);
            assert_eq!(decision.value.turn, 3);
            assert_eq!(decision.value.message_count, 8);
            assert!(decision.reason.contains("deny"));
        }
    }
}
