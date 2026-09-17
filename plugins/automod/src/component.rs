//! The WebAssembly activation: registers the `/automode` command and the
//! tool-pre-execution interceptor, presents verdicts through host-owned
//! outcomes (the `Ask` outcome renders through Mimir's inline approval
//! interaction — the same machinery as the ask-user tool), and resolves the
//! classifier through Model Runtime. Status stays visible through the
//! activation diagnostic, the `/automode` reply, and per-decision
//! notifications: a persistent composer-status line would require importing
//! the TUI-only `mimir:tui-broker` service, which leaves the plugin inactive
//! on frontends without it and would silently disable the gate.

use crate::classifier::{self, ModelSpec, TranscriptParts};
use crate::config::Config;
use crate::pipeline::{
    self, Decision, Reasoning, SessionState, Verdict, VerdictSource, adjudicate, ask_reason,
    automode_reply, deny_reason,
};
use crate::rules::Gate;
use mimir_plugin_sdk::raw::{
    agent_handlers, agent_interception, agent_types, human_commands, model_runtime, plugin_runtime,
    session_control as sessions,
};
use mimir_plugin_sdk::{
    CallContext, Commands, Plugin, exports::human_command_handler as commands, json, model,
};
use std::cell::Cell;

struct VerdictPlugin {
    state: SessionState,
    cwd: String,
    debug: bool,
    /// Master switch, runtime-toggled via `/automode`; never persisted.
    enabled: Cell<bool>,
    /// One-time classifier-model warning flag (upstream: warn once per session).
    warned_model: Cell<bool>,
    _command: human_commands::Registration,
}

impl Plugin for VerdictPlugin {
    async fn activate(context: &CallContext) -> Result<Self, String> {
        let (config, warnings) = Config::load(&plugin_runtime::configuration());
        for warning in &warnings {
            let _ = context.emit_diagnostic(
                plugin_runtime::Severity::Warning,
                "automod-config",
                warning,
            );
        }
        let cwd = wasip3::cli::environment::get_initial_cwd().unwrap_or_else(|| "/".into());
        let home = wasip3::cli::environment::get_environment()
            .into_iter()
            .find(|(key, _)| key == "HOME")
            .map(|(_, value)| value);
        let debug = config.debug;
        let state = SessionState::new(Gate::new(config, cwd.as_str(), home.as_deref()));
        agent_interception::register(
            agent_handlers::AgentInterceptor::new("automod"),
            agent_types::Point::ToolPreExecution,
            agent_types::Placement::Normal,
        )?;
        let plugin = Self {
            state,
            cwd,
            debug,
            enabled: Cell::new(true),
            warned_model: Cell::new(false),
            _command: human_commands::add(&human_commands::Descriptor {
                name: "automode".into(),
                description: "Show the automod permission-gate status, or set it".into(),
                aliases: Vec::new(),
                argument: human_commands::Argument::Optional("on | off — bare shows status".into()),
                availability: human_commands::Availability::Any,
                order: 30,
            })?,
        };
        let _ = context.emit_diagnostic(
            plugin_runtime::Severity::Info,
            "automod",
            "🛡️ automod active: auto mode on — /automode toggles or shows status",
        );
        Ok(plugin)
    }
}

impl Commands for VerdictPlugin {
    async fn command(
        &self,
        _context: &CallContext,
        request: commands::CommandRequest,
    ) -> Result<commands::CommandOutcome, String> {
        let reply = automode_reply(
            self.enabled.get(),
            &request.tail,
            &self.state.shadow.borrow().summary(),
            self.state.gate.config.deny_paths.len(),
        );
        if reply.enabled != self.enabled.get() {
            self.enabled.set(reply.enabled);
        }
        Ok(commands::CommandOutcome::Display(reply.message))
    }
}

