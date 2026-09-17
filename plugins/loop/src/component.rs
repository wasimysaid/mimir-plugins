use crate::policy::{
    Completion, CompletionAction, Config, JudgeMode, JudgeReasoning, MAINTENANCE, Policy, Schedule,
    iteration_text, parse_verdict, verification_text,
};
use futures::lock::Mutex;
use mimir_plugin_sdk::raw::{
    agent_types, human_commands, model_runtime, plugin_runtime, plugin_services, plugin_state,
    session_control as sessions, session_observation as observations,
};
use mimir_plugin_sdk::{
    CallContext, Commands, Plugin, Services, exports::human_command_handler as commands, model,
};
use std::{cell::RefCell, path::PathBuf, rc::Rc};
use wasip3::{
    clocks::monotonic_clock as clock,
    filesystem::{preopens, types as fs},
};

const RECEIPT: &[u8] = b"outstanding";
fn now() -> u64 {
    // Round up so second-resolution policy deadlines never shorten a delay.
    clock::now().div_ceil(1_000_000_000)
}

const JUDGE_INPUT_BYTES: usize = 32 * 1024;
const JUDGE_OUTPUT_BYTES: usize = 32;
const JUDGE_MAX_TOKENS: u32 = 2048;

fn message_text(message: &agent_types::Message) -> Result<String, String> {
    let agent_types::Message::Assistant(message) = message else {
        return Err("iteration completed without an assistant output".into());
    };
    let mut text = String::new();
    match &message.content {
        agent_types::MessageContent::Text(value) => text.push_str(value),
        agent_types::MessageContent::Blocks(blocks) => {
            for block in blocks {
                let value = match block {
                    agent_types::ContentBlock::Text(block) => Some(block.text.as_str()),
                    agent_types::ContentBlock::DisplayText(value) => Some(value.as_str()),
                    _ => None,
                };
                if let Some(value) = value {
                    if value.len() > JUDGE_INPUT_BYTES.saturating_sub(text.len()) {
                        return Err("iteration output exceeds the judge input bound".into());
                    }
                    text.push_str(value);
                }
            }
        }
    }
    if text.trim().is_empty() {
        return Err("iteration completed without textual assistant output".into());
    }
    if text.len() > JUDGE_INPUT_BYTES {
        return Err("iteration output exceeds the judge input bound".into());
    }
    Ok(text)
}
fn saved_receipt() -> Result<Option<String>, String> {
    plugin_state::get(plugin_state::StateScope::Memory, RECEIPT)
        .map_err(|e| format!("Cannot read loop receipt: {e:?}"))?
        .map(|e| String::from_utf8(e.value).map_err(|e| e.to_string()))
        .transpose()
}
fn save_receipt(receipt: Option<&str>) -> Result<(), String> {
    let entry = plugin_state::get(plugin_state::StateScope::Memory, RECEIPT)
        .map_err(|e| format!("Cannot read loop receipt: {e:?}"))?;
    match receipt {
        Some(id) => {
            plugin_state::put(
                plugin_state::StateScope::Memory,
                RECEIPT,
                entry.map(|e| e.revision),
                id.as_bytes(),
            )
            .map_err(|e| format!("Cannot save loop receipt: {e:?}"))?;
        }
        None => {
            if let Some(entry) = entry {
                plugin_state::delete(plugin_state::StateScope::Memory, RECEIPT, entry.revision)
                    .map_err(|e| format!("Cannot clear loop receipt: {e:?}"))?;
            }
        }
    }
    Ok(())
}
async fn default_prompt() -> Result<String, String> {
    let cwd = PathBuf::from(
        wasip3::cli::environment::get_initial_cwd().ok_or("Missing workspace directory")?,
    );
    let path = cwd.join("loop.md");
    let (directory, relative) = preopens::get_directories()
        .into_iter()
        .find_map(|(directory, root)| {
            path.strip_prefix(root)
                .ok()
                .map(|p| (directory, p.to_string_lossy().into_owned()))
        })
        .ok_or("Workspace is outside filesystem preopens")?;
    let file = match directory
        .open_at(
            fs::PathFlags::SYMLINK_FOLLOW,
            relative,
            fs::OpenFlags::empty(),
            fs::DescriptorFlags::READ,
        )
        .await
    {
        Ok(file) => file,
        Err(fs::ErrorCode::NoEntry) => return Ok(MAINTENANCE.into()),
        Err(error) => return Err(format!("Cannot read loop.md: {error:?}")),
    };
    let (mut stream, completion) = file.read_via_stream(0);
    let mut bytes = vec![];
    loop {
        let (status, chunk) = stream.read(Vec::with_capacity(1024)).await;
        bytes.extend(chunk);
        if bytes.len() > 8192 {
            return Err("loop.md exceeds 8192 bytes".into());
        }
        if matches!(status, mimir_plugin_sdk::wit_bindgen::StreamResult::Dropped) {
            break;
        }
    }
    completion
        .await
        .map_err(|e| format!("Cannot read loop.md: {e:?}"))?;
    let text = String::from_utf8(bytes).map_err(|e| e.to_string())?;
    if text.trim().is_empty() {
        return Err("loop.md is empty; supply a prompt or remove the empty file".into());
    }
    Ok(text)
}
fn reasoning_effort(level: &JudgeReasoning) -> agent_types::ReasoningEffort {
    match level {
        JudgeReasoning::Off => agent_types::ReasoningEffort::Off,
        JudgeReasoning::Minimal => agent_types::ReasoningEffort::Minimal,
        JudgeReasoning::Low => agent_types::ReasoningEffort::Low,
        JudgeReasoning::Medium => agent_types::ReasoningEffort::Medium,
        JudgeReasoning::High => agent_types::ReasoningEffort::High,
        JudgeReasoning::XHigh => agent_types::ReasoningEffort::XHigh,
        JudgeReasoning::Max => agent_types::ReasoningEffort::Max,
    }
}

