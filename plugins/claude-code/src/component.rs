//! WASM-side glue and turn engine. The plugin registers the `claude-bridge`
//! provider during activation and contributes the `claude-code` subagent
//! profile to Mimir's Agent Runtime in the same activation; the profile is
//! bound to `claude-bridge/sonnet`, so it is offered only while that
//! provider resolves. The provider callback drives one
//! Claude Code process per Mimir turn:
//!
//! * a fresh turn converts Mimir's authoritative history into `stream-json`
//!   stdin records and spawns the CLI with the bridge's MCP server attached;
//! * Claude Code's tool calls arrive over that MCP server and block there,
//!   while the same `tool_use` blocks stream to Mimir as model events, so
//!   Mimir executes every tool under its own policy;
//! * the next model request delivers Mimir's tool results, which resolve the
//!   parked MCP calls and let the same process continue the turn;
//! * the turn ends when Claude Code finishes its answer; the next user
//!   message starts a fresh process from Mimir's (possibly compacted)
//!   history, keeping the host authoritative over context.

use crate::control::{self, ShimMessage};
use crate::convert::{
    self, BridgeBlock, BridgeContent, BridgeMessage, BridgeTool, Effort, ToolResultData,
};
use crate::events::{self, MimirEvent, Usage};
use crate::models;
use crate::profile;
use futures::{
    FutureExt,
    future::{LocalBoxFuture, Shared},
    lock::{Mutex, OwnedMutexGuard},
};
use mimir_plugin_sdk::raw::agent_types as ai;
use mimir_plugin_sdk::raw::{
    agent_runtime, model_runtime, plugin_runtime, process, provider_catalog, tool_catalog,
};
use mimir_plugin_sdk::wit_bindgen::{
    FutureReader, FutureWriter, StreamReader, StreamResult, StreamWriter,
};
use mimir_plugin_sdk::{
    CallContext, ModelProvider, Plugin, Tool, export_raw,
    exports::{lifecycle, provider_handler, tool_execution_handler},
    json, wit_bindgen, wit_future, wit_stream,
};
use serde_json::Value;
use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Weak};
use wasip3::clocks::monotonic_clock as clock;

const SHIM_JS: &str = include_str!("shim.js");

/// Pump wake-up interval: cancellation probes and watchdog checks.
const TICK_MS: u64 = 250;
/// How long a tool-result delivery waits for the shim's dispatch notices
/// before treating the turn as stale and rebuilding from history.
const PENDING_WAIT_MS: u64 = 2_000;
/// A turn whose tool results never arrive (Mimir cancelled between rounds)
/// is cleaned up after this much idle time.
const IDLE_LIMIT_MS: u64 = 10 * 60 * 1000;
/// Maximum wait for the MCP shim to report its listening port.
const SHIM_STARTUP_LIMIT_MS: u64 = 15_000;

pub struct ClaudeCodePlugin {
    _registration: Option<provider_catalog::Registration>,
    engine: Rc<Engine>,
}

#[derive(Default)]
struct Engine {
    runs: RefCell<HashMap<String, Rc<Run>>>,
    /// Admission is serialized per key, not across independent conversations.
    /// The pump never acquires these locks: it must settle a retiring run while
    /// an inference callback holds admission and awaits that same cleanup.
    transitions: RefCell<HashMap<String, Weak<Mutex<()>>>>,
}

impl Engine {
    async fn transition(&self, key: &str) -> OwnedMutexGuard<()> {
        let lock = {
            let mut transitions = self.transitions.borrow_mut();
            transitions.retain(|_, lock| lock.strong_count() > 0);
            match transitions.get(key).and_then(Weak::upgrade) {
                Some(lock) => lock,
                None => {
                    let lock = Arc::new(Mutex::new(()));
                    transitions.insert(key.to_string(), Arc::downgrade(&lock));
                    lock
                }
            }
        };
        lock.lock_owned().await
    }
    fn lookup(&self, key: &str) -> Option<Rc<Run>> {
        self.runs.borrow().get(key).cloned()
    }

    fn insert(&self, key: &str, run: Rc<Run>) {
        self.runs.borrow_mut().insert(key.to_string(), run);
    }

    /// Keep the old run discoverable until awaited cleanup finishes. If the
    /// requesting callback is cancelled, its successor still joins retirement.
    async fn retire(&self, key: &str) {
        if let Some(run) = self.lookup(key) {
            run.retire("replaced by a new turn").await;
            self.remove_if_same(key, &run);
        }
    }

    fn remove_if_same(&self, key: &str, run: &Rc<Run>) {
        let same = self
            .runs
            .borrow()
            .get(key)
            .is_some_and(|current| Rc::ptr_eq(current, run));
        if same {
            self.runs.borrow_mut().remove(key);
        }
    }
}

struct Run {
    key: String,
    state: RefCell<RunState>,
}

struct RunState {
    claude_child: Option<process::Child>,
    shim_child: Option<process::Child>,
    claude_stdin: Option<Stdin>,
    shim_stdin: Option<Stdin>,
    sink: Option<Sink>,
    /// Identifies a request even while the pump owns its sink across a write.
    sink_generation: u64,
    /// Tool use ids whose MCP calls are parked, waiting for Mimir's result.
    pending: HashSet<String>,
    /// An assistant message is streaming into the current sink.
    round_open: bool,
    /// The turn reached a terminal stop; the process is winding down.
    turn_ended: bool,
    /// All retirement callers await the same process cleanup, including races.
    retirement: Option<Shared<LocalBoxFuture<'static, ()>>>,
    last_usage: Option<Usage>,
    last_activity: u64,
    /// Ring of recent shim/claude diagnostic lines quoted in failures.
    recent_logs: VecDeque<String>,
}

type Stdin = StreamWriter<u8>;

struct Sink {
    events: StreamWriter<ai::ModelStreamEvent>,
    completion: Option<FutureWriter<model_runtime::Outcome>>,
}

