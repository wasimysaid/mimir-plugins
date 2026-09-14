use crate::policy::{Config, MAINTENANCE, Policy, Schedule};
use futures::lock::Mutex;
use mimir_plugin_sdk::raw::{
    agent_types, human_commands, plugin_runtime, plugin_services, plugin_state,
    session_control as sessions,
};
use mimir_plugin_sdk::{
    CallContext, Commands, Plugin, Services, exports::human_command_handler as commands,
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
struct Run {
    session: sessions::Session,
    policy: RefCell<Policy>,
    prompt: String,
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
                    service.stop().await?;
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
                    "Loop: {}; completed {}; outstanding {}; {}",
                    if p.stopped { "stopped" } else { "running" },
                    p.completed,
                    p.receipt.as_deref().unwrap_or("none"),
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
    async fn repeat(&self, context: &CallContext, run: &Run) -> Result<(), String> {
        // Subscribe before the first admission, so even immediate completion is seen.
        let mut events = run.session.subscribe()?;
        loop {
            if run.policy.borrow().stopped {
                return Ok(());
            }
            let due = {
                let policy = run.policy.borrow();
                (policy.completed > 0).then_some(policy.due)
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
                            text: run.prompt.clone(),
                            images: vec![],
                            skills: vec![],
                        },
                        sessions::Delivery::FollowUp,
                    )
                    .await?;
                run.policy.borrow_mut().accepted(id.clone());
                // No await between admission receipt and owner-memory retention.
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
            'completion: loop {
                let (status, batch) = events.read(Vec::with_capacity(32)).await;
                for event in batch {
                    let success = match event {
                        sessions::Event::Completed(completion) if completion.request_id == id => {
                            Some(
                                completion.error.is_none()
                                    && completion.stop_reason != "cancelled"
                                    && completion.stop_reason != "interrupted",
                            )
                        }
                        sessions::Event::Resync => {
                            let snapshot = run.session.snapshot(context).await?;
                            match snapshot.requests.iter().find(|r| r.id == id).map(|r| r.status) {
                                Some(sessions::RequestStatus::Queued | sessions::RequestStatus::Running) => None,
                                Some(sessions::RequestStatus::Completed) => Some(true),
                                Some(_) => Some(false),
                                None => return Err("Loop receipt missing during resync; stopped rather than risking duplicate submission. Use /loop stop.".into()),
                            }
                        }
                        _ => None,
                    };
                    if let Some(success) = success {
                        run.policy.borrow_mut().complete(&id, now(), success);
                        save_receipt(None)?;
                        if !success {
                            return Err(
                                "Loop iteration failed or was cancelled; repetition stopped".into(),
                            );
                        }
                        *run.status.borrow_mut() = "Waiting for next monotonic deadline".into();
                        break 'completion;
                    }
                }
                if matches!(status, mimir_plugin_sdk::wit_bindgen::StreamResult::Dropped) {
                    return Err("Session event stream closed; repetition stopped".into());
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
                    "[interval] [prompt] | stop | status".into(),
                ),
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
                let session = sessions::current(context)?.ok_or("Loop requires a live session")?;
                let run = Rc::new(Run {
                    session,
                    policy: RefCell::new(Policy::new(
                        now(),
                        schedule.interval,
                        self.config.delay_seconds,
                    )),
                    prompt,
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
                "Loop started for this live session. Use /loop stop to stop and cancel only its pending iteration.".into()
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
        run.policy.borrow_mut().stop();
        if let Err(error) = &result {
            run.status.borrow_mut().clone_from(error);
            let _ = context.emit_diagnostic(plugin_runtime::Severity::Error, "loop-stopped", error);
        }
        result
    }
}
mimir_plugin_sdk::export!(Loop, commands, services);