struct Run {
    session: sessions::Session,
    policy: RefCell<Policy>,
    prompt: String,
    condition: Option<String>,
    acceptance: Option<String>,
    status: RefCell<String>,
}
struct Loop {
    config: Config,
    run: RefCell<Option<Rc<Run>>>,
    service: RefCell<Option<plugin_services::Service>>,
    // Admission and stop share this gate. Stop never cancels the service while
    // prompt acceptance is unresolved; the fresh command context cancels its receipt.
    gate: Mutex<()>,
    _command: human_commands::Registration,
}
/// Event stream from one Session Control subscription.
type EventStream = mimir_plugin_sdk::wit_bindgen::rt::async_support::StreamReader<sessions::Event>;

/// Wait for one exact receipt's completion on the shared event stream,
/// correlating root run output with its matching completion. Unrelated
/// completions clear the candidate; resync revalidates the receipt before
/// continuing rather than judging unrelated output.
async fn await_turn(
    context: &CallContext,
    run: &Run,
    events: &mut EventStream,
    id: &str,
) -> Result<(Completion, Option<Result<String, String>>), String> {
    let mut root_output: Option<Result<String, String>> = None;
    loop {
        let (status, batch) = events.read(Vec::with_capacity(32)).await;
        for event in batch {
            match event {
                sessions::Event::Observation(observation)
                    if observation.source.agent_id == observation.source.session_id
                        && observation.source.parent_agent_id.is_none() =>
                {
                    if let observations::Event::RunComplete(completion) = observation.event {
                        root_output = Some(message_text(&completion.message));
                    }
                }
                sessions::Event::Completed(completion) => {
                    if completion.request_id != id {
                        root_output = None;
                        continue;
                    }
                    let outcome = if completion.error.is_some() || completion.stop_reason == "error"
                    {
                        Completion::Failure
                    } else if matches!(completion.stop_reason.as_str(), "cancelled" | "interrupted")
                    {
                        Completion::Cancelled
                    } else {
                        Completion::Success
                    };
                    return Ok((outcome, root_output.take()));
                }
                sessions::Event::Resync => {
                    root_output = None;
                    let snapshot = run.session.snapshot(context).await?;
                    match snapshot
                        .requests
                        .iter()
                        .find(|r| r.id == id)
                        .map(|r| r.status)
                    {
                        Some(sessions::RequestStatus::Queued | sessions::RequestStatus::Running) => {}
                        Some(_) | None => return Err("Loop receipt/output correlation was lost during event resync; stopped rather than judging unrelated output or risking duplicate submission. Use /loop stop.".into()),
                    }
                }
                _ => {}
            }
        }
        if matches!(status, mimir_plugin_sdk::wit_bindgen::StreamResult::Dropped) {
            return Err("Session event stream closed; repetition stopped".into());
        }
    }
}