impl Run {
    fn new(
        key: String,
        claude_child: process::Child,
        shim_child: process::Child,
        claude_stdin: Stdin,
        shim_stdin: Stdin,
    ) -> Self {
        Self {
            key,
            state: RefCell::new(RunState {
                claude_child: Some(claude_child),
                shim_child: Some(shim_child),
                claude_stdin: Some(claude_stdin),
                shim_stdin: Some(shim_stdin),
                sink: None,
                sink_generation: 0,
                pending: HashSet::new(),
                round_open: false,
                turn_ended: false,
                retirement: None,
                last_usage: None,
                last_activity: clock::now(),
                recent_logs: VecDeque::new(),
            }),
        }
    }

    fn retired(&self) -> bool {
        self.state.borrow().retirement.is_some()
    }

    fn round_open(&self) -> bool {
        self.state.borrow().round_open
    }

    fn turn_ended(&self) -> bool {
        self.state.borrow().turn_ended
    }

    fn mark_activity(&self) {
        self.state.borrow_mut().last_activity = clock::now();
    }

    /// Record a diagnostic line quoted in failure messages.
    fn log(&self, message: &str) {
        const LOG_CAP: usize = 24;
        let mut state = self.state.borrow_mut();
        state.recent_logs.push_back(message.to_string());
        while state.recent_logs.len() > LOG_CAP {
            state.recent_logs.pop_front();
        }
    }

