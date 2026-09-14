use mimir_plugin_sdk::{
    CallContext, Plugin, export, json,
    raw::{model_runtime, provider_catalog},
};

struct NativeProviderExample {
    _registration: provider_catalog::Registration,
}

fn model(id: &str, name: &str) -> provider_catalog::NativeModel {
    provider_catalog::NativeModel {
        descriptor: model_runtime::Model {
            id: id.into(),
            name: Some(name.into()),
            context_window: Some(16_384),
            max_output_tokens: Some(512),
            capabilities: model_runtime::Capabilities {
                streaming: true,
                tool_use: true,
                vision: false,
                thinking: true,
                system_prompt: true,
                caching: false,
            },
        },
        api_model_id: None,
        thinking_levels: vec![provider_catalog::NativeThinkingLevel {
            effort: provider_catalog::ReasoningEffort::High,
            value: Some("high".into()),
        }],
        thinking_toggle: false,
        headers: Vec::new(),
        body_params: json::encode(mimir_plugin_sdk::serde_json::json!({})),
    }
}

impl Plugin for NativeProviderExample {
    async fn activate(_: &CallContext) -> Result<Self, String> {
        let base_url = std::env::var("MIMIR_NATIVE_FIXTURE_URL")
            .map_err(|_| "MIMIR_NATIVE_FIXTURE_URL is required".to_string())?;
        let registration = provider_catalog::add_native(
            "native-http-fixture".into(),
            provider_catalog::NativeProvider {
                name: "Native HTTP fixture".into(),
                api_format: provider_catalog::NativeApiFormat::OpenaiChatCompletions,
                base_url,
                api_key_env: Some("MIMIR_NATIVE_FIXTURE_KEY".into()),
                headers: Vec::new(),
                cache_hints: None,
                models: vec![model("fixture-model", "Native HTTP fixture")],
            },
        )
        .await?;

        registration
            .replace_native_models(vec![model(
                "fixture-model",
                "Native HTTP fixture (refreshed)",
            )])
            .await?;
        Ok(Self {
            _registration: registration,
        })
    }
}

export!(NativeProviderExample);