impl Loop {
    async fn stop(&self, context: &CallContext) -> Result<String, String> {
        let run = self.run.borrow().clone();
        if let Some(run) = &run {
            run.policy.borrow_mut().stop();
        }
        let cancelled = crate::lifecycle::stop_run(
            &self.run,
            run,
            &self.gate,
            async |run| {
                let receipt = run
                    .as_ref()
                    .and_then(|r| r.policy.borrow().receipt.clone())
                    .or(saved_receipt()?);
                let cancelled = if let Some(id) = receipt {
                    let session =
                        sessions::current(context)?.ok_or("Loop stop requires a live session")?;
                    session.cancel_request(context, id).await?
                } else {
                    false
                };
                save_receipt(None)?;
                Ok(cancelled)
            },
            async || {
                let service = self.service.borrow_mut().take();
                if let Some(service) = service {
                    // The service task carries its own terminal result; a loop
                    // that already stopped returns that reason here. Retirement
                    // succeeds regardless of it, per the stop handshake.
                    let _ = service.stop().await;
                }
                Ok(())
            },
        )
        .await?;
        let Some(cancelled) = cancelled else {
            return Ok("Loop stop already completed for that run; current loop unchanged.".into());
        };
        Ok(format!(
            "Loop stopped; {}. Other requests unchanged.",
            if cancelled {
                "its outstanding request was cancelled"
            } else {
                "no pending loop request to cancel"
            }
        ))
    }
    fn status(&self) -> Result<String, String> {
        match self.run.borrow().as_ref() {
            Some(run) => {
                let p = run.policy.borrow();
                Ok(format!(
                    "Loop: {}; completed {}; failures {}; judge failures {}; condition {}; verdict {}; outstanding {}; next due {}; reason {}; {}",
                    if p.stopped { "stopped" } else { "running" },
                    p.completed,
                    p.consecutive_failures,
                    p.judge_failures,
                    run.condition.as_deref().unwrap_or("disabled (--forever)"),
                    p.last_verdict.as_deref().unwrap_or("none"),
                    p.receipt.as_deref().unwrap_or("none"),
                    p.due,
                    p.stop_reason.as_deref().unwrap_or("none"),
                    run.status.borrow()
                ))
            }
            None => Ok(if saved_receipt()?.is_some() {
                "Loop stopped after revision; /loop stop reconciles its previous receipt before restart.".into()
            } else {
                "Loop is stopped.".into()
            }),
        }
    }

    async fn judge(
        &self,
        context: &CallContext,
        run: &Run,
        output: Result<String, String>,
    ) -> Result<crate::policy::Verdict, String> {
        let output = output?;
        let condition = run
            .condition
            .as_deref()
            .ok_or("completion judge is disabled")?;
        let snapshot = run.session.snapshot(context).await?;
        // Session Control reports provider and bare model id separately while
        // Model Runtime infers through qualified `provider/model` catalog ids.
        let session_judge = snapshot
            .configuration
            .provider
            .as_deref()
            .zip(snapshot.configuration.model.as_deref())
            .map(|(provider, model)| format!("{provider}/{model}"));
        let selected_model = self
            .config
            .judge_model
            .clone()
            .or(session_judge)
            .ok_or("No session model is configured for the completion judge")?;
        let input = format!(
            "Completion condition:\n{condition}\n\nExact output from the completed loop iteration:\n{output}"
        );
        let mut request = model::text_request(
            selected_model,
            vec![model::user_message(input)],
            "Judge only whether the completion condition is established by the supplied iteration output. No tools are available. Reply with exactly `met` or `not_met`; use `not_met` whenever evidence is insufficient.",
            JUDGE_MAX_TOKENS,
        );

        // Thinking models charge reasoning tokens to max_tokens, so the judge
        // needs a generous reply bound and an explicit reasoning level that
        // defaults to off for reliable bare-word verdicts.
        request.options.reasoning_effort = Some(match &self.config.judge_reasoning {
            Some(level) => reasoning_effort(level),
            None => agent_types::ReasoningEffort::Off,
        });
        let response =
            model::collect_text(model_runtime::infer(context, &request)?, JUDGE_OUTPUT_BYTES)
                .await?;
        parse_verdict(&response.text)
    }