    /// The failure message with the recent diagnostic tail appended.
    fn with_log_tail(&self, message: &str) -> String {
        let state = self.state.borrow();
        if state.recent_logs.is_empty() {
            return message.to_string();
        }
        let tail = state
            .recent_logs
            .iter()
            .map(|line| format!("  {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        format!("{message}\nrecent bridge activity:\n{tail}")
    }

    /// Reject stale requests both before and after settling a superseded sink.
    /// Admission and publication happen under one borrow, with no later await.
    async fn open_sink(&self) -> Option<SinkHandle> {
        let (superseded, generation) = {
            let mut state = self.state.borrow_mut();
            if state.retirement.is_some() || state.turn_ended {
                return None;
            }
            state.sink_generation += 1;
            (state.sink.take(), state.sink_generation)
        };
        if let Some(mut sink) = superseded {
            complete_sink(&mut sink, failed_outcome("superseded by a new request")).await;
        }
        let mut state = self.state.borrow_mut();
        if state.retirement.is_some() || state.turn_ended || state.sink_generation != generation {
            return None;
        }
        let (events, events_reader) = wit_stream::new::<ai::ModelStreamEvent>();
        let (completion, completion_reader) = wit_future::new(cancelled_outcome);
        state.sink = Some(Sink {
            events,
            completion: Some(completion),
        });
        state.last_activity = clock::now();
        Some(SinkHandle {
            events: events_reader,
            completion: completion_reader,
        })
    }

    /// True when at least one executed result corresponds to a parked call.
    fn matches_pending(&self, results: &[ToolResultData]) -> bool {
        let state = self.state.borrow();
        results
            .iter()
            .any(|result| state.pending.contains(&result.tool_call_id))
    }

    /// Push Mimir's executed tool results (and any steering text) into the
    /// live process. Steering reaches Claude Code's stdin first so the model
    /// sees it at the tool boundary, then the parked MCP calls resolve.
    async fn deliver_turn(&self, results: &[ToolResultData], steers: &[String]) {
        for steer in steers {
            self.write_claude_line(&convert::steer_record(steer).to_string())
                .await;
        }
        for result in results {
            let line = control::resolve_line(result);
            self.write_shim_line(&line).await;
            self.state.borrow_mut().pending.remove(&result.tool_call_id);
        }
        self.mark_activity();
    }

    async fn write_claude_line(&self, line: &str) {
        self.write_stdin(WriteTarget::Claude, line.as_bytes()).await;
    }

    async fn write_shim_line(&self, line: &str) {
        self.write_stdin(WriteTarget::Shim, line.as_bytes()).await;
    }

    async fn write_stdin(&self, target: WriteTarget, bytes: &[u8]) {
        let payload = bytes.to_vec();
        let writer = {
            let mut state = self.state.borrow_mut();
            match target {
                WriteTarget::Claude => state.claude_stdin.take(),
                WriteTarget::Shim => state.shim_stdin.take(),
            }
        };
        if let Some(mut writer) = writer
            && write_line(&mut writer, payload).await
        {
            let mut state = self.state.borrow_mut();
            match target {
                WriteTarget::Claude => state.claude_stdin = Some(writer),
                WriteTarget::Shim => state.shim_stdin = Some(writer),
            }
        }
        // A dropped write means the process is gone; the pump observes
        // that through the closing stdout stream and ends the run.
    }

    /// Write one model event into the current sink. Returns false when the
    /// host stopped reading, meaning the request was cancelled.
    async fn write_event(&self, event: ai::ModelStreamEvent) -> bool {
        let (sink, generation) = {
            let mut state = self.state.borrow_mut();
            (state.sink.take(), state.sink_generation)
        };
        let Some(mut sink) = sink else { return true };
        let delivered = sink.events.write_one(event).await.is_none();
        let still_current = {
            let state = self.state.borrow();
            state.retirement.is_none() && state.sink_generation == generation
        };
        if delivered && still_current {
            self.state.borrow_mut().sink = Some(sink);
        } else {
            // A suspended writer must not resurrect a retired request or
            // overwrite a newer sink. A dropped superseded reader does not
            // cancel the newer request that replaced it.
            complete_sink(&mut sink, cancelled_outcome()).await;
        }
        delivered || !still_current
    }

    /// Close the current assistant message and complete the request.
    async fn complete_round(&self, stop: ai::StopReason, usage: Option<Usage>) {
        let sink = self.state.borrow_mut().sink.take();
        if let Some(mut sink) = sink {
            let _ = sink
                .events
                .write_one(ai::ModelStreamEvent::MessageStop)
                .await;
            let outcome = model_runtime::Outcome {
                terminal: model_runtime::Terminal::End(stop),
                usage: usage.map(sdk_usage),
            };
            complete_sink(&mut sink, outcome).await;
        }
        let mut state = self.state.borrow_mut();
        state.round_open = false;
        state.last_usage = None;
        state.turn_ended |= stop != ai::StopReason::ToolUse;
        state.last_activity = clock::now();
    }

    /// Close the round after Claude Code's message ended on tool use:
    /// Mimir must execute the dispatched tools before Claude Code continues.
    async fn synthesize_tool_round(&self) {
        let usage = self.state.borrow().last_usage.clone();
        let delta = ai::ModelStreamEvent::MessageDelta(ai::MessageDelta {
            stop_reason: Some(ai::StopReason::ToolUse),
            usage: usage.clone().map(sdk_usage),
        });
        if !self.write_event(delta).await {
            return;
        }
        self.complete_round(ai::StopReason::ToolUse, usage).await;
    }

    /// End the run: complete any open request with a failure, stop both
    /// processes, and drop the stdin writers. Safe to call repeatedly.
    async fn fail(&self, message: &str) {
        let full = self.with_log_tail(message);
        let sink = self.state.borrow_mut().sink.take();
        if let Some(mut sink) = sink {
            complete_sink(&mut sink, failed_outcome(&full)).await;
        }
        self.retire(&full).await;
    }

    async fn retire(&self, reason: &str) {
        let retirement = {
            let mut state = self.state.borrow_mut();
            if let Some(retirement) = &state.retirement {
                retirement.clone()
            } else {
                state.round_open = false;
                state.sink_generation += 1;
                state.claude_stdin = None;
                state.shim_stdin = None;
                let orphaned = state.sink.take();
                let claude = state.claude_child.take();
                let shim = state.shim_child.take();
                let reason = reason.to_string();
                let retirement = async move {
                    if let Some(mut sink) = orphaned {
                        // Every accepted request receives a terminal outcome.
                        complete_sink(&mut sink, failed_outcome(&reason)).await;
                    }
                    // Await both owned processes; requesting cancellation or
                    // dropping handles is not evidence of completed recovery.
                    futures::join!(
                        async {
                            if let Some(child) = claude {
                                let _ = child.cancel().await;
                            }
                        },
                        async {
                            if let Some(child) = shim {
                                let _ = child.cancel().await;
                            }
                        },
                    );
                }
                .boxed_local()
                .shared();
                state.retirement = Some(retirement.clone());
                retirement
            }
        };
        retirement.await;
    }

    /// Periodic maintenance: cancellation probes and the idle watchdog.
    async fn tick(run: &Rc<Run>, engine: &Rc<Engine>) {
        if run.retired() {
            return;
        }
        let now = clock::now();
        let sink_open = run.state.borrow().sink.is_some();
        if sink_open && !run.write_event(ai::ModelStreamEvent::Ping).await {
            run.retire("request cancelled").await;
            engine.remove_if_same(&run.key, run);
            return;
        }
        let idle_ms = now.saturating_sub(run.state.borrow().last_activity) / 1_000_000;
        if !sink_open && idle_ms > IDLE_LIMIT_MS {
            run.retire("idle: Mimir never delivered the tool results")
                .await;
            engine.remove_if_same(&run.key, run);
        }
    }
}

enum WriteTarget {
    Claude,
    Shim,
}

struct SinkHandle {
    events: StreamReader<ai::ModelStreamEvent>,
    completion: FutureReader<model_runtime::Outcome>,
}

impl SinkHandle {
    fn response(self) -> provider_handler::Response {
        provider_handler::Response {
            events: self.events,
            completion: self.completion,
        }
    }
}

fn cancelled_outcome() -> model_runtime::Outcome {
    model_runtime::Outcome {
        terminal: model_runtime::Terminal::Cancelled,
        usage: None,
    }
}

fn failed_outcome(message: &str) -> model_runtime::Outcome {
    model_runtime::Outcome {
        terminal: model_runtime::Terminal::Failed(ai::ProviderFailure {
            kind: ai::ProviderFailureKind::Fatal,
            message: message.to_string(),
            retry_after_ms: None,
        }),
        usage: None,
    }
}

async fn complete_sink(sink: &mut Sink, outcome: model_runtime::Outcome) {
    if let Some(completion) = sink.completion.take() {
        let _ = completion.write(outcome).await;
    }
}

/// Write one JSON line to a process stdin. Returns false when the process
/// went away.
async fn write_line(writer: &mut Stdin, mut payload: Vec<u8>) -> bool {
    payload.push(b'\n');
    writer.write_all(payload).await.is_empty()
}

fn sdk_usage(usage: Usage) -> ai::Usage {
    ai::Usage {
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        reasoning_tokens: usage.reasoning_tokens,
        cache_read_tokens: usage.cache_read_tokens,
        cache_write_tokens: usage.cache_write_tokens,
        total_tokens: usage.total_tokens,
        provider_usage: json::encode(Value::Null),
    }
}

fn parse_stop_reason(reason: &str) -> ai::StopReason {
    match reason {
        "tool_use" => ai::StopReason::ToolUse,
        "max_tokens" => ai::StopReason::MaxTokens,
        "stop_sequence" => ai::StopReason::StopSequence,
        "content_filter" => ai::StopReason::ContentFilter,
        _ => ai::StopReason::EndTurn,
    }
}

fn sdk_event(event: MimirEvent) -> ai::ModelStreamEvent {
    let null = || json::encode(Value::Null);
    match event {
        MimirEvent::MessageStart { id, model } => {
            ai::ModelStreamEvent::MessageStart(ai::MessageStart { id, model })
        }
        MimirEvent::ContentBlockStart {
            index,
            block_type,
            id,
            name,
        } => ai::ModelStreamEvent::ContentBlockStart(ai::ContentBlockStart {
            index,
            block_type,
            id,
            name,
            provider_data: null(),
        }),
        MimirEvent::TextDelta { index, text } => {
            ai::ModelStreamEvent::TextDelta(ai::TextDelta { index, text })
        }
        MimirEvent::InputJsonDelta {
            index,
            partial_json,
        } => ai::ModelStreamEvent::InputJsonDelta(ai::InputJsonDelta {
            index,
            partial_json,
        }),
        MimirEvent::ThinkingDelta { index, thinking } => {
            ai::ModelStreamEvent::ThinkingDelta(ai::ThinkingDelta {
                index,
                thinking,
                kind: ai::ThinkingKind::Summary,
            })
        }
        MimirEvent::ThinkingSignatureDelta { index, signature } => {
            ai::ModelStreamEvent::ThinkingSignatureDelta(ai::ThinkingSignatureDelta {
                index,
                signature,
            })
        }
        MimirEvent::ContentBlockStop { index } => {
            ai::ModelStreamEvent::ContentBlockStop(ai::ContentBlockStop { index })
        }
        MimirEvent::MessageDelta { stop_reason, usage } => {
            ai::ModelStreamEvent::MessageDelta(ai::MessageDelta {
                stop_reason: stop_reason.map(parse_stop_reason),
                usage: usage.map(sdk_usage),
            })
        }
        MimirEvent::MessageStop => ai::ModelStreamEvent::MessageStop,
        MimirEvent::Ping => ai::ModelStreamEvent::Ping,
    }
}

// ---------------------------------------------------------------------------
// Activation and the provider callback
// ---------------------------------------------------------------------------

/// Check that a program starts and exits successfully; returns its version
/// line for diagnostics. The child handle is held until the process exits,
/// because dropping it kills the process.
async fn probe_program(context: &CallContext, program: &str, args: &[&str]) -> Option<String> {
    let running = process::start(
        context,
        &process::StartOptions {
            program: program.to_string(),
            arguments: args.iter().map(|arg| arg.to_string()).collect(),
            working_directory: None,
            environment: Vec::new(),
        },
        None,
    )
    .ok()?;
    let process::Running {
        child,
        stdout,
        stderr: _,
        stdin_completion: _,
        completion,
    } = running;
    let process::Output {
        data: mut reader,
        completion: _,
    } = stdout;
    let mut text = Vec::new();
    loop {
        let (status, chunk) = reader.read(Vec::with_capacity(512)).await;
        text.extend(chunk);
        if matches!(status, StreamResult::Dropped) {
            break;
        }
    }
    let status = completion.await.ok()?;
    let success = status.success;
    drop(child);
    if !success {
        return None;
    }
    Some(String::from_utf8_lossy(&text).trim().to_string())
}

/// The `claude-code` subagent profile contributed to Mimir's Agent Runtime
/// during activation: host defaults everywhere except the identity, model
/// binding, and guidance from the `profile` module.
fn subagent_profile() -> agent_runtime::Profile {
    agent_runtime::Profile {
        name: profile::NAME.to_string(),
        description: profile::DESCRIPTION.to_string(),
        instructions: profile::INSTRUCTIONS.to_string(),
        allowed_tools: None,
        denied_tools: Vec::new(),
        mcp_servers: Vec::new(),
        model_class: Some(profile::MODEL_CLASS.to_string()),
        reasoning_level: None,
        timeout_seconds: None,
        skills: Vec::new(),
        background: agent_runtime::BackgroundHint::Either,
        isolation: agent_runtime::Isolation::SharedWorkspace,
        requirements: agent_runtime::Requirements {
            tools: Vec::new(),
            skills: Vec::new(),
            mcp_servers: Vec::new(),
            trusted_project: false,
        },
    }
}

impl Plugin for ClaudeCodePlugin {
    async fn activate(context: &CallContext) -> Result<Self, String> {
        // One artifact supports both manifests. Runtime mounts own the provider;
        // session mounts publish the native tool through the SDK's Tool Catalog.
        if !mimir_plugin_sdk::has(mimir_plugin_sdk::Capability::ProviderCatalog) {
            return Ok(Self {
                _registration: None,
                engine: Rc::default(),
            });
        }
        let claude = probe_program(context, "claude", &["--version"]).await;
        let node = probe_program(context, "node", &["--version"]).await;
        if claude.is_some() && node.is_some() {
            let catalog: Vec<model_runtime::Model> = models::MODELS
                .iter()
                .map(|model| model_runtime::Model {
                    id: model.id.to_string(),
                    name: Some(model.name.to_string()),
                    context_window: Some(model.context_window),
                    max_output_tokens: Some(model.max_output_tokens),
                    capabilities: model_runtime::Capabilities {
                        streaming: true,
                        tool_use: true,
                        vision: true,
                        thinking: true,
                        system_prompt: true,
                        caching: false,
                    },
                })
                .collect();
            let registration = provider_catalog::add("claude-bridge".into(), catalog).await?;
            if let Err(error) = agent_runtime::contribute_profile(&subagent_profile()) {
                let _ = context.emit_diagnostic(
                    plugin_runtime::Severity::Warning,
                    "claude-code.profile",
                    &format!("claude-code subagent profile was not contributed: {error}"),
                );
            }
            Ok(Self {
                _registration: Some(registration),
                engine: Rc::default(),
            })
        } else {
            let missing: Vec<&str> = [
                claude.is_none().then_some("claude"),
                node.is_none().then_some("node"),
            ]
            .into_iter()
            .flatten()
            .collect();
            let _ = context.emit_diagnostic(
                plugin_runtime::Severity::Warning,
                "claude-bridge.unavailable",
                &format!(
                    "claude-code bridge is disabled: no executable for {} on PATH \
(claude reports {}, node reports {})",
                    missing.join(" and "),
                    claude.as_deref().unwrap_or("nothing"),
                    node.as_deref().unwrap_or("nothing"),
                ),
            );
            Ok(Self {
                _registration: None,
                engine: Rc::default(),
            })
        }
    }
}

impl ModelProvider for ClaudeCodePlugin {
    async fn infer(
        &self,
        context: &CallContext,
        invocation: provider_handler::Invocation,
        request: ai::ModelRequest,
    ) -> Result<provider_handler::Response, String> {
        if self._registration.is_none() {
            return Err(
                "claude-bridge is unavailable: the claude or node executable was not found \
when Mimir started"
                    .into(),
            );
        }
        let model = models::find(&request.model)
            .ok_or_else(|| format!("claude-bridge has no model `{}`", request.model))?;
        let request_dto = to_request(&request)?;

        let key = invocation
            .session_id
            .clone()
            .unwrap_or_else(|| format!("operation:{}", invocation.operation_id));

        // Hold admission through continuation, retirement, startup and publication.
        // Independent conversations and the retiring run's pump remain unblocked.
        let _transition = self.engine.transition(&key).await;
        // Continue the live turn when Mimir is delivering results for calls
        // Claude Code dispatched, or steering text for the active round.
        if let Some(run) = self.engine.lookup(&key)
            && !run.retired()
            && !run.turn_ended()
        {
            let turn_input = convert::trailing_turn_input(&request_dto.messages);
            if !turn_input.tool_results.is_empty() && !run.matches_pending(&turn_input.tool_results)
            {
                // The shim's dispatch notices can lag Mimir's next request
                // while nothing polls the guest; give the pump a moment
                // before restarting the turn.
                await_pending(&run, &turn_input.tool_results).await;
            }
            // The pump may retire this run during the pending-notice wait.
            let continuing = !run.retired()
                && !run.turn_ended()
                && ((!turn_input.tool_results.is_empty()
                    && run.matches_pending(&turn_input.tool_results))
                    || (turn_input.tool_results.is_empty() && !turn_input.steers.is_empty()));
            if continuing {
                run.deliver_turn(&turn_input.tool_results, &turn_input.steers)
                    .await;
                // Delivery can suspend too. open_sink revalidates retirement
                // before admitting a response; a stale turn is rebuilt below.
                if let Some(handle) = run.open_sink().await {
                    return Ok(handle.response());
                }
            }
        }

        // Fresh turn: rebuild from Mimir's authoritative history.
        self.engine.retire(&key).await;
        let run = start_turn(context, &self.engine, &key, &request_dto, model.cli).await?;
        self.engine.insert(&key, run.clone());
        let handle = run
            .open_sink()
            .await
            .ok_or_else(|| "claude-bridge turn retired before accepting its request".to_string())?;
        Ok(handle.response())
    }
}

// ---------------------------------------------------------------------------
// Request mapping
// ---------------------------------------------------------------------------

struct RequestDto {
    messages: Vec<BridgeMessage>,
    tools: Vec<BridgeTool>,
    stable_instructions: Option<String>,
    request_local_instructions: Option<String>,
    effort: Option<Effort>,
}

fn to_request(request: &ai::ModelRequest) -> Result<RequestDto, String> {
    if request.messages.is_empty() {
        return Err("claude-bridge received an empty conversation".into());
    }
    let messages = request
        .messages
        .iter()
        .filter_map(to_bridge_message)
        .collect();
    let mut tools = Vec::with_capacity(request.tools.len());
    for tool in &request.tools {
        let schema = json::decode(tool.input_schema.clone())
            .map_err(|error| format!("tool `{}` has an undecodable schema: {error}", tool.name))?;
        tools.push(BridgeTool {
            name: tool.name.clone(),
            description: tool.description.clone(),
            input_schema: schema,
        });
    }
    let effort = request.options.reasoning_effort.as_ref().map(|level| {
        let name = match level {
            ai::ReasoningEffort::Off => "off",
            ai::ReasoningEffort::Minimal => "minimal",
            ai::ReasoningEffort::Low => "low",
            ai::ReasoningEffort::Medium => "medium",
            ai::ReasoningEffort::High => "high",
            ai::ReasoningEffort::XHigh => "xhigh",
            ai::ReasoningEffort::Max => "max",
        };
        convert::cli_effort(name).unwrap_or(Effort::Level("low"))
    });
    Ok(RequestDto {
        messages,
        tools,
        stable_instructions: request.stable_instructions.clone(),
        request_local_instructions: request.request_local_instructions.clone(),
        effort,
    })
}

fn to_bridge_message(message: &ai::Message) -> Option<BridgeMessage> {
    match message {
        ai::Message::User(user) => Some(BridgeMessage::User {
            content: message_content(&user.content),
        }),
        ai::Message::Assistant(assistant) => Some(BridgeMessage::Assistant {
            content: match &assistant.content {
                ai::MessageContent::Text(text) => vec![BridgeBlock::Text(text.clone())],
                ai::MessageContent::Blocks(blocks) => to_bridge_blocks(blocks),
            },
        }),
        ai::Message::ToolResult(result) => {
            Some(BridgeMessage::ToolResult(Box::new(ToolResultData {
                tool_call_id: result.tool_call_id.clone(),
                content: tool_result_content(&result.content),
                is_error: result.is_error,
            })))
        }
        // Instructions travel in the request fields, not the history.
        ai::Message::System(_) => None,
    }
}

fn message_content(content: &ai::MessageContent) -> BridgeContent {
    match content {
        ai::MessageContent::Text(text) => BridgeContent::Text(text.clone()),
        ai::MessageContent::Blocks(blocks) => BridgeContent::Blocks(to_bridge_blocks(blocks)),
    }
}

fn tool_result_content(content: &ai::ToolResultContent) -> BridgeContent {
    match content {
        ai::ToolResultContent::Text(text) => BridgeContent::Text(text.clone()),
        ai::ToolResultContent::Blocks(blocks) => BridgeContent::Blocks(to_bridge_blocks(blocks)),
    }
}

fn to_bridge_blocks(blocks: &[ai::ContentBlock]) -> Vec<BridgeBlock> {
    blocks
        .iter()
        .filter_map(|block| match block {
            ai::ContentBlock::Text(text) => Some(BridgeBlock::Text(text.text.clone())),
            ai::ContentBlock::DisplayText(text) => Some(BridgeBlock::DisplayText(text.clone())),
            ai::ContentBlock::ModelContext(text) => Some(BridgeBlock::Text(text.clone())),
            ai::ContentBlock::Image(source) => {
                let data = source.data.as_deref()?;
                let media_type = source.media_type.as_deref()?;
                (source.source_type == "base64").then(|| BridgeBlock::Image {
                    media_type: media_type.to_string(),
                    data: data.to_string(),
                })
            }
            ai::ContentBlock::ToolCall(call) => Some(BridgeBlock::ToolCall {
                id: call.id.clone(),
                name: call.name.clone(),
                arguments: json::decode(call.arguments.clone())
                    .unwrap_or_else(|_| serde_json::json!({})),
            }),
            ai::ContentBlock::Thinking(block) => {
                Some(BridgeBlock::Thinking(block.thinking.clone()))
            }
            ai::ContentBlock::RedactedThinking(_) => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Turn startup
// ---------------------------------------------------------------------------

async fn start_turn(
    context: &CallContext,
    engine: &Rc<Engine>,
    key: &str,
    request: &RequestDto,
    cli_model: &str,
) -> Result<Rc<Run>, String> {
    let records = convert::claude_stdin_records(&request.messages);
    if records.is_empty() {
        return Err("claude-bridge received no translatable conversation".into());
    }

    // 1. The MCP shim, with its listening port.
    let (mut shim_stdin, shim_stdin_reader) = wit_stream::new::<u8>();
    let shim = process::start(
        context,
        &process::StartOptions {
            program: "node".into(),
            arguments: vec!["-e".into(), SHIM_JS.into()],
            working_directory: None,
            environment: Vec::new(),
        },
        Some(shim_stdin_reader),
    )
    .map_err(|error| format!("claude-bridge could not start its MCP shim: {error}"))?;
    let process::Running {
        child: shim_child,
        stdout: shim_stdout,
        stderr: shim_stderr,
        stdin_completion: _,
        completion: _,
    } = shim;
    let process::Output {
        data: mut shim_stdout_reader,
        completion: shim_stdout_completion,
    } = shim_stdout;
    let port = wait_for_ready(&mut shim_stdout_reader).await?;

    // 2. The tool catalog Claude Code will list, configured before the CLI
    //    can connect.
    if !write_line(
        &mut shim_stdin,
        control::tools_line(&request.tools).into_bytes(),
    )
    .await
    {
        return Err("claude-bridge MCP shim exited during setup".into());
    }

    // 3. Claude Code itself, pinned to the bridge's hermetic flags.
    let (claude_stdin, claude_stdin_reader) = wit_stream::new::<u8>();
    let prompt = convert::system_prompt(
        request.stable_instructions.as_deref(),
        request.request_local_instructions.as_deref(),
    );
    let mcp_url = format!("http://127.0.0.1:{port}/mcp");
    let arguments = convert::claude_args(cli_model, &mcp_url, &prompt, request.effort);
    let claude = process::start(
        context,
        &process::StartOptions {
            program: "claude".into(),
            arguments,
            working_directory: None,
            environment: Vec::new(),
        },
        Some(claude_stdin_reader),
    )
    .map_err(|error| format!("claude-bridge could not start the claude CLI: {error}"))?;
    let process::Running {
        child: claude_child,
        stdout: claude_stdout,
        stderr: claude_stderr,
        stdin_completion: _,
        completion: claude_completion,
    } = claude;
    let process::Output {
        data: claude_stdout_reader,
        completion: _,
    } = claude_stdout;

    let run = Rc::new(Run::new(
        key.to_string(),
        claude_child,
        shim_child,
        claude_stdin,
        shim_stdin,
    ));
    let _ = shim_stdout_completion;
    spawn_drain(shim_stderr, run.clone(), "shim");
    spawn_drain(claude_stderr, run.clone(), "claude");

    // 4. The full history flows to the CLI's stdin in the background.
    let history_run = run.clone();
    wit_bindgen::spawn_local(async move {
        for record in records {
            history_run.write_claude_line(&record.to_string()).await;
        }
    });

    // 5. The pump owns both stdout streams until the turn is over.
    spawn_pump(
        engine.clone(),
        run.clone(),
        claude_stdout_reader,
        shim_stdout_reader,
        claude_completion,
    );
    Ok(run)
}

async fn wait_for_ready(reader: &mut StreamReader<u8>) -> Result<u16, String> {
    let deadline = clock::now() + SHIM_STARTUP_LIMIT_MS * 1_000_000;
    let mut buffer: Vec<u8> = Vec::new();
    loop {
        if clock::now() >= deadline {
            return Err("claude-bridge MCP shim did not become ready in time".into());
        }
        let read = reader.read(Vec::with_capacity(1024));
        let tick = clock::wait_until(deadline);
        futures::pin_mut!(read, tick);
        let outcome = futures::future::select(read, tick).await;
        let chunk = match outcome {
            futures::future::Either::Left(((status, chunk), _)) => {
                if matches!(status, StreamResult::Dropped) {
                    return Err("claude-bridge MCP shim exited before becoming ready".into());
                }
                chunk
            }
            futures::future::Either::Right((_, _)) => {
                return Err("claude-bridge MCP shim did not become ready in time".into());
            }
        };
        buffer.extend(chunk);
        while let Some(pos) = buffer.iter().position(|&byte| byte == b'\n') {
            let line = String::from_utf8_lossy(&buffer[..pos]).into_owned();
            buffer.drain(..=pos);
            if let Some(ShimMessage::Ready { port }) = control::parse_shim_line(&line) {
                return Ok(port);
            }
        }
    }
}

/// Drain a process's stderr so it never blocks the child, keeping a tail in
/// the run's diagnostic ring for failure messages.
fn spawn_drain(stderr: process::Output, run: Rc<Run>, label: &str) {
    let process::Output {
        data: mut reader,
        completion,
    } = stderr;
    let label = label.to_string();
    wit_bindgen::spawn_local(async move {
        let mut buffer: Vec<u8> = Vec::new();
        loop {
            let (status, chunk) = reader.read(Vec::with_capacity(4096)).await;
            buffer.extend_from_slice(&chunk);
            while let Some(pos) = buffer.iter().position(|&byte| byte == b'\n') {
                let line = String::from_utf8_lossy(&buffer[..pos]).trim().to_string();
                buffer.drain(..=pos);
                if !line.is_empty() {
                    run.log(&format!("{label}: {line}"));
                }
            }
            if matches!(status, StreamResult::Dropped) {
                break;
            }
        }
        let _ = completion.await;
    });
}

fn spawn_pump(
    engine: Rc<Engine>,
    run: Rc<Run>,
    mut claude_reader: StreamReader<u8>,
    mut shim_reader: StreamReader<u8>,
    claude_completion: FutureReader<Result<process::ExitStatus, process::ProcessError>>,
) {
    wit_bindgen::spawn_local(async move {
        let mut claude_buffer: Vec<u8> = Vec::new();
        let mut shim_buffer: Vec<u8> = Vec::new();
        let tick_nanos = TICK_MS * 1_000_000;
        let mut next_tick = clock::now() + tick_nanos;
        'pump: loop {
            if run.retired() {
                break;
            }
            let deadline = next_tick;
            futures::select_biased! {
                chunk = claude_reader.read(Vec::with_capacity(8192)).fuse() => {
                    let (status, bytes) = chunk;
                    claude_buffer.extend_from_slice(&bytes);
                    let closed = matches!(status, StreamResult::Dropped);
                    while let Some(pos) = claude_buffer.iter().position(|&byte| byte == b'\n') {
                        let line = String::from_utf8_lossy(&claude_buffer[..pos]).into_owned();
                        claude_buffer.drain(..=pos);
                        handle_claude_line(&run, &line).await;
                        if run.retired() {
                            continue 'pump;
                        }
                    }
                    if closed {
                        finish_stream_end(&engine, &run, claude_completion).await;
                        break 'pump;
                    }
                }
                chunk = shim_reader.read(Vec::with_capacity(4096)).fuse() => {
                    let (status, bytes) = chunk;
                    shim_buffer.extend_from_slice(&bytes);
                    let closed = matches!(status, StreamResult::Dropped);
                    while let Some(pos) = shim_buffer.iter().position(|&byte| byte == b'\n') {
                        let line = String::from_utf8_lossy(&shim_buffer[..pos]).into_owned();
                        shim_buffer.drain(..=pos);
                        handle_shim_line(&run, &line).await;
                        if run.retired() {
                            continue 'pump;
                        }
                    }
                    if closed {
                        run.fail("claude-bridge MCP shim exited unexpectedly").await;
                        engine.remove_if_same(&run.key, &run);
                        break 'pump;
                    }
                }
                _ = clock::wait_until(deadline).fuse() => {
                    next_tick = clock::now() + tick_nanos;
                    Run::tick(&run, &engine).await;
                    if run.retired() {
                        break 'pump;
                    }
                }
            }
        }
        // A concurrent request may have started retirement. Join its cleanup
        // before the pump releases its last reference to this run.
        run.retire("turn pump stopped").await;
        engine.remove_if_same(&run.key, &run);
    });
}

/// Claude Code closed its stdout: either it finished the turn and printed
/// its result, or it died. Await the exit, then retire.
async fn finish_stream_end(
    engine: &Rc<Engine>,
    run: &Rc<Run>,
    completion: FutureReader<Result<process::ExitStatus, process::ProcessError>>,
) {
    if run.retired() {
        return;
    }
    match completion.await {
        Ok(exit) => {
            if !exit.success {
                if !run.turn_ended() {
                    let code = exit
                        .code
                        .map(|code| code.to_string())
                        .unwrap_or_else(|| "signal".into());
                    run.fail(&format!(
                        "claude exited with status {code} before finishing"
                    ))
                    .await;
                }
            } else if run.round_open() {
                // A clean exit with the round still open means the terminal
                // events were lost; close the round with whatever streamed
                // so the host still receives a complete turn.
                run.log("claude stdout closed with the round still open");
                let usage = run.state.borrow().last_usage.clone();
                run.complete_round(ai::StopReason::EndTurn, usage).await;
            }
        }
        Err(error) => {
            run.fail(&format!("claude process failed: {error:?}")).await;
        }
    }
    run.retire("turn finished").await;
    engine.remove_if_same(&run.key, run);
}

/// Wait briefly for the shim's dispatch notices to land so a tool-result
/// delivery matches the live process instead of restarting the turn.
async fn await_pending(run: &Rc<Run>, results: &[ToolResultData]) {
    let deadline = clock::now() + PENDING_WAIT_MS * 1_000_000;
    loop {
        if run.retired() || run.matches_pending(results) {
            return;
        }
        let now = clock::now();
        if now >= deadline {
            return;
        }
        clock::wait_until(now + 20 * 1_000_000).await;
    }
}

async fn handle_claude_line(run: &Rc<Run>, line: &str) {
    let Ok(record) = serde_json::from_str::<Value>(line.trim()) else {
        return;
    };
    let kind = record
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match kind {
        "stream_event" => {
            let Some(event) = record.get("event") else {
                return;
            };
            let Some(mimir_event) = events::translate(event) else {
                return;
            };
            apply_event(run, mimir_event).await;
        }
        "assistant" => {
            if let Some(usage) = events::assistant_usage(&record) {
                run.state.borrow_mut().last_usage = Some(usage);
            }
        }
        "system" => {
            if record.get("subtype").and_then(Value::as_str) == Some("init") {
                let statuses = events::mcp_server_status(&record);
                let connected = statuses
                    .iter()
                    .any(|(name, status)| name == convert::MCP_SERVER && status == "connected");
                if !connected {
                    run.fail(&format!(
                        "claude could not connect to the {} MCP server: {statuses:?}",
                        convert::MCP_SERVER
                    ))
                    .await;
                }
            }
        }
        "result" => {
            if let Some(failure) = events::result_failure(&record) {
                run.fail(&failure).await;
            }
        }
        _ => {}
    }
}

async fn apply_event(run: &Rc<Run>, event: MimirEvent) {
    match event {
        MimirEvent::MessageStart { id, model } => {
            run.state.borrow_mut().round_open = true;
            run.mark_activity();
            if !run
                .write_event(sdk_event(MimirEvent::MessageStart { id, model }))
                .await
            {
                run.retire("request cancelled").await;
            }
        }
        MimirEvent::MessageDelta { stop_reason, usage } => {
            if let Some(usage) = &usage {
                run.state.borrow_mut().last_usage = Some(usage.clone());
            }
            // Claude Code emits a tool round's terminal only after the
            // results resolve; rounds were already synthesized then.
            if !run.round_open() {
                return;
            }
            match stop_reason {
                Some("tool_use") => {
                    // Safety net when the dispatch notice was missed.
                    run.synthesize_tool_round().await;
                }
                Some(reason) => {
                    let outcome_usage = usage.clone();
                    let delta = MimirEvent::MessageDelta {
                        stop_reason: Some(reason),
                        usage,
                    };
                    if run.write_event(sdk_event(delta)).await {
                        run.complete_round(parse_stop_reason(reason), outcome_usage)
                            .await;
                    } else {
                        run.retire("request cancelled").await;
                    }
                }
                None => {
                    let delta = MimirEvent::MessageDelta {
                        stop_reason: None,
                        usage,
                    };
                    let _ = run.write_event(sdk_event(delta)).await;
                }
            }
        }
        MimirEvent::MessageStop => {
            if run.round_open() {
                let usage = run.state.borrow().last_usage.clone();
                run.complete_round(ai::StopReason::EndTurn, usage).await;
            }
        }
        other => {
            run.mark_activity();
            if !run.write_event(sdk_event(other)).await {
                run.retire("request cancelled").await;
            }
        }
    }
}

async fn handle_shim_line(run: &Rc<Run>, line: &str) {
    let Some(message) = control::parse_shim_line(line) else {
        return;
    };
    match message {
        ShimMessage::Ready { .. } => {}
        ShimMessage::Log(message) => run.log(&message),
        ShimMessage::Call { tool_use_id, .. } => {
            // Recorded under one borrow: calling run helpers here would
            // re-borrow the RefCell and panic the pump task.
            let mut state = run.state.borrow_mut();
            state.pending.insert(tool_use_id);
            state.last_activity = clock::now();
        }
    }
}

// Native execution must observe cancellation itself and finish awaited cleanup.
// The SDK's typed-tool adapter instead drops Tool::run on cancellation, including
// while child.cancel() is pending. Keep the typed schema/result conversion, but
// export this callback raw rather than placing a second cancellation race around it.
struct Callbacks;

thread_local! {
    static STATE: OnceCell<Rc<ClaudeCodePlugin>> = const { OnceCell::new() };
    static TOOLS: RefCell<Option<tool_catalog::Registration>> = const { RefCell::new(None) };
}

fn plugin() -> Rc<ClaudeCodePlugin> {
    STATE.with(|state| state.get().expect("plugin is activated").clone())
}

impl lifecycle::Guest for Callbacks {
    async fn activate(context: &CallContext) {
        mimir_plugin_sdk::__initialize_wasi();
        let Some(result) =
            mimir_plugin_sdk::__cancellable(context, ClaudeCodePlugin::activate(context)).await
        else {
            return;
        };
        let plugin = result.unwrap_or_else(|error| panic!("plugin activation failed: {error}"));
        STATE.with(|state| {
            assert!(state.set(Rc::new(plugin)).is_ok(), "plugin activates once");
        });
        if mimir_plugin_sdk::has(mimir_plugin_sdk::Capability::ToolCatalog) {
            let registration =
                tool_catalog::publish(vec![mimir_plugin_sdk::tool::__contribution::<
                    crate::native::ClaudeCode,
                >()])
                .unwrap_or_else(|error| panic!("tool publication failed: {error}"));
            TOOLS.with(|slot| *slot.borrow_mut() = Some(registration));
        }
    }
}

impl provider_handler::Guest for Callbacks {
    fn get_provider() -> mimir_plugin_sdk::raw::provider_handlers::Provider {
        mimir_plugin_sdk::raw::provider_handlers::Provider::new()
    }

    async fn infer(
        _: &mimir_plugin_sdk::raw::provider_handlers::Provider,
        context: &CallContext,
        invocation: provider_handler::Invocation,
        request: ai::ModelRequest,
    ) -> Result<provider_handler::Response, String> {
        mimir_plugin_sdk::__cancellable(context, plugin().infer(context, invocation, request))
            .await
            .unwrap_or_else(|| Err("provider inference cancelled".into()))
    }
}

impl tool_execution_handler::Guest for Callbacks {
    async fn intercept_tool_execution(
        handler: &mimir_plugin_sdk::raw::agent_handlers::AgentInterceptor,
        context: &CallContext,
        input: ai::ToolExecution,
    ) -> Result<ai::ToolResult, String> {
        if handler.id() != crate::native::ClaudeCode::NAME {
            return Err(format!(
                "no tool is registered for handler {}",
                handler.id()
            ));
        }
        Ok(mimir_plugin_sdk::tool::__run::<crate::native::ClaudeCode>(
            &plugin(),
            context,
            input.input,
        )
        .await)
    }
}

export_raw!(Callbacks, provider_handler, tool_execution_handler);
