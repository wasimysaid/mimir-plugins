use super::{CallContext, ai, json, wire};
use mimir_plugin_sdk::raw::model_runtime as service;
use serde_json::Value;

pub async fn run(context: &CallContext) -> Result<String, String> {
    let model = service::catalog()
        .into_iter()
        .find(|model| model.id == "gpt-5.6-luna")
        .ok_or("configured gpt-5.6-luna not in Model Runtime catalog")?;
    let request = ai::ModelRequest {
        model: model.id.clone(),
        messages: vec![ai::Message::User(ai::UserMessage {
            content: ai::MessageContent::Text(
                "What is 19 + 23? Reply with only the integer.".into(),
            ),
            details: wire(Value::Null),
        })],
        stable_instructions: None,
        request_local_instructions: None,
        tools: vec![],
        max_tokens: 4096,
        temperature: None,
        stop_sequences: vec![],
        options: ai::ProviderOptions {
            provider_turn_id: None,
            thinking_budget: None,
            reasoning_effort: Some(ai::ReasoningEffort::High),
            cache_affinity: ai::CacheAffinity {
                prompt_cache_key: None,
                provider_session_id: None,
            },
            prompt_cache_breakpoint: false,
            local_cache_prompt: false,
            tool_choice: ai::ToolChoice::None,
            openai: ai::OpenaiOptions {
                reasoning_summary: None,
                text_verbosity: None,
                service_tier: None,
                codex_transport: None,
            },
        },
    };
    let mut response = service::infer(context, &request)?;
    let mut text = String::new();
    let mut response_model = None;
    while let Some(event) = response.events.next().await {
        match event {
            ai::ModelStreamEvent::MessageStart(start) => response_model = Some(start.model),
            ai::ModelStreamEvent::TextDelta(delta) => text.push_str(&delta.text),
            ai::ModelStreamEvent::Error(error) => return Err(error.message),
            _ => {}
        }
    }
    let outcome = response.completion.await;
    let service::Terminal::End(reason) = outcome.terminal else {
        return Err(format!("inference terminal: {:?}", outcome.terminal));
    };
    let usage = outcome.usage.ok_or("completed inference omitted usage")?;
    if text.trim() != "42" || usage.input_tokens == 0 || usage.output_tokens == 0 {
        return Err(format!(
            "unexpected inference evidence: {text:?}; {usage:?}"
        ));
    }
    Ok(json!({"service":"Model Runtime","catalog_model":model.id,"response_model":response_model,
        "request_reasoning_effort":"high","terminal":format!("{reason:?}"),"text":text,
        "input_tokens":usage.input_tokens,"output_tokens":usage.output_tokens,"reasoning_tokens":usage.reasoning_tokens}).to_string())
}
