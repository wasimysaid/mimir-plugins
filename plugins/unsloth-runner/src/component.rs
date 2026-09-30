//! WASM component: `UnslothRun`, `UnslothJob` tools and `/unsloth-jobs`.
//!
//! Background jobs keep their child process alive through a retained plugin
//! service that drains output into bounded tails. Credentials, `gh`, Kaggle and
//! Colab configuration come from the host environment the child inherits; the
//! plugin holds no secrets.

use crate::evidence::{self, Evidence};
use crate::plan::{self, Config, Request};
use mimir_plugin_sdk::json::encode as to_wire;
use mimir_plugin_sdk::raw::{
    agent_handlers, agent_types as ai, human_commands, plugin_runtime, plugin_services,
    plugin_state, process, tool_catalog,
};
use mimir_plugin_sdk::wit_bindgen::StreamResult;
use mimir_plugin_sdk::{
    CallContext, Commands, LazySkills, Plugin, Services, Tools,
    exports::human_command_handler::{CommandOutcome, CommandRequest},
};
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
use wasip3::clocks::monotonic_clock as clock;

const RECENT: &[u8] = b"recent-jobs";
const OUTPUT_TAIL: usize = 64 * 1024;
const REPORT_TAIL: usize = 8 * 1024;
const FOREGROUND_BUDGET: usize = 1024 * 1024;
const RESULT_TEXT: usize = 12_000;

struct Unsloth {
    workbench: crate::workbench::host::Workbench,
    _workbench_command: human_commands::Registration,
    _skill: mimir_plugin_sdk::raw::prompt_context::Skill,
    config: Config,
    jobs: RefCell<BTreeMap<u64, Rc<Job>>>,
    next_id: std::cell::Cell<u64>,
    services: RefCell<Vec<plugin_services::Service>>,
    _tools: tool_catalog::Registration,
    _command: human_commands::Registration,
}

struct Job {
    id: u64,
    label: String,
    command: String,
    outdir: Option<String>,
    evidence: Evidence,
    started: u64,
    child: RefCell<Option<process::Child>>,
    out: RefCell<Tail>,
    err: RefCell<Tail>,
    state: RefCell<String>,
}

#[derive(Default)]
struct Tail {
    bytes: Vec<u8>,
    dropped: usize,
}

impl Tail {
    fn push(&mut self, chunk: &[u8]) {
        self.bytes.extend_from_slice(chunk);
        if self.bytes.len() > OUTPUT_TAIL {
            let excess = self.bytes.len() - OUTPUT_TAIL;
            self.dropped += excess;
            self.bytes.drain(..excess);
        }
    }

    fn text(&self) -> String {
        let mut text = if self.dropped > 0 {
            format!("[{} earlier bytes omitted]\n", self.dropped)
        } else {
            String::new()
        };
        text.push_str(&String::from_utf8_lossy(&self.bytes));
        text
    }
}

#[derive(Serialize, Deserialize, Clone)]
struct Record {
    id: u64,
    label: String,
    command: String,
    state: String,
}

/// Service payload for one background job.
#[derive(Serialize, Deserialize)]
struct Plan {
    id: u64,
    program: String,
    argv: Vec<String>,
    label: String,
}

fn now() -> u64 {
    clock::now()
}

fn seconds(nanos: u64) -> f64 {
    nanos as f64 / 1_000_000_000.0
}

/// GitHub/Kaggle URLs printed by the helpers, deduplicated and bounded.
fn extract_urls(text: &str) -> Vec<String> {
    let mut urls = Vec::new();
    for candidate in text.split_whitespace() {
        let Some(start) = candidate.find("https://") else {
            continue;
        };
        let candidate = &candidate[start..];
        let end = candidate
            .find(|c: char| c.is_whitespace() || c == ')' || c == '"' || c == '\'')
            .unwrap_or(candidate.len());
        let url = &candidate[..end];
        if (url.contains("github.com") || url.contains("kaggle.com"))
            && !urls.contains(&url.to_string())
        {
            urls.push(url.to_string());
        }
        if urls.len() >= 8 {
            break;
        }
    }
    urls
}

/// Reads the notebook verdict written by `notebook_cloud_run.py`, when present.
fn read_report(outdir: Option<&str>) -> Option<String> {
    let directory = outdir?;
    if !directory.starts_with('/') {
        return None;
    }
    let guest = mimir_plugin_sdk::raw::host_paths::to_guest(directory).ok()?;
    let bytes = std::fs::read(format!("{guest}/report.json")).ok()?;
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    text = text.chars().take(REPORT_TAIL).collect();
    Some(text)
}

