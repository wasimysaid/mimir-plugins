use mimir_plugin_sdk::{
    CallContext, ModelProvider, Plugin, export,
    exports::provider_handler,
    json,
    raw::{agent_types as ai, model_runtime, process, provider_catalog},
    wit_future, wit_stream,
};

struct ProviderBridge {
    _registration: provider_catalog::Registration,
}

fn capabilities() -> model_runtime::Capabilities {
    model_runtime::Capabilities {
        streaming: true,
        tool_use: true,
        vision: false,
        thinking: false,
        system_prompt: true,
        caching: false,
    }
}

fn cancelled() -> model_runtime::Outcome {
    model_runtime::Outcome {
        terminal: model_runtime::Terminal::Cancelled,
        usage: None,
    }
}

async fn process_text(context: &CallContext, value: &str) -> Result<String, String> {
    let running = process::start(
        context,
        &process::StartOptions {
            program: "/bin/sh".into(),
            arguments: vec![
                "-c".into(),
                "printf 'bridge:%s' \"$1\"".into(),
                "bridge".into(),
                value.into(),
            ],
            working_directory: None,
            environment: Vec::new(),
        },
        None,
    )
    .map_err(|error| format!("{error:?}"))?;
    let mut stdout = running.stdout;
    let mut bytes = Vec::new();
    loop {
        let (status, chunk) = stdout.data.read(Vec::with_capacity(1024)).await;
        bytes.extend(chunk);
        if matches!(status, mimir_plugin_sdk::wit_bindgen::StreamResult::Dropped) {
            break;
        }
    }
    stdout
        .completion
        .await
        .map_err(|error| format!("{error:?}"))?;
    let status = running
        .completion
        .await
        .map_err(|error| format!("{error:?}"))?;
    if !status.success {
        return Err(format!("bridge process exited {:?}", status.code));
    }
    String::from_utf8(bytes).map_err(|error| error.to_string())
}

impl Plugin for ProviderBridge {
    async fn activate(_: &CallContext) -> Result<Self, String> {
        let registration = provider_catalog::add(
            "process-bridge".into(),
            vec![model_runtime::Model {
                id: "local".into(),
                name: Some("SDK process bridge".into()),
                context_window: Some(32_768),
                max_output_tokens: Some(256),
                capabilities: capabilities(),
            }],
        )
        .await?;
        Ok(Self {
            _registration: registration,
        })
    }
}

impl ModelProvider for ProviderBridge {
    async fn infer(
        &self,
        context: &CallContext,
        invocation: provider_handler::Invocation,
        request: ai::ModelRequest,
    ) -> Result<provider_handler::Response, String> {
        if request.model != "local" {
            return Err(format!("unexpected model {}", request.model));
        }
        let has_tool_result = request
            .messages
            .iter()
            .any(|message| matches!(message, ai::Message::ToolResult(_)));

        let request_shell =
            !has_tool_result && request.tools.iter().any(|tool| tool.name == "shell");
        let text = process_text(context, &invocation.operation_id).await?;
        let (mut writer, events) = wit_stream::new();
        let (outcome_writer, completion) = wit_future::new(cancelled);
        mimir_plugin_sdk::wit_bindgen::spawn_local(async move {
            let null = || json::encode(mimir_plugin_sdk::serde_json::Value::Null);
            let mut output = vec![ai::ModelStreamEvent::MessageStart(ai::MessageStart {
                id: invocation.operation_id,
                model: "local".into(),
            })];
            let reason = if !request_shell {
                output.extend([
                    ai::ModelStreamEvent::ContentBlockStart(ai::ContentBlockStart {
                        index: 0,
                        block_type: "text".into(),
                        id: None,
                        name: None,
                        provider_data: null(),
                    }),
                    ai::ModelStreamEvent::TextDelta(ai::TextDelta { index: 0, text }),
                    ai::ModelStreamEvent::ContentBlockStop(ai::ContentBlockStop { index: 0 }),
                ]);
                ai::StopReason::EndTurn
            } else {
                output.extend([
                    ai::ModelStreamEvent::ContentBlockStart(ai::ContentBlockStart {
                        index: 0,
                        block_type: "tool_use".into(),
                        id: Some("bridge-tool-1".into()),
                        name: Some("shell".into()),
                        provider_data: null(),
                    }),
                    ai::ModelStreamEvent::InputJsonDelta(ai::InputJsonDelta {
                        index: 0,
                        partial_json: "{\"command\":\"printf bridge-host-tool-ok\"}".into(),
                    }),
                    ai::ModelStreamEvent::ContentBlockStop(ai::ContentBlockStop { index: 0 }),
                ]);
                ai::StopReason::ToolUse
            };
            output.extend([
                ai::ModelStreamEvent::MessageDelta(ai::MessageDelta {
                    stop_reason: Some(reason),
                    usage: None,
                }),
                ai::ModelStreamEvent::MessageStop,
            ]);
            let _ = writer.write_all(output).await;
            drop(writer);
            let _ = outcome_writer
                .write(model_runtime::Outcome {
                    terminal: model_runtime::Terminal::End(reason),
                    usage: None,
                })
                .await;
        });
        Ok(provider_handler::Response { events, completion })
    }
}

export!(ProviderBridge, provider);