    /// Submit and await one tool-backed verification turn for the condition.
    /// Returns the output to judge, or None when no verdict can be produced:
    /// the loop stopped, the turn was cancelled, or the turn failed with
    /// failure budget remaining. Fatal stream/correlation errors propagate.
    async fn verification_turn(
        &self,
        context: &CallContext,
        run: &Run,
        events: &mut EventStream,
        condition: &str,
    ) -> Result<Option<Result<String, String>>, String> {
        {
            let _gate = self.gate.lock().await;
            if !run.policy.borrow_mut().begin_follow_up() {
                return Ok(None);
            }
            let id = run
                .session
                .prompt(
                    context,
                    sessions::Input {
                        text: verification_text(condition),
                        images: vec![],
                        skills: vec![],
                    },
                    sessions::Delivery::FollowUp,
                )
                .await?;
            run.policy.borrow_mut().accepted(id.clone());
            save_receipt(Some(&id))?;
        }
        if run.policy.borrow().stopped {
            return Ok(None);
        }
        let id = run
            .policy
            .borrow()
            .receipt
            .clone()
            .ok_or("Missing verification receipt")?;
        let (outcome, root) = await_turn(context, run, events, &id).await?;
        let action = run
            .policy
            .borrow_mut()
            .settled_verification(&id, now(), outcome);
        save_receipt(None)?;
        match outcome {
            Completion::Cancelled => Ok(None),
            Completion::Failure => {
                if action == CompletionAction::Stopped {
                    return Err(run
                        .policy
                        .borrow()
                        .stop_reason
                        .clone()
                        .unwrap_or_else(|| "iteration failure budget exhausted".into()));
                }
                *run.status.borrow_mut() = format!(
                    "Verification failed; retrying after backoff ({}/{})",
                    run.policy.borrow().consecutive_failures,
                    self.config.max_failures
                );
                Ok(None)
            }
            Completion::Success => Ok(Some(root.unwrap_or_else(|| {
                Err("verification completed without a correlated root run output".into())
            }))),
        }
    }