fn truncate(text: &str) -> String {
    if text.chars().count() > RESULT_TEXT {
        format!(
            "{}\n[Output truncated at {RESULT_TEXT} characters.]",
            text.chars().take(RESULT_TEXT).collect::<String>()
        )
    } else {
        text.to_string()
    }
}

impl Job {
    fn status_text(&self) -> String {
        let mut text = format!(
            "job {} ({}): {}\nstarted {}s ago\ncommand: {}\n",
            self.id,
            self.label,
            self.state.borrow(),
            seconds(now() - self.started).round(),
            self.command,
        );
        text.push_str(&self.evidence.render());
        let out = self.out.borrow().text();
        if !out.trim().is_empty() {
            text.push_str("\n-- stdout (tail) --\n");
            text.push_str(&out);
        }
        let err = self.err.borrow().text();
        if !err.trim().is_empty() {
            text.push_str("\n-- stderr (tail) --\n");
            text.push_str(&err);
        }
        let links = extract_urls(&text);
        if !links.is_empty() {
            text.push_str("\n-- links --\n");
            for url in &links {
                text.push_str(url);
                text.push('\n');
            }
        }
        if let Some(report) = read_report(self.outdir.as_deref()) {
            text.push_str("\n-- report.json (unverified freshness; may be stale/partial; inspect full current-run file) --\n");
            text.push_str(&report);
        }
        text
    }
}

async fn drain_into(
    mut stream: mimir_plugin_sdk::wit_bindgen::StreamReader<u8>,
    tail: &RefCell<Tail>,
) {
    loop {
        let (status, chunk) = stream.read(Vec::with_capacity(16 * 1024)).await;
        if !chunk.is_empty() {
            tail.borrow_mut().push(&chunk);
        }
        if matches!(status, StreamResult::Dropped) {
            return;
        }
    }
}

async fn drain_forwarding(
    mut stream: mimir_plugin_sdk::wit_bindgen::StreamReader<u8>,
    tail: Rc<RefCell<Tail>>,
    budget: Rc<std::cell::Cell<usize>>,
    context: &CallContext,
    is_stdout: bool,
) {
    loop {
        if context.is_cancelled() {
            return;
        }
        let (status, chunk) = stream.read(Vec::with_capacity(16 * 1024)).await;
        if !chunk.is_empty() {
            tail.borrow_mut().push(&chunk);
            if budget.get() + chunk.len() <= FOREGROUND_BUDGET {
                budget.set(budget.get() + chunk.len());
                let update = if is_stdout {
                    mimir_plugin_sdk::tool_updates::stdout(context, chunk.clone())
                } else {
                    mimir_plugin_sdk::tool_updates::stderr(context, chunk.clone())
                };
                if update.is_err() {
                    return;
                }
            }
        }
        if matches!(status, StreamResult::Dropped) {
            return;
        }
    }
}

fn start_options(program: &str, argv: &[String]) -> process::StartOptions {
    process::StartOptions {
        program: program.into(),
        arguments: argv.to_vec(),
        working_directory: None,
        environment: vec![],
    }
}

impl Unsloth {
    fn persist(&self, records: &[Record]) -> Result<(), String> {
        let previous = plugin_state::get(plugin_state::StateScope::Memory, RECENT)
            .map_err(|error| format!("Cannot read unsloth job history: {error:?}"))?;
        let mut bounded = records.to_vec();
        if bounded.len() > 20 {
            bounded = bounded[bounded.len() - 20..].to_vec();
        }
        let bytes = serde_json::to_vec(&bounded).map_err(|error| error.to_string())?;
        plugin_state::put(
            plugin_state::StateScope::Memory,
            RECENT,
            previous.map(|entry| entry.revision),
            &bytes,
        )
        .map_err(|error| format!("Cannot save unsloth job history: {error:?}"))?;
        Ok(())
    }

    fn save_recent(&self) {
        let records: Vec<Record> = self
            .jobs
            .borrow()
            .values()
            .map(|job| Record {
                id: job.id,
                label: job.label.clone(),
                command: job.command.clone(),
                state: job.state.borrow().clone(),
            })
            .collect();
        let _ = self.persist(&records);
    }