impl ToolPreExecution for VerdictPlugin {
    async fn intercept_tool_pre_execution(
        &self,
        context: &CallContext,
        _handler: &str,
        input: agent_types::ToolPreExecution,
    ) -> Result<agent_types::ToolPreExecutionOutcome, String> {
        if !self.enabled.get() {
            return Ok(agent_types::ToolPreExecutionOutcome::Continue(input));
        }
        let input_json = json::decode(input.input.clone())
            .map_err(|error| format!("automod: cannot decode tool input: {error}"))?;
        let has_ui = frontend_is_interactive(context);
        let transcript = self.transcript(context).await;
        let classifier = RuntimeClassifier {
            context,
            configured: self.state.gate.config.classifier_model.clone(),
            warned: &self.warned_model,
        };
        let verdict = adjudicate(
            &self.state,
            &input.tool_name,
            &input_json,
            &self.cwd,
            has_ui,
            &transcript,
            &classifier,
        )
        .await;
        let action = classifier::tool_call_line(&input.tool_name, &input_json);
        self.notify(&verdict, &action, context);
        Ok(match verdict.decision {
            Decision::Allow => agent_types::ToolPreExecutionOutcome::Continue(input),
            Decision::Deny => {
                agent_types::ToolPreExecutionOutcome::Deny(agent_types::ToolPreExecutionDecision {
                    value: input,
                    reason: deny_reason(&verdict),
                })
            }
            Decision::Ask => {
                agent_types::ToolPreExecutionOutcome::Ask(agent_types::ToolPreExecutionDecision {
                    value: input,
                    reason: ask_reason(&verdict),
                })
            }
        })
    }
}

// The SDK's domain adapter wires this trait's generated guest ABI.
use mimir_plugin_sdk::ToolPreExecution;