    async fn repeat(&self, context: &CallContext, run: &Run) -> Result<(), String> {
        // Root run-complete and receipt completion share this ordered stream. The
        // host drains observations before publishing Completed, so the last root
        // output consumed at our exact receipt belongs to that receipt. Every
        // unrelated completion clears the candidate.
        let mut events = run.session.subscribe()?;
        loop {
            if run.policy.borrow().stopped {
                return Ok(());
            }
            let due = {
                let policy = run.policy.borrow();
                (policy.completed > 0 || policy.consecutive_failures > 0).then_some(policy.due)
            };
            if let Some(due) = due {
                clock::wait_until(due.saturating_mul(1_000_000_000)).await;
            }
            {
                let _gate = self.gate.lock().await;
                if !run.policy.borrow_mut().begin(now()) {
                    return Ok(());
                }
                let id = run
                    .session
                    .prompt(
                        context,
                        sessions::Input {
                            text: iteration_text(&run.prompt, run.acceptance.as_deref()),
                            images: vec![],
                            skills: vec![],
                        },
                        sessions::Delivery::FollowUp,
                    )
                    .await?;
                run.policy.borrow_mut().accepted(id.clone());
                save_receipt(Some(&id))?;
            }
            if run.policy.borrow().stopped {
                return Ok(());
            }
            let id = run
                .policy
                .borrow()
                .receipt
                .clone()
                .ok_or("Missing loop receipt")?;
            *run.status.borrow_mut() = "Waiting for its exact request completion".into();
            let (outcome, root) = await_turn(context, run, &mut events, &id).await?;
            let action = run.policy.borrow_mut().complete(&id, now(), outcome);
            save_receipt(None)?;
            match outcome {
                Completion::Failure => {
                    if action == CompletionAction::Stopped {
                        return Err(run
                            .policy
                            .borrow()
                            .stop_reason
                            .clone()
                            .unwrap_or_else(|| "iteration failure budget exhausted".into()));
                    }
                    *run.status.borrow_mut() = format!(
                        "Iteration failed; retrying after backoff ({}/{})",
                        run.policy.borrow().consecutive_failures,
                        self.config.max_failures
                    );
                }
                Completion::Cancelled => return Ok(()),
                Completion::Success => {
                    if let Some(condition) = run.condition.as_deref() {
                        let output = if self.config.verify_turn {
                            *run.status.borrow_mut() =
                                "Running an independent tool-backed verification turn".into();
                            match self
                                .verification_turn(context, run, &mut events, condition)
                                .await?
                            {
                                Some(output) => output,
                                None => continue,
                            }
                        } else {
                            root.unwrap_or_else(|| {
                                Err("matching completion had no correlated root run output".into())
                            })
                        };
                        *run.status.borrow_mut() = if self.config.verify_turn {
                            "Judging verification output".into()
                        } else {
                            "Judging exact iteration output".into()
                        };
                        let verdict = self.judge(context, run, output).await;
                        if run.policy.borrow_mut().judged(verdict) == CompletionAction::Stopped {
                            let policy = run.policy.borrow();
                            if policy.last_verdict.as_deref() != Some("met") {
                                return Err(policy.stop_reason.clone().unwrap_or_else(|| {
                                    "completion judge failure budget exhausted".into()
                                }));
                            }
                            return Ok(());
                        }
                    }
                    *run.status.borrow_mut() = "Waiting for next monotonic deadline".into();
                }
            }
        }
    }
}
impl Plugin for Loop {
    async fn activate(_context: &CallContext) -> Result<Self, String> {
        let config: Config =
            serde_json::from_str(&plugin_runtime::configuration()).map_err(|e| e.to_string())?;
        config.validate()?;
        Ok(Self {
            config,
            run: RefCell::new(None),
            service: RefCell::new(None),
            gate: Mutex::new(()),
            _command: human_commands::add(&human_commands::Descriptor {
                name: "loop".into(),
                description: "Repeat a prompt while this session stays live; stop/status controls"
                    .into(),
                aliases: vec!["proactive".into()],
                argument: human_commands::Argument::Optional(
                    "[interval] [--until condition -- | --forever] [prompt] | stop | status".into(),
                ),
                availability: human_commands::Availability::Any,

                order: 40,
            })?,
        })
    }
}
impl Commands for Loop {
    async fn command(
        &self,
        context: &CallContext,
        request: commands::CommandRequest,
    ) -> Result<commands::CommandOutcome, String> {
        let tail = request.tail.trim();
        let message = match tail {
            "stop" => self.stop(context).await?,
            "status" => self.status()?,
            _ => {
                let _gate = self.gate.lock().await;
                if self.run.borrow().is_some() || saved_receipt()?.is_some() {
                    return Err("A loop or unreconciled receipt already exists; use /loop stop before starting another".into());
                }
                let schedule = Schedule::parse(tail)?;
                let prompt = if schedule.prompt.is_empty() {
                    default_prompt().await?
                } else {
                    schedule.prompt
                };
                let (condition, acceptance) = match schedule.judge {
                    JudgeMode::Prompt => (Some(prompt.clone()), None),
                    JudgeMode::Until(condition) => (Some(condition.clone()), Some(condition)),
                    JudgeMode::Forever => (None, None),
                };
                let session = sessions::current(context)?.ok_or("Loop requires a live session")?;
                let run = Rc::new(Run {
                    session,
                    policy: RefCell::new(Policy::new(now(), schedule.interval, &self.config)),
                    prompt,
                    condition,
                    acceptance,
                    status: RefCell::new("Starting".into()),
                });
                *self.run.borrow_mut() = Some(run);
                match plugin_services::start_service(
                    "repeat",
                    &mimir_plugin_sdk::json::encode(serde_json::Value::Null),
                ) {
                    Ok(service) => *self.service.borrow_mut() = Some(service),
                    Err(error) => {
                        *self.run.borrow_mut() = None;
                        return Err(error);
                    }
                }
                "Loop started for this live session. Successful iterations are judged unless --forever was selected; use /loop stop to cancel only its pending iteration.".into()
            }
        };
        Ok(commands::CommandOutcome::Display(message))
    }
}
impl Services for Loop {
    async fn run_service(
        &self,
        context: &CallContext,
        name: &str,
        _input: agent_types::JsonValue,
    ) -> Result<(), String> {
        if name != "repeat" {
            return Err("Unknown loop service".into());
        }
        let run = self
            .run
            .borrow()
            .clone()
            .ok_or("Loop was stopped before service admission")?;
        let result = self.repeat(context, &run).await;
        if let Err(error) = &result
            && !run.policy.borrow().stopped
        {
            run.policy.borrow_mut().stop_with_reason(error.clone());
        }
        if let Err(error) = &result {
            run.status.borrow_mut().clone_from(error);
            let _ = context.emit_diagnostic(plugin_runtime::Severity::Error, "loop-stopped", error);
        }
        result
    }
}
mimir_plugin_sdk::export!(Loop, commands, services);