    fn job_list_text(&self) -> String {
        let jobs = self.jobs.borrow();
        if jobs.is_empty() {
            return "No unsloth jobs this session. Launch one with unsloth_run.".into();
        }
        let mut lines = vec!["Local helper states only; not remote workload verdicts. Use status for evidence and next actions.\nid  helper_state  label".to_string()];
        for job in jobs.values() {
            lines.push(format!(
                "{:<3} {:<12} {}",
                job.id,
                job.state.borrow(),
                job.label
            ));
        }
        lines.join("\n")
    }

    async fn job_action(
        &self,
        context: &CallContext,
        action: &str,
        id: Option<u64>,
        timeout: Option<u64>,
    ) -> Result<String, String> {
        match action {
            "list" => Ok(self.job_list_text()),
            "cancel" => {
                let job = self
                    .jobs
                    .borrow()
                    .get(&id.ok_or("cancel requires id")?)
                    .cloned()
                    .ok_or("Unknown job id; use action list.")?;
                let state = job.state.borrow().clone();
                if state != "running" && state != "queued" {
                    return Ok(format!(
                        "Job {} local helper already finished ({state}). Remote work may still be active; inspect the backend.\n{}",
                        job.id,
                        job.evidence.render()
                    ));
                }
                if state == "queued" {
                    // The service has not launched the process yet; run_service
                    // sees this state and never starts it.
                    *job.state.borrow_mut() = "cancelled".into();
                    self.save_recent();
                    return Ok(format!("Job {} cancelled before starting.", job.id));
                }
                let child = job.child.borrow_mut().take();
                if let Some(child) = child {
                    child
                        .cancel()
                        .await
                        .map_err(|error| format!("Cannot cancel job {}: {error:?}", job.id))?;
                }
                Ok(format!(
                    "Job {} local cancellation requested. Remote work may still be active; inspect the backend and cancel/stop there if needed (Colab VMs may still bill).",
                    job.id
                ))
            }
            "wait" => {
                let job = self
                    .jobs
                    .borrow()
                    .get(&id.ok_or("wait requires id")?)
                    .cloned()
                    .ok_or("Unknown job id; use action list.")?;
                let deadline = now() + timeout.unwrap_or(900).min(3600) * 1_000_000_000;
                let active = |job: &Job| {
                    let state = job.state.borrow().clone();
                    state == "running" || state == "queued"
                };
                while active(&job) {
                    if context.is_cancelled() {
                        return Err("UnslothJob wait cancelled.".into());
                    }
                    if clock::now() >= deadline {
                        return Ok(format!(
                            "Job {} still running after the wait timeout; its latest output:\n{}",
                            job.id,
                            truncate(&job.status_text())
                        ));
                    }
                    clock::wait_until(clock::now() + 1_000_000_000).await;
                }
                Ok(job.status_text())
            }
            "status" => {
                let job = self
                    .jobs
                    .borrow()
                    .get(&id.ok_or("status requires id")?)
                    .cloned()
                    .ok_or("Unknown job id; use action list.")?;
                Ok(job.status_text())
            }
            other => Err(format!(
                "action must be list, status, wait, or cancel; got {other:?}"
            )),
        }
    }

    async fn execute(&self, context: &CallContext, input: ai::JsonValue) -> Result<String, String> {
        let value = mimir_plugin_sdk::json::decode(input)?;
        let request: Request = serde_json::from_value(value).map_err(|error| error.to_string())?;
        if let Some(id) = &request.task_id {
            let ledger = crate::workbench::host::load()?;
            ledger.task(id)?;
        }
        let launch = plan::build(&self.config, &request)?;
        let evidence = Evidence::for_request(&request);
        if request.background.unwrap_or(true) {
            let result = self.spawn_background(launch, evidence).await?;
            if let Some(id) = &request.task_id {
                let label = format!("{}:{}", self.workbench.owner, self.next_id.get() - 1);
                crate::workbench::host::change(|l| {
                    l.task_mut(id)?.jobs.push(label.clone());
                    Ok(())
                })?;
            }
            return Ok(result);
        }
        self.run_foreground(context, launch, evidence).await
    }

