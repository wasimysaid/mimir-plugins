use mimir_plugin_sdk::raw::{agent_handlers, agent_types as types, tool_catalog, tui_broker};
use mimir_plugin_sdk::{CallContext, Plugin, Tools};
use serde_json::{Value, json};

struct Question {
    _tools: tool_catalog::Registration,
}

use mimir_plugin_sdk::json::encode as json_value;
use mimir_plugin_sdk::raw::{json::JsonNode, presentation};

fn property<'a>(
    input: &'a types::JsonValue,
    object: u32,
    name: &str,
) -> Result<&'a JsonNode, String> {
    let Some(JsonNode::Object(fields)) = input.nodes.get(object as usize) else {
        return Err("Expected a question or choice object.".into());
    };
    fields
        .iter()
        .find(|field| field.key == name)
        .and_then(|field| input.nodes.get(field.value as usize))
        .ok_or_else(|| format!("Missing field: {name}"))
}

fn text(input: &types::JsonValue, object: u32, name: &str) -> Result<String, String> {
    match property(input, object, name)? {
        JsonNode::StringValue(text) if !text.trim().is_empty() => Ok(text.trim().into()),
        _ => Err(format!("{name} must be a nonempty string.")),
    }
}

async fn ask(input: &types::JsonValue) -> Result<(String, Value), String> {
    let prompt = text(input, input.root, "question")?;
    let JsonNode::Array(choices) = property(input, input.root, "choices")? else {
        return Err("choices must be an array.".into());
    };
    let choices = choices
        .iter()
        .map(|index| {
            Ok(tui_broker::QuestionChoice {
                label: text(input, *index, "label")?,
                description: text(input, *index, "description")?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    // The host validates the question, owns its modal and returns one answer.
    // Waiting here requires no second callback into this Activation.
    let answer = tui_broker::ask(tui_broker::Question {
        prompt: prompt.clone(),
        choices,
    })
    .await?;
    Ok(match answer {
        tui_broker::QuestionAnswer::Selected(answer) => (
            format!("{prompt}\nAnswer: {}", answer.label),
            json!({"status": "selected", "question": prompt, "index": answer.index, "label": answer.label}),
        ),
        tui_broker::QuestionAnswer::Custom(answer) => (
            format!("{prompt}\nCustom answer: {answer}"),
            json!({"status": "custom", "question": prompt, "text": answer}),
        ),
        tui_broker::QuestionAnswer::Cancelled => (
            format!("{prompt}\nQuestion cancelled; no answer was selected."),
            json!({"status": "cancelled", "question": prompt}),
        ),
    })
}

impl Plugin for Question {
    async fn activate(_: &CallContext) -> Result<Self, String> {
        let tools = tool_catalog::publish(vec![tool_catalog::Contribution {
            callback: agent_handlers::AgentInterceptor::new("ask_user_question"),
            descriptor: tool_catalog::Descriptor {
            name: "ask_user_question".into(),
            summary: "Ask the user one question with two to four described choices in a TUI modal. The user can select one, type a custom answer, or cancel.".into(),
            usage: "Use when the task needs a concrete user decision. Give concise labels and meaningful descriptions; the host adds custom input and cancel. Use the returned answer to continue; a cancelled question is not an answer or approval.".into(),
            input_schema: json_value(json!({
                "type": "object", "properties": {
                    "question": {"type": "string", "minLength": 1, "description": "One concise question"},
                    "choices": {"type": "array", "minItems": 2, "maxItems": 4,
                        "items": {"type": "object", "properties": {
                            "label": {"type": "string", "minLength": 1, "description": "Short option label"},
                            "description": {"type": "string", "minLength": 1, "description": "Meaning or tradeoff of this choice"}
                        }, "required": ["label", "description"], "additionalProperties": false}
                    }
                }, "required": ["question", "choices"], "additionalProperties": false
            })),
            examples: vec![],
            recovery: "Correct invalid questions. Do not repeat an answered or cancelled question automatically. An unavailable UI is an error, never user approval.".into(),
            permission_level: tool_catalog::PermissionLevel::None,
            use_scope: tool_catalog::UseScope::AllModes,
            presentation: types::ToolPresentation {
                title: "Ask question".into(), display_kind: presentation::ToolDisplayKind::UserRequest,
                summary: None, locations: vec![], result_state: presentation::ToolResultState::Normal,
                preview: presentation::ToolPreviewPolicy::Compact, subagent: None,
            },
            },
            expected_generation: None,
            pin_predecessor: false,
        }])?;
        Ok(Self { _tools: tools })
    }
}

impl Tools for Question {
    async fn intercept_tool_execution(
        &self,
        _: &CallContext,
        _: &str,
        input: types::ToolExecution,
    ) -> Result<types::ToolResult, String> {
        let (content, answer, is_error) = match ask(&input.input).await {
            Ok((content, answer)) => (content, answer, false),
            Err(error) => (
                format!("Question could not be completed: {error}"),
                json!({"status": "error", "error": error}),
                true,
            ),
        };
        Ok(types::ToolResult {
            content,
            model_content: Some(vec![types::ContentBlock::Text(types::TextBlock {
                text: answer.to_string(),
                provider_metadata: types::ProviderMetadata {
                    openai_responses: None,
                },
            })]),
            is_error,
            metadata: Some(json_value(answer)),
            output_profile: json_value(json!({"profile": "generic"})),
            presentation: None,
            display_content: vec![],
            retry_policy: types::ToolRetryPolicy::Retryable,
            model_guidance: None,
        })
    }
}

mimir_plugin_sdk::export!(Question, tools);