impl VerdictPlugin {
    /// Sanitized transcript from the session's bounded context snapshot:
    /// user message lines and assistant tool-call lines, no narration and no
    /// tool results (the upstream minimal-input discipline).
    async fn transcript(&self, context: &CallContext) -> TranscriptParts {
        let mut parts = TranscriptParts::default();
        let Ok(Some(session)) = sessions::current(context) else {
            return parts;
        };
        let Ok(snapshot) = session
            .context_snapshot(
                context,
                sessions::ContextSelection {
                    max_messages: 40,
                    max_bytes: 65_536,
                },
            )
            .await
        else {
            return parts;
        };
        for message in snapshot.messages {
            match message {
                agent_types::Message::User(message) => {
                    parts.push_user(&message_text(message.content));
                }
                agent_types::Message::Assistant(message) => {
                    if let agent_types::MessageContent::Blocks(blocks) = message.content {
                        for block in blocks {
                            if let agent_types::ContentBlock::ToolCall(call) = block {
                                if let Ok(arguments) = json::decode(call.arguments) {
                                    parts.push_tool(&call.name, &arguments);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        parts
    }

    /// Emit block notifications (always) and allow notifications (debug) as
    /// attributed diagnostics; the tool result itself carries the model-facing
    /// reason.
    fn notify(&self, verdict: &Verdict, action: &str, context: &CallContext) {
        // Upstream's notification wording, including its non-interactive
        // degrade note for protected paths.
        if verdict.decision == Decision::Deny {
            let headline = if verdict.source == VerdictSource::ProtectedPath {
                format!(
                    "🛡️ Auto Mode blocked (non-interactive, protected-path ask→deny): {}",
                    verdict.reason.trim()
                )
            } else {
                format!("🛡️ Auto Mode blocked: {}", verdict.reason.trim())
            };
            let message = format!("{headline}\n  {action}");
            let _ = context.emit_diagnostic(plugin_runtime::Severity::Warning, "automod", &message);
        } else if self.debug && verdict.decision == Decision::Allow {
            let message = match verdict.source {
                VerdictSource::Rule => format!("🛡️ allow (rule): {action}"),
                _ => match &verdict.shadow {
                    Some(shadow) => format!(
                        "🛡️ allow (classifier): {}\n  {action} {shadow}",
                        verdict.reason.trim()
                    ),
                    None => format!(
                        "🛡️ allow (classifier): {}\n  {action}",
                        verdict.reason.trim()
                    ),
                },
            };
            let _ = context.emit_diagnostic(plugin_runtime::Severity::Info, "automod", &message);
        }
    }
}

/// TUI and ACP frontends answer inline questions; headless sessions cannot,
/// so `ask` degrades to deny there (upstream's non-interactive rule). A failed
/// frontend probe fails closed.
fn frontend_is_interactive(context: &CallContext) -> bool {
    context
        .snapshot()
        .map(|operation| {
            matches!(
                operation.frontend,
                plugin_runtime::Frontend::Tui | plugin_runtime::Frontend::Acp
            )
        })
        .unwrap_or(false)
}

fn message_text(content: agent_types::MessageContent) -> String {
    match content {
        agent_types::MessageContent::Text(text) => text,
        agent_types::MessageContent::Blocks(blocks) => blocks
            .into_iter()
            .filter_map(|block| match block {
                agent_types::ContentBlock::Text(block) => Some(block.text),
                agent_types::ContentBlock::DisplayText(text) => Some(text),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// The classifier bound to Mimir's Model Runtime: resolves the configured
/// model against the catalog (falling back to the session model with a
/// one-time warning), and performs tool-free completions with an explicit
/// reasoning effort.
struct RuntimeClassifier<'a> {
    context: &'a CallContext,
    configured: Option<String>,
    warned: &'a Cell<bool>,
}

impl pipeline::ClassifierModel for RuntimeClassifier<'_> {
    fn resolve(&self) -> impl Future<Output = Option<(String, Reasoning)>> {
        async move {
            let Some(spec) = &self.configured else {
                return self.session_model().await.map(|m| (m, Reasoning::Off));
            };
            let (model, effort, invalid_suffix) = match classifier::parse_model_spec(spec) {
                ModelSpec::Parsed { model, effort } => (model, effort, None),
                ModelSpec::InvalidSuffix { model, suffix } => (model, Reasoning::Off, Some(suffix)),
            };
            if let Some(suffix) = invalid_suffix {
                self.warn_once(format!(
                    "automod: invalid reasoning suffix {suffix:?} (valid: off/minimal/low/medium/high/xhigh/x-high/max), ignored"
                ));
            }
            if model_runtime::catalog()
                .iter()
                .any(|entry| entry.id == model)
            {
                return Some((model, effort));
            }
            self.warn_once(format!(
                "automod: classifier model {spec:?} unavailable (not in the model catalog), falling back to the session model (self-reflection)"
            ));
            // Upstream semantics: an explicitly selected effort survives the
            // session-model fallback.
            self.session_model().await.map(|m| (m, effort))
        }
    }

    fn complete(
        &self,
        model: &str,
        effort: Reasoning,
        system: &str,
        user: &str,
        max_tokens: u32,
    ) -> impl Future<Output = Result<String, String>> {
        let model = model.to_string();
        let system = system.to_string();
        let user = user.to_string();
        async move {
            let mut request =
                model::text_request(model, vec![model::user_message(user)], system, max_tokens);
            request.temperature = Some(0.0);
            request.options.reasoning_effort = Some(reasoning_effort(effort));
            let response = model_runtime::infer(self.context, &request)
                .map_err(|error| format!("inference request failed: {error}"))?;
            let collected =
                model::collect_text(response, classifier::CLASSIFIER_OUTPUT_BYTES).await?;
            Ok(collected.text)
        }
    }
}

impl RuntimeClassifier<'_> {
    /// Qualified session model id; `None` when the session has no model
    /// configured (fail-closed upstream of the first completion attempt).
    async fn session_model(&self) -> Option<String> {
        let session = sessions::current(self.context).ok()??;
        let snapshot = session.snapshot(self.context).await.ok()?;
        snapshot
            .configuration
            .provider
            .zip(snapshot.configuration.model)
            .map(|(provider, model)| format!("{provider}/{model}"))
    }

    fn warn_once(&self, message: String) {
        if !self.warned.replace(true) {
            let _ = self.context.emit_diagnostic(
                plugin_runtime::Severity::Warning,
                "automod",
                &message,
            );
        }
    }
}

fn reasoning_effort(level: Reasoning) -> agent_types::ReasoningEffort {
    match level {
        Reasoning::Off => agent_types::ReasoningEffort::Off,
        Reasoning::Minimal => agent_types::ReasoningEffort::Minimal,
        Reasoning::Low => agent_types::ReasoningEffort::Low,
        Reasoning::Medium => agent_types::ReasoningEffort::Medium,
        Reasoning::High => agent_types::ReasoningEffort::High,
        Reasoning::XHigh => agent_types::ReasoningEffort::XHigh,
        Reasoning::Max => agent_types::ReasoningEffort::Max,
    }
}

mimir_plugin_sdk::export!(VerdictPlugin, commands, tool_pre_execution);