    async fn spawn_background(
        &self,
        launch: plan::Launch,
        evidence: Evidence,
    ) -> Result<String, String> {
        if self.jobs.borrow().len() >= self.config.max_jobs() as usize {
            return Err(format!(
                "Job table is full ({}); cancel or wait for a job first.",
                self.config.max_jobs()
            ));
        }
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        let command = format!("{} {}", launch.program, launch.argv.join(" "));
        let job = Rc::new(Job {
            id,
            label: launch.label.clone(),
            command: command.clone(),
            outdir: launch.outdir.clone(),
            evidence,
            started: now(),
            child: RefCell::new(None),
            out: RefCell::new(Tail::default()),
            err: RefCell::new(Tail::default()),
            state: RefCell::new("queued".into()),
        });
        self.jobs.borrow_mut().insert(id, Rc::clone(&job));
        let payload = Plan {
            id,
            program: launch.program,
            argv: launch.argv,
            label: launch.label,
        };
        let input = to_wire(serde_json::to_value(&payload).map_err(|error| error.to_string())?);
        let service = plugin_services::start_service("job", &input)
            .map_err(|error| format!("Cannot start job service: {error}"))?;
        self.services.borrow_mut().push(service);
        self.save_recent();
        Ok(format!(
            "Job {id} queued (local helper only): {command}\n{}Track it with unsloth_job {{\"action\":\"status\",\"id\":{id}}} or /unsloth-jobs.",
            job.evidence.render()
        ))
    }

    async fn run_foreground(
        &self,
        context: &CallContext,
        launch: plan::Launch,
        evidence: Evidence,
    ) -> Result<String, String> {
        let running = process::start(context, &start_options(&launch.program, &launch.argv), None)
            .map_err(|error| format!("Cannot start {}: {error:?}", launch.program))?;
        let out_stream = running.stdout.data;
        let err_stream = running.stderr.data;
        let out_completion = running.stdout.completion;
        let err_completion = running.stderr.completion;
        let completion = running.completion;
        let out = Rc::new(RefCell::new(Tail::default()));
        let err = Rc::new(RefCell::new(Tail::default()));
        let budget = Rc::new(std::cell::Cell::new(0usize));
        let drain_out = drain_forwarding(
            out_stream,
            Rc::clone(&out),
            Rc::clone(&budget),
            context,
            true,
        );
        let drain_err = drain_forwarding(
            err_stream,
            Rc::clone(&err),
            Rc::clone(&budget),
            context,
            false,
        );
        let (status, _, _) = futures::join!(async move { completion.await }, drain_out, drain_err);
        out_completion
            .await
            .map_err(|error| format!("stdout failed: {error:?}"))?;
        err_completion
            .await
            .map_err(|error| format!("stderr failed: {error:?}"))?;
        let status = status.map_err(|error| format!("{} failed: {error:?}", launch.program))?;
        let mut text = format!(
            "{}: {}\n{}",
            launch.label,
            evidence::helper_exit(status.success, status.code),
            evidence.render()
        );
        let out = out.borrow().text();
        if !out.trim().is_empty() {
            text.push_str("\n-- stdout (tail) --\n");
            text.push_str(&out);
        }
        let err = err.borrow().text();
        if !err.trim().is_empty() {
            text.push_str("\n-- stderr (tail) --\n");
            text.push_str(&err);
        }
        let urls = extract_urls(&text);
        if !urls.is_empty() {
            text.push_str("\n-- links --\n");
            for url in &urls {
                text.push_str(url);
                text.push('\n');
            }
        }
        if let Some(report) = read_report(launch.outdir.as_deref()) {
            text.push_str("\n-- report.json (unverified freshness; may be stale/partial; inspect full current-run file) --\n");
            text.push_str(&report);
        }
        if status.success {
            Ok(truncate(&text))
        } else {
            Err(truncate(&text))
        }
    }
}

