use crate::{config::Config, policy::candidate_order};
use mimir_plugin_sdk::{
    CallContext, ModelProvider, Plugin, export,
    exports::provider_handler,
    raw::{agent_types as ai, model_runtime, plugin_runtime, plugin_state, provider_catalog},
    wit_future, wit_stream,
};
use std::{cell::RefCell, collections::BTreeMap};

const MAX_BUFFERED_EVENTS: usize = 100_000;
const MAX_BUFFERED_BYTES: usize = 16 * 1024 * 1024;
const STATE_WRITE_ATTEMPTS: usize = 3;

struct Collected {
    events: Vec<ai::ModelStreamEvent>,
    outcome: model_runtime::Outcome,
}

struct ModelFallback {
    config: Config,
    preferred: RefCell<BTreeMap<String, String>>,
    _registration: provider_catalog::Registration,
}

fn state_key(model: &str) -> Vec<u8> {
    format!("preferred/{model}").into_bytes()
}

fn cancelled_outcome() -> model_runtime::Outcome {
    model_runtime::Outcome {
        terminal: model_runtime::Terminal::Cancelled,
        usage: None,
    }
}

fn failed_outcome(
    kind: ai::ProviderFailureKind,
    message: impl Into<String>,
) -> model_runtime::Outcome {
    model_runtime::Outcome {
        terminal: model_runtime::Terminal::Failed(ai::ProviderFailure {
            kind,
            message: message.into(),
            retry_after_ms: None,
        }),
        usage: None,
    }
}

fn merge_usage(total: &mut Option<ai::Usage>, next: Option<ai::Usage>) {
    let Some(next) = next else {
        return;
    };
    let Some(total) = total.as_mut() else {
        *total = Some(next);
        return;
    };
    total.input_tokens = total.input_tokens.saturating_add(next.input_tokens);
    total.output_tokens = total.output_tokens.saturating_add(next.output_tokens);
    total.reasoning_tokens = total.reasoning_tokens.saturating_add(next.reasoning_tokens);
    total.cache_read_tokens = total
        .cache_read_tokens
        .saturating_add(next.cache_read_tokens);
    total.cache_write_tokens = total
        .cache_write_tokens
        .saturating_add(next.cache_write_tokens);
    total.total_tokens = total.total_tokens.saturating_add(next.total_tokens);
    total.provider_usage = next.provider_usage;
}

fn buffered_response(collected: Collected) -> provider_handler::Response {
    let (mut events_writer, events) = wit_stream::new::<ai::ModelStreamEvent>();
    let (outcome_writer, completion) = wit_future::new(cancelled_outcome);
    mimir_plugin_sdk::wit_bindgen::spawn_local(async move {
        let _ = events_writer.write_all(collected.events).await;
        drop(events_writer);
        let _ = outcome_writer.write(collected.outcome).await;
    });
    provider_handler::Response { events, completion }
}

async fn collect_response(mut response: model_runtime::Response) -> Collected {
    let mut events = Vec::new();
    let mut bytes = 0usize;
    let mut overflow = false;
    while let Some(event) = response.events.next().await {
        if overflow {
            continue;
        }
        let event_bytes =
            serde_json::to_vec(&event).map_or(MAX_BUFFERED_BYTES + 1, |value| value.len());
        bytes = bytes.saturating_add(event_bytes);
        if events.len() >= MAX_BUFFERED_EVENTS || bytes > MAX_BUFFERED_BYTES {
            overflow = true;
            response.inference.cancel();
            continue;
        }
        events.push(event);
    }
    let outcome = response.completion.await;
    if overflow {
        let mut failure = failed_outcome(
            ai::ProviderFailureKind::Fatal,
            "fallback response exceeded the 16 MiB safety buffer",
        );
        failure.usage = outcome.usage;
        Collected {
            events: Vec::new(),
            outcome: failure,
        }
    } else {
        Collected { events, outcome }
    }
}

impl ModelFallback {
    fn load_preference(model: &str, candidates: &[String]) -> Result<Option<String>, String> {
        let entry = plugin_state::get(plugin_state::StateScope::Global, &state_key(model))
            .map_err(|error| format!("cannot read fallback preference: {error:?}"))?;
        let Some(entry) = entry else {
            return Ok(None);
        };
        let candidate = String::from_utf8(entry.value)
            .map_err(|_| "saved fallback preference is not UTF-8".to_string())?;
        Ok(candidates.contains(&candidate).then_some(candidate))
    }

    fn save_preference(&self, model: &str, candidate: &str) -> Result<(), String> {
        let key = state_key(model);
        for _ in 0..STATE_WRITE_ATTEMPTS {
            let previous = plugin_state::get(plugin_state::StateScope::Global, &key)
                .map_err(|error| format!("cannot read fallback preference: {error:?}"))?;
            match plugin_state::put(
                plugin_state::StateScope::Global,
                &key,
                previous.map(|entry| entry.revision),
                candidate.as_bytes(),
            ) {
                Ok(_) => {
                    self.preferred
                        .borrow_mut()
                        .insert(model.to_string(), candidate.to_string());
                    return Ok(());
                }
                Err(plugin_state::StateError::RevisionConflict(_)) => {}
                Err(error) => {
                    return Err(format!("cannot save fallback preference: {error:?}"));
                }
            }
        }
        Err("cannot save fallback preference after concurrent updates".into())
    }