fn unsloth_run_contribution() -> tool_catalog::Contribution {
    tool_catalog::Contribution {
        callback: agent_handlers::AgentInterceptor::new("unsloth_run"),
        descriptor: tool_catalog::Descriptor {
            name: "unsloth_run".into(),
            summary: format!("Launch Unsloth GitHub CI, notebook GPU work or scripts. {}", evidence::CONTRACT),
            usage: "github route actions: stage {pr, repo?, staging?, topic?, dry_run?}; cross-platform {pr, repo?, staging?, topic?, oses?, playwright?, extra_deps?, soft_deps?, pw_script?, dry_run?}; runs/close {pr, repo?, staging?, topic?}; plan {prs, repo?, staging?}; load {repo?, staging?} (always read-only; it does not use pr/topic/dry_run). Reuse the exact staging/topic from stage for cross-platform/runs/close. notebook route: {backend: kaggle|colab, gpu?, notebooks?, max_steps?, grpo_max_steps?, per_cell_timeout?, wall_timeout?, outdir?, non_interactive?, quiet?, no_smoke_patch?, dry_run?, check_auth?, list_gpus?, env?: [\"KEY=VALUE\"]}; notebooks may be omitted only for check_auth/list_gpus. Treat report.json as authoritative: prepared notebooks discard saved outputs, TIMEOUT/NO_RESULT are infrastructure outcomes, and losses count only when produced by this run. Colab-only session/reuse_session/keep_session leave a billable VM alive until `colab stop -s <name>`; set them only when the user explicitly asks for persistence. script route: {path relative to scripts root, args?}. Empty strings, zero numbers, false flags, and route-irrelevant Colab session fields are ignored. background defaults true; use background:false for quick/read-only calls (runs, load, dry_run, check_auth, list_gpus).".into(),
            input_schema: to_wire(serde_json::json!({
                "type": "object",
                "properties": {
                    "route": {"type": "string", "enum": ["github", "notebook", "script"]},
                    "task_id": {"type":"string", "description":"Optional workbench task association"},
                    "action": {"type": "string", "description": "github only: stage, cross-platform, runs, close, plan, load"},
                    "pr": {"type": "integer", "description": "positive PR number; stage/cross-platform/runs/close only"},
                    "staging": {"type": "string", "description": "github only: staging repo; reuse the stage value for cross-platform/runs/close"},
                    "topic": {"type": "string", "description": "github stage/cross-platform/runs/close only; reuse the stage value"},
                    "playwright": {"type": "boolean", "description": "github cross-platform only"},
                    "extra_deps": {"type": "string", "description": "github cross-platform only"},
                    "soft_deps": {"type": "string", "description": "github cross-platform only"},
                    "pw_script": {"type": "string", "description": "github cross-platform only: PR-specific Playwright script"},
                    "oses": {"type": "array", "items": {"type": "string"}, "description": "github cross-platform runner labels, e.g. [\"ubuntu-24.04-arm\",\"macos-26\"]"},
                    "repo": {"type": "string", "description": "github only: source repo owner/name, e.g. unslothai/unsloth_zoo"},
                    "prs": {"type": "array", "items": {"type": "string"}, "description": "github plan only: PR numbers to spread across staging repos"},
                    "dry_run": {"type": "boolean", "description": "github stage/cross-platform or notebook only"},
                    "backend": {"type": "string", "enum": ["kaggle", "colab"]},
                    "gpu": {"type": "string"},
                    "notebooks": {"type": "array", "items": {"type": "string"}},
                    "max_steps": {"type": "integer"},
                    "grpo_max_steps": {"type": "integer"},
                    "per_cell_timeout": {"type": "integer"},
                    "wall_timeout": {"type": "integer"},
                    "outdir": {"type": "string"},
                    "session": {"type": "string", "description": "Colab: attach to a named persistent VM; it bills until colab stop -s <name>; set only when the user explicitly asks"},
                    "reuse_session": {"type": "boolean", "description": "Colab: one persistent VM for all notebooks; bills; set only when the user explicitly asks"},
                    "keep_session": {"type": "boolean", "description": "Colab: leave the VM alive after the run; it bills until colab stop -s <name>; set only when the user explicitly asks"},
                    "non_interactive": {"type": "boolean"},
                    "quiet": {"type": "boolean"},
                    "no_smoke_patch": {"type": "boolean"},
                    "check_auth": {"type": "boolean"},
                    "list_gpus": {"type": "boolean"},
                    "env": {"type": "array", "items": {"type": "string"}},
                    "path": {"type": "string"},
                    "args": {"type": "array", "items": {"type": "string"}},
                    "background": {"type": "boolean", "description": "default true: run as a background job"}
                },
                "required": ["route"],
                "additionalProperties": false
            })),
            examples: vec![
                r#"{"route": "notebook", "backend": "kaggle", "gpu": "T4x2", "notebooks": ["Llama3.1_(8B)-Alpaca.ipynb"], "max_steps": 5}"#.into(),
                r#"{"route": "github", "action": "stage", "pr": 6807}"#.into(),
                r#"{"route": "github", "action": "cross-platform", "pr": 6870, "playwright": true, "dry_run": true}"#.into(),
                r#"{"route": "github", "action": "cross-platform", "pr": 6870, "oses": ["ubuntu-24.04-arm", "macos-26"], "dry_run": true}"#.into(),
                r#"{"route": "script", "path": "notebook_cloud_run.py", "args": ["--check-auth"]}"#.into(),
            ],
            recovery: evidence::CONTRACT.into(),
            permission_level: tool_catalog::PermissionLevel::Execute,
            use_scope: tool_catalog::UseScope::AllModes,
            presentation: ai::ToolPresentation {
                title: "Run Unsloth helper".into(),
                display_kind: mimir_plugin_sdk::raw::presentation::ToolDisplayKind::Status,
                summary: None,
                locations: vec![],
                result_state: mimir_plugin_sdk::raw::presentation::ToolResultState::Normal,
                preview: mimir_plugin_sdk::raw::presentation::ToolPreviewPolicy::Compact,
                subagent: None,
            },
        },
        expected_generation: None,
        pin_predecessor: false,
    }
}

fn unsloth_job_contribution() -> tool_catalog::Contribution {
    tool_catalog::Contribution {
        callback: agent_handlers::AgentInterceptor::new("unsloth_job"),
        descriptor: tool_catalog::Descriptor {
            name: "unsloth_job".into(),
            summary: "List, inspect, wait for, or cancel local Unsloth helpers. Completion/wait/cancel describe only the local helper, not remote workload success or cancellation; follow returned remote_evidence and next_action.".into(),
            usage: "{\"action\":\"list\"} for all jobs; {\"action\":\"status\",\"id\":N} for a non-blocking output/links check; {\"action\":\"wait\",\"id\":N,\"timeout\":seconds} blocks until completion (default 900s, cap 3600); {\"action\":\"cancel\",\"id\":N} stops the local process. Do not pair a long GPU wait with a quick staging wait when staging inspection can continue first: status both, wait for the quick job, continue its follow-up work, then wait for the GPU job.".into(),
            input_schema: to_wire(serde_json::json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["list", "status", "wait", "cancel"]},
                    "id": {"type": "integer"},
                    "timeout": {"type": "integer", "description": "wait timeout in seconds, default 900"}
                },
                "required": ["action"],
                "additionalProperties": false
            })),
            examples: vec![
                r#"{"action": "list"}"#.into(),
                r#"{"action": "status", "id": 1}"#.into(),
            ],
            recovery: evidence::CONTRACT.into(),
            permission_level: tool_catalog::PermissionLevel::Execute,
            use_scope: tool_catalog::UseScope::AllModes,
            presentation: ai::ToolPresentation {
                title: "Unsloth jobs".into(),
                display_kind: mimir_plugin_sdk::raw::presentation::ToolDisplayKind::Status,
                summary: None,
                locations: vec![],
                result_state: mimir_plugin_sdk::raw::presentation::ToolResultState::Normal,
                preview: mimir_plugin_sdk::raw::presentation::ToolPreviewPolicy::Compact,
                subagent: None,
            },
        },
        expected_generation: None,
        pin_predecessor: false,
    }
}

impl Plugin for Unsloth {
    async fn activate(context: &CallContext) -> Result<Self, String> {
        let raw = plugin_runtime::configuration();
        let config = if raw.trim().is_empty() {
            Config::default()
        } else {
            serde_json::from_str(&raw)
                .map_err(|error| format!("Bad unsloth configuration: {error}"))?
        };
        let tools = tool_catalog::publish(vec![
            unsloth_run_contribution(),
            unsloth_job_contribution(),
            workbench_tool(false),
            workbench_tool(true),
        ])?;
        let command = human_commands::add(&human_commands::Descriptor {
            name: "unsloth-jobs".into(),
            description: "List this session's Unsloth background jobs".into(),
            aliases: vec![],
            argument: human_commands::Argument::None,
            availability: human_commands::Availability::Any,
            order: 40,
        })?;
        let workbench = crate::workbench::host::Workbench::new(context, &config)?;
        let workbench_command = human_commands::add(&human_commands::Descriptor {
            name: "unsloth-tasks".into(),
            description: "Inspect durable Unsloth tasks".into(),
            aliases: vec![],
            argument: human_commands::Argument::Optional("task ID".into()),
            availability: human_commands::Availability::Any,
            order: 41,
        })?;
        let skill = mimir_plugin_sdk::raw::prompt_context::add_skill(
            "unsloth-workbench",
            "Coordinate Unsloth investigations, fixes, live validation, PR delivery and fork-mirror review",
            40,
        )?;
        Ok(Self {
            workbench,
            _workbench_command: workbench_command,
            _skill: skill,
            config,
            jobs: RefCell::new(BTreeMap::new()),
            next_id: std::cell::Cell::new(1),
            services: RefCell::new(Vec::new()),
            _tools: tools,
            _command: command,
        })
    }
}