    async fn route(
        &self,
        context: &CallContext,
        virtual_model: &str,
        request: &ai::ModelRequest,
    ) -> Collected {
        let Some(model) = self.config.models.get(virtual_model) else {
            return Collected {
                events: Vec::new(),
                outcome: failed_outcome(
                    ai::ProviderFailureKind::Fatal,
                    format!("unknown fallback model {virtual_model:?}"),
                ),
            };
        };
        let preferred = self.preferred.borrow().get(virtual_model).cloned();
        let candidates = candidate_order(&model.candidates, preferred.as_deref());
        let mut attempted = Vec::new();

        let mut aggregate_usage = None;

        for (index, candidate) in candidates.iter().enumerate() {
            attempted.push(candidate.clone());
            let mut candidate_request = request.clone();
            candidate_request.model.clone_from(candidate);
            let response = match model_runtime::infer(context, &candidate_request) {
                Ok(response) => response,
                Err(error) => {
                    let has_next = index + 1 < candidates.len();
                    if has_next && self.config.fallback_on_fatal && !context.is_cancelled() {
                        let _ = context.emit_diagnostic(
                            plugin_runtime::Severity::Warning,
                            "model-fallback-retry",
                            &format!(
                                "{candidate} could not start; trying {}",
                                candidates[index + 1]
                            ),
                        );
                        continue;
                    }
                    let mut outcome = failed_outcome(
                        ai::ProviderFailureKind::Fatal,
                        format!("fallback candidate {candidate} could not start: {error}"),
                    );
                    outcome.usage = aggregate_usage;
                    return Collected {
                        events: Vec::new(),
                        outcome,
                    };
                }
            };
            let mut collected = collect_response(response).await;

            merge_usage(&mut aggregate_usage, collected.outcome.usage.take());
            collected.outcome.usage.clone_from(&aggregate_usage);
            match &collected.outcome.terminal {
                model_runtime::Terminal::End(_) => {
                    if let Err(error) = self.save_preference(virtual_model, candidate) {
                        let _ = context.emit_diagnostic(
                            plugin_runtime::Severity::Warning,
                            "model-fallback-state",
                            &error,
                        );
                    }
                    let _ = context.emit_diagnostic(
                        plugin_runtime::Severity::Info,
                        "model-fallback-selected",
                        &format!("{virtual_model} routed through {candidate}"),
                    );
                    return collected;
                }
                model_runtime::Terminal::Cancelled | model_runtime::Terminal::Deadline => {
                    collected.events.clear();
                    return collected;
                }
                model_runtime::Terminal::Failed(failure) => {
                    let has_next = index + 1 < candidates.len();
                    let should_fallback = has_next
                        && (matches!(failure.kind, ai::ProviderFailureKind::Retryable)
                            || (self.config.fallback_on_fatal
                                && matches!(failure.kind, ai::ProviderFailureKind::Fatal)));
                    if should_fallback {
                        let _ = context.emit_diagnostic(
                            plugin_runtime::Severity::Warning,
                            "model-fallback-retry",
                            &format!("{candidate} failed; trying {}", candidates[index + 1]),
                        );
                        continue;
                    }
                }
            }
            collected.events.clear();
            if let model_runtime::Terminal::Failed(failure) = &mut collected.outcome.terminal {
                failure.message = format!(
                    "fallback stopped after {}: {}",
                    attempted.join(", "),
                    failure.message
                );
            }
            return collected;
        }

        Collected {
            events: Vec::new(),
            outcome: failed_outcome(
                ai::ProviderFailureKind::Retryable,
                format!("fallback chain exhausted after {}", attempted.join(", ")),
            ),
        }
    }
}

impl Plugin for ModelFallback {
    async fn activate(context: &CallContext) -> Result<Self, String> {
        let config = Config::parse(&plugin_runtime::configuration())?;
        let descriptors = config
            .models
            .iter()
            .map(|(id, model)| model_runtime::Model {
                id: id.clone(),
                name: Some(model.name.clone()),
                context_window: model.context_window,
                max_output_tokens: model.max_output_tokens,
                capabilities: model_runtime::Capabilities {
                    streaming: model.capabilities.streaming,
                    tool_use: model.capabilities.tool_use,
                    vision: model.capabilities.vision,
                    thinking: model.capabilities.thinking,
                    system_prompt: model.capabilities.system_prompt,
                    caching: model.capabilities.caching,
                },
            })
            .collect();
        let mut preferred = BTreeMap::new();
        for (id, model) in &config.models {
            match Self::load_preference(id, &model.candidates) {
                Ok(Some(candidate)) => {
                    preferred.insert(id.clone(), candidate);
                }
                Ok(None) => {}
                Err(error) => {
                    let _ = context.emit_diagnostic(
                        plugin_runtime::Severity::Warning,
                        "model-fallback-state",
                        &error,
                    );
                }
            }
        }
        let registration = provider_catalog::add(config.provider_id.clone(), descriptors).await?;
        let _ = context.emit_diagnostic(
            plugin_runtime::Severity::Info,
            "model-fallback",
            &format!(
                "registered provider {} with {} fallback model(s)",
                config.provider_id,
                config.models.len()
            ),
        );
        Ok(Self {
            config,
            preferred: RefCell::new(preferred),
            _registration: registration,
        })
    }
}

impl ModelProvider for ModelFallback {
    async fn infer(
        &self,
        context: &CallContext,
        _invocation: provider_handler::Invocation,
        request: ai::ModelRequest,
    ) -> Result<provider_handler::Response, String> {
        let virtual_model = request.model.clone();
        Ok(buffered_response(
            self.route(context, &virtual_model, &request).await,
        ))
    }
}

export!(ModelFallback, provider);