impl Tools for Unsloth {
    async fn intercept_tool_execution(
        &self,
        context: &CallContext,
        handler: &str,
        input: ai::ToolExecution,
    ) -> Result<ai::ToolResult, String> {
        let result = match handler {
            "unsloth_task" => {
                let request = mimir_plugin_sdk::json::from_wire(input.input)?;
                self.workbench
                    .task(context, request)
                    .await
                    .map(|v| serde_json::to_string_pretty(&v).unwrap())
            }
            "unsloth_environment" => {
                let request = mimir_plugin_sdk::json::from_wire(input.input)?;
                self.workbench
                    .environment(context, request)
                    .await
                    .map(|v| serde_json::to_string_pretty(&v).unwrap())
            }
            "unsloth_run" => self.execute(context, input.input).await,
            "unsloth_job" => {
                let value = mimir_plugin_sdk::json::decode(input.input)?;
                #[derive(Deserialize)]
                struct JobRequest {
                    action: String,
                    id: Option<u64>,
                    timeout: Option<u64>,
                }
                let request: JobRequest =
                    serde_json::from_value(value).map_err(|error| error.to_string())?;
                self.job_action(context, &request.action, request.id, request.timeout)
                    .await
            }
            other => Err(format!("Unknown unsloth tool: {other}")),
        };
        let is_error = result.is_err();
        Ok(ai::ToolResult {
            content: result.unwrap_or_else(|error| error),
            model_content: None,
            is_error,
            metadata: None,
            output_profile: to_wire(serde_json::json!({"profile": "generic"})),
            presentation: Some(ai::ToolPresentationOverride {
                title: Some(
                    if is_error {
                        "Unsloth run failed"
                    } else {
                        "Unsloth run"
                    }
                    .into(),
                ),
                display_kind: Some(mimir_plugin_sdk::raw::presentation::ToolDisplayKind::Status),
                summary: None,
                locations: None,
                result_state: None,
                preview: None,
                subagent: None,
            }),
            display_content: vec![],
            retry_policy: ai::ToolRetryPolicy::Retryable,
            model_guidance: None,
        })
    }
}

impl Commands for Unsloth {
    async fn command(
        &self,
        context: &CallContext,
        request: CommandRequest,
    ) -> Result<CommandOutcome, String> {
        if request.name.ends_with("unsloth-tasks") {
            let action = if request.tail.trim().is_empty() {
                crate::workbench::model::TaskRequest::List
            } else {
                crate::workbench::model::TaskRequest::Inspect {
                    id: request.tail.trim().into(),
                }
            };
            return Ok(CommandOutcome::Display(
                serde_json::to_string_pretty(&self.workbench.task(context, action).await?).unwrap(),
            ));
        }
        Ok(CommandOutcome::Display(self.job_list_text()))
    }
}

impl Services for Unsloth {
    async fn run_service(
        &self,
        context: &CallContext,
        name: &str,
        input: ai::JsonValue,
    ) -> Result<(), String> {
        if name == "workbench-task" {
            return self
                .workbench
                .run_task(context, mimir_plugin_sdk::json::decode(input)?)
                .await;
        }
        if name == "workbench-environment" {
            return self
                .workbench
                .run_environment(context, mimir_plugin_sdk::json::decode(input)?)
                .await;
        }
        if name != "job" {
            return Err(format!("Unknown unsloth service: {name}"));
        }
        let value = mimir_plugin_sdk::json::decode(input)?;
        let plan: Plan = serde_json::from_value(value).map_err(|error| error.to_string())?;
        let job = self
            .jobs
            .borrow()
            .get(&plan.id)
            .cloned()
            .ok_or("Job disappeared before its service started")?;
        if *job.state.borrow() == "cancelled" {
            return Ok(());
        }

        *job.state.borrow_mut() = "running".into();
        let running = match process::start(context, &start_options(&plan.program, &plan.argv), None)
        {
            Ok(running) => running,
            Err(error) => {
                *job.state.borrow_mut() = format!("helper start failed ({error:?})");
                self.save_recent();
                return Err(format!("Cannot start job {}: {error:?}", plan.id));
            }
        };
        let out_stream = running.stdout.data;
        let err_stream = running.stderr.data;
        let stdout_completion = running.stdout.completion;
        let stderr_completion = running.stderr.completion;
        let child = running.child;
        let completion = running.completion;
        *job.child.borrow_mut() = Some(child);
        let (status, _, _) = futures::join!(
            async move { completion.await },
            drain_into(out_stream, &job.out),
            drain_into(err_stream, &job.err)
        );
        drop(stdout_completion);
        drop(stderr_completion);
        job.child.borrow_mut().take();
        let summary = match status {
            Ok(status) => evidence::helper_exit(status.success, status.code),
            Err(process::ProcessError::Cancelled) => "cancelled".to_string(),
            Err(process::ProcessError::Deadline) => "deadline".to_string(),
            Err(error) => format!("failed ({error:?})"),
        };
        *job.state.borrow_mut() = summary.clone();
        let _ = context.emit_diagnostic(
            plugin_runtime::Severity::Info,
            "unsloth-job-finished",
            &format!(
                "job {} {}: {}",
                job.id,
                summary,
                truncate(&job.status_text())
            ),
        );
        self.save_recent();
        Ok(())
    }
}

fn workbench_tool(environment: bool) -> tool_catalog::Contribution {
    let (name, summary, schema) = if environment {
        (
            "unsloth_environment",
            "Prepare isolated task worktrees, reserve B200 memory/ports, launch and stop owned environments",
            mimir_plugin_sdk::json::schema::<crate::workbench::model::EnvironmentRequest>(),
        )
    } else {
        (
            "unsloth_task",
            "Create and control durable Unsloth tasks; record revision-bound evidence and PR publication receipts",
            mimir_plugin_sdk::json::schema::<crate::workbench::model::TaskRequest>(),
        )
    };
    let usage = if environment {
        "Actions: prepare, reserve, launch, stop, inspect. id is the task ID. reserve without port reserves no port; supply a free explicit port for a server. launch uses argv in the task worktree, not a shell command; no cwd field. inspect requires id; there is no list action. Await stop/cleanup and inspect before reusing resources."
    } else {
        "Actions: create, list, inspect, archive, start, resume, steer, cancel, cleanup, pin, evidence, publication, review_round, checkpoint, finish. create takes spec; omit max_review_rounds unless needed (valid range 1–20, never zero). start takes id only; new instructions belong in spec.objective. pin takes revision AND base_revision AND comparison (current_main/original_pr/new_fix). evidence takes a nested evidence object; artifacts are absolute nonempty file paths inside the task evidence_root. finish takes id and summary only; put limitations in summary. checkpoint records a phase barrier, not completion. resume may include message with the next phase instructions; it reuses the saved conversation. steer is for active workers. There is no wait action: inspect for progress. Workers cannot create/start/resume tasks. Queued controls are not cleanup proof."
    }.into();
    tool_catalog::Contribution {
        callback: agent_handlers::AgentInterceptor::new(name),
        descriptor: tool_catalog::Descriptor {
            name: name.into(), summary: summary.into(), usage,
            input_schema: schema,
            examples: crate::workbench::model::tool_examples(environment),
            recovery: "Correct the named schema field and retry; an invalid call does not mean the action is unavailable. Inspect task state after interruptions. Never substitute local JSON for evidence/checkpoint tool records. Publish only within user authorization.".into(),
            permission_level: tool_catalog::PermissionLevel::Execute,
            use_scope: tool_catalog::UseScope::AllModes,
            presentation: ai::ToolPresentation {
                title: if environment { "Unsloth environment" } else { "Unsloth task" }.into(),
                display_kind: mimir_plugin_sdk::raw::presentation::ToolDisplayKind::Status,
                summary: None, locations: vec![],
                result_state: mimir_plugin_sdk::raw::presentation::ToolResultState::Normal,
                preview: mimir_plugin_sdk::raw::presentation::ToolPreviewPolicy::Compact,
                subagent: None,
            },
        },
        expected_generation: None,
        pin_predecessor: false,
    }
}

impl LazySkills for Unsloth {
    async fn load_skill(
        &self,
        _: &CallContext,
        request: mimir_plugin_sdk::exports::lazy_skill_handler::PromptRequest,
    ) -> Result<String, String> {
        if request.path.is_some() {
            return Err("Workbench skill has no additional resources".into());
        }
        Ok(crate::workbench::model::SKILL.into())
    }
}

mimir_plugin_sdk::export!(Unsloth, tools, commands, services, lazy_skills);
