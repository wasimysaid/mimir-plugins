use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
};

use mimir_plugin_sdk::{
    CallContext, Capability, Commands, Plugin, ToolExecution, ToolPreExecution,
    exports::human_command_handler::{CommandOutcome, CommandRequest},
    has, json,
    raw::{
        agent_handlers, agent_interception, agent_types as ai, host_paths, human_commands, process,
        session_control, tool_catalog,
    },
    tool, tool_updates,
    wit_bindgen::StreamResult,
    wit_stream,
};
use serde::{Deserialize, Serialize};

const NAME: &str = "shell";
const PERMISSIONS: &str = "permissions";
const EDIT_TOOLS: [&str; 2] = ["edit_file", "write_file"];
const EDIT_REASON: &str = "Ask before edits is on, so the user decides on each file edit.";
const OUTPUT_LIMIT: usize = 32 * 1024;
const SUMMARY: &str =
    "Run a foreground terminal command from the current Studio project in Build mode.";

#[derive(Copy, Clone, Default, PartialEq, Eq, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Ask,
    #[default]
    Auto,
    Off,
    Full,
}

impl Mode {
    fn label(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Auto => "auto",
            Self::Off => "off",
            Self::Full => "full",
        }
    }
}

#[derive(Copy, Clone, Default, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Edits {
    Ask,
    #[default]
    Allow,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
    command: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    terminal: Option<Mode>,
    edits: Option<Edits>,
    allow_edits_until_goal_ends: Option<bool>,
}

struct Runner {
    python: String,
    script: String,
}

struct Output {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Output {
    fn tool_result(self) -> ai::ToolResult {
        let mut result = format!(
            "Exit status: {}",
            self.code
                .map_or_else(|| "terminated".to_string(), |n| n.to_string())
        );
        if !self.stdout.is_empty() {
            result.push('\n');
            result.push_str(&self.stdout);
        }
        if !self.stderr.is_empty() {
            result.push_str("\nstderr:\n");
            result.push_str(&self.stderr);
        }
        ai::ToolResult {
            is_error: self.code != Some(0),
            ..tool::text(result)
        }
    }
}

#[derive(Clone, Copy)]
enum Action {
    Check,
    Run,
}

impl Runner {
    fn from_host() -> Option<Self> {
        Some(Self {
            python: std::env::var("UNSLOTH_CODING_SANDBOX_PYTHON").ok()?,
            script: std::env::var("UNSLOTH_CODING_SANDBOX_RUNNER").ok()?,
        })
    }

    async fn invoke(
        &self,
        context: &CallContext,
        request: &Request,
        mode: Mode,
        action: Action,
    ) -> Result<Output, String> {
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        let working_directory =
            host_paths::to_host(cwd.to_str().ok_or("Workspace path must be UTF-8")?)?;
        let request = serde_json::to_vec(request).map_err(|e| e.to_string())?;
        let verb = match action {
            Action::Check => "check",
            Action::Run => "run",
        };
        let (mut input, reader) = wit_stream::new();
        let running = process::start(
            context,
            &process::StartOptions {
                program: self.python.clone(),
                arguments: vec![
                    "-I".into(),
                    self.script.clone(),
                    mode.label().into(),
                    verb.into(),
                ],
                working_directory: Some(working_directory),
                environment: Vec::new(),
            },
            Some(reader),
        )
        .map_err(|e| format!("Could not start the Studio terminal: {e:?}"))?;
        let stream = matches!(action, Action::Run);
        let (unsent, stdout, stderr, status, stdin_status) = futures::join!(
            async {
                let remaining = input.write_all(request).await;
                drop(input);
                remaining
            },
            output(
                context,
                running.stdout,
                stream.then_some(tool_updates::stdout)
            ),
            output(
                context,
                running.stderr,
                stream.then_some(tool_updates::stderr)
            ),
            async { running.completion.await },
            async { running.stdin_completion.await }
        );
        let status = status.map_err(|e| format!("Studio terminal stopped: {e:?}"))?;
        if !unsent.is_empty() || stdin_status.is_err() {
            return Err("Studio terminal did not receive the complete command.".into());
        }
        Ok(Output {
            code: status.code,
            stdout: stdout?,
            stderr: stderr?,
        })
    }
}

type Report = fn(&CallContext, Vec<u8>) -> Result<(), String>;

async fn output(
    context: &CallContext,
    mut stream: process::Output,
    report: Option<Report>,
) -> Result<String, String> {
    let mut bytes = Vec::new();
    let mut truncated = false;
    loop {
        let (state, chunk) = stream.data.read(Vec::with_capacity(8192)).await;
        let len = chunk.len().min(OUTPUT_LIMIT - bytes.len());
        if len > 0 {
            bytes.extend_from_slice(&chunk[..len]);
            if let Some(report) = report {
                report(context, chunk[..len].to_vec())?;
            }
        }
        truncated |= len < chunk.len();
        if matches!(state, StreamResult::Dropped) {
            break;
        }
    }
    stream
        .completion
        .await
        .map_err(|e| format!("Studio terminal output failed: {e:?}"))?;
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    if truncated {
        text.push_str("\n[output truncated]");
    }
    Ok(text)
}

// A declined or cancelled call can finish without an execution callback. Keep a bounded
// set of one-use admissions, and reject a late call if its entry has been retired.
#[derive(Default)]
struct Permissions {
    mode: Cell<Mode>,
    edits: Cell<Edits>,
    /// The goal whose end revokes the user's "allow edits until the goal ends".
    edit_grant: RefCell<Option<String>>,
    admissions: RefCell<VecDeque<(String, String, Mode)>>,
}

impl Permissions {
    fn select(&self, mode: Mode) {
        if self.mode.replace(mode) != mode {
            self.admissions.borrow_mut().clear();
        }
    }

    fn admit(&self, id: String, command: String, mode: Mode) {
        let mut admissions = self.admissions.borrow_mut();
        admissions.retain(|(previous, _, _)| *previous != id);
        if admissions.len() == 64 {
            admissions.pop_front();
        }
        admissions.push_back((id, command, mode));
    }

    fn take(&self, id: &str, command: &str) -> Option<Mode> {
        let mut admissions = self.admissions.borrow_mut();
        let index = admissions.iter().position(|(call, _, _)| call == id)?;
        let (_, admitted, mode) = admissions.remove(index)?;
        (admitted == command && self.mode.get() == mode).then_some(mode)
    }

    fn select_edits(&self, edits: Edits) {
        self.edits.set(edits);
        self.edit_grant.replace(None);
    }

    fn expire_edit_grant(&self, active_goal: Option<&str>) {
        let mut grant = self.edit_grant.borrow_mut();
        if grant.as_deref() != active_goal {
            *grant = None;
        }
    }

    fn review_edit(&self, input: ai::ToolPreExecution) -> ai::ToolPreExecutionOutcome {
        if self.edits.get() == Edits::Allow || self.edit_grant.borrow().is_some() {
            return ai::ToolPreExecutionOutcome::Continue(input);
        }
        ai::ToolPreExecutionOutcome::Ask(ai::ToolPreExecutionDecision {
            value: input,
            reason: EDIT_REASON.into(),
        })
    }

    fn display(&self) -> String {
        serde_json::json!({
            "terminal": self.mode.get().label(),
            "edits": self.edits.get(),
            "allow_edits_until_goal_ends": self.edit_grant.borrow().is_some(),
        })
        .to_string()
    }
}

struct Terminal {
    runner: Option<Runner>,
    permissions: Permissions,
    _tool: Option<tool_catalog::Registration>,
    _command: Option<human_commands::Registration>,
}

impl Plugin for Terminal {
    async fn activate(_: &CallContext) -> Result<Self, String> {
        let runner = Runner::from_host();
        let registration = if has(Capability::ToolCatalog) && has(Capability::AgentRuntime) {
            if let Some(current) = tool_catalog::inspect(NAME) {
                let descriptor = tool_catalog::Descriptor {
                    name: NAME.into(),
                    summary: SUMMARY.into(),
                    usage: SUMMARY.into(),
                    input_schema: json::encode(serde_json::json!({
                        "type":"object","properties":{"command":{"type":"string"}},
                        "required":["command"],"additionalProperties":false
                    })),
                    examples: vec![r#"{"command":"git status --short"}"#.into()],
                    recovery: "Check the command and the selected worktree.".into(),
                    permission_level: tool_catalog::PermissionLevel::Execute,
                    presentation: tool::presentation(
                        "Studio terminal",
                        tool::ToolDisplayKind::Shell,
                    ),
                };
                agent_interception::register(
                    agent_handlers::AgentInterceptor::new("approve-studio-shell"),
                    agent_interception::Point::ToolPreExecution,
                    agent_interception::Placement::Normal,
                )?;
                Some(tool_catalog::publish(vec![tool_catalog::Contribution {
                    descriptor,
                    callback: agent_handlers::AgentInterceptor::new(NAME),
                    expected_generation: Some(current.generation),
                    pin_predecessor: false,
                }])?)
            } else {
                None
            }
        } else {
            None
        };
        let command =
            if registration.is_some() && runner.is_some() && has(Capability::HumanCommands) {
                Some(human_commands::add(&human_commands::Descriptor {
                    name: PERMISSIONS.into(),
                    description: "Show or choose this conversation's Studio permissions".into(),
                    argument: human_commands::Argument::Optional("JSON permissions change".into()),
                    availability: human_commands::Availability::Any,
                    aliases: Vec::new(),
                    order: 0,
                })?)
            } else {
                None
            };
        Ok(Self {
            runner,
            permissions: Permissions::default(),
            _tool: registration,
            _command: command,
        })
    }
}

impl Terminal {
    async fn refresh_edit_grant(&self, context: &CallContext) -> Result<(), String> {
        if self.permissions.edit_grant.borrow().is_some() {
            let goal = active_goal(context).await?;
            self.permissions.expire_edit_grant(goal.as_deref());
        }
        Ok(())
    }
}

impl Commands for Terminal {
    async fn command(
        &self,
        context: &CallContext,
        request: CommandRequest,
    ) -> Result<CommandOutcome, String> {
        if !request.tail.trim().is_empty() {
            let change: Change = serde_json::from_str(&request.tail)
                .map_err(|e| format!("Invalid permissions change: {e}"))?;
            let goal = match change.allow_edits_until_goal_ends {
                Some(true) => Some(active_goal(context).await?.ok_or(
                    "Edits can be allowed until the goal ends only while a goal is active.",
                )?),
                _ => None,
            };
            if let Some(mode) = change.terminal {
                self.permissions.select(mode);
            }
            if let Some(edits) = change.edits {
                self.permissions.select_edits(edits);
            }
            if change.allow_edits_until_goal_ends.is_some() {
                self.permissions.edit_grant.replace(goal);
            }
        }
        self.refresh_edit_grant(context).await?;
        Ok(CommandOutcome::Display(self.permissions.display()))
    }
}

async fn session_state(
    context: &CallContext,
) -> Result<Option<session_control::ViewState>, String> {
    let Some(session) = session_control::current(context)
        .map_err(|e| format!("Could not resolve the Studio session: {e:?}"))?
    else {
        return Ok(None);
    };
    session
        .state(context)
        .await
        .map(Some)
        .map_err(|e| format!("Could not read the Studio session: {e:?}"))
}

async fn active_goal(context: &CallContext) -> Result<Option<String>, String> {
    Ok(session_state(context)
        .await?
        .and_then(|state| state.goal)
        .filter(|goal| goal.phase == session_control::GoalPhase::Active)
        .map(|goal| goal.id))
}

async fn require_build_session(context: &CallContext) -> Result<(), String> {
    let state = session_state(context)
        .await?
        .ok_or("The Studio terminal requires a live Build session.")?;
    match state.configuration.mode {
        session_control::Mode::Build => Ok(()),
        session_control::Mode::Plan => Err(
            "Use read-only project tools in Plan mode or switch to Build to run terminal commands."
                .into(),
        ),
    }
}

impl ToolPreExecution for Terminal {
    async fn intercept_tool_pre_execution(
        &self,
        context: &CallContext,
        _: &str,
        input: ai::ToolPreExecution,
    ) -> Result<ai::ToolPreExecutionOutcome, String> {
        if EDIT_TOOLS.contains(&input.tool_name.as_str()) {
            self.refresh_edit_grant(context).await?;
            return Ok(self.permissions.review_edit(input));
        }
        if input.tool_name != NAME {
            return Ok(ai::ToolPreExecutionOutcome::Continue(input));
        }
        let Some(runner) = self.runner.as_ref() else {
            return Ok(ai::ToolPreExecutionOutcome::Deny(
                ai::ToolPreExecutionDecision {
                    value: input,
                    reason: "Studio terminal is unavailable.".into(),
                },
            ));
        };
        if let Err(reason) = require_build_session(context).await {
            return Ok(ai::ToolPreExecutionOutcome::Deny(
                ai::ToolPreExecutionDecision {
                    value: input,
                    reason,
                },
            ));
        }
        let request: Request = json::from_wire(input.input.clone())
            .map_err(|e| format!("Invalid Studio terminal command: {e}"))?;
        let mode = self.permissions.mode.get();
        let ask = match mode {
            Mode::Ask => true,
            Mode::Off | Mode::Full => false,
            Mode::Auto => {
                let result = runner
                    .invoke(context, &request, mode, Action::Check)
                    .await?;
                match result.code {
                    Some(0) => false,
                    Some(10) => true,
                    _ => {
                        return Ok(ai::ToolPreExecutionOutcome::Deny(
                            ai::ToolPreExecutionDecision {
                                value: input,
                                reason: "Studio could not check the terminal command.".into(),
                            },
                        ));
                    }
                }
            }
        };
        self.permissions
            .admit(input.tool_call_id.clone(), request.command, mode);
        if ask {
            Ok(ai::ToolPreExecutionOutcome::Ask(
                ai::ToolPreExecutionDecision {
                    value: input,
                    reason: "Run this command in the project's Studio sandbox.".into(),
                },
            ))
        } else {
            Ok(ai::ToolPreExecutionOutcome::Continue(input))
        }
    }
}

impl ToolExecution for Terminal {
    async fn intercept_tool_execution(
        &self,
        context: &CallContext,
        _: &str,
        input: ai::ToolExecution,
    ) -> Result<ai::ToolResult, String> {
        let runner = self
            .runner
            .as_ref()
            .ok_or("Studio terminal is unavailable.")?;
        let request: Request = json::from_wire(input.input)
            .map_err(|e| format!("Invalid Studio terminal command: {e}"))?;
        let mode = self
            .permissions
            .take(&input.tool_call_id, &request.command)
            .ok_or("The terminal command or its permissions changed. Submit it again.")?;
        require_build_session(context).await?;
        Ok(runner
            .invoke(context, &request, mode, Action::Run)
            .await?
            .tool_result())
    }
}

mimir_plugin_sdk::export!(Terminal, commands, tool_pre_execution, tool_execution);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_changes_and_admissions_are_scoped_to_one_activation() {
        let first = Permissions::default();
        let second = Permissions::default();
        first.admit("1".into(), "ls".into(), Mode::Auto);
        first.select(Mode::Full);
        assert_eq!(first.take("1", "ls"), None);
        assert_eq!(second.mode.get(), Mode::Auto);
        first.admit("2".into(), "pwd".into(), Mode::Full);
        assert_eq!(second.take("2", "pwd"), None);
        assert_eq!(first.take("2", "pwd"), Some(Mode::Full));
        assert_eq!(first.take("2", "pwd"), None);
    }

    fn edit(tool_name: &str) -> ai::ToolPreExecution {
        ai::ToolPreExecution {
            tool_call_id: "call".into(),
            tool_name: tool_name.into(),
            input: json::encode(
                serde_json::json!({"path":"src/download.py","old_string":"a","new_string":"b"}),
            ),
            context: vec!["kept".into()],
            turn: 3,
            message_count: 9,
        }
    }

    fn wire(value: &ai::ToolPreExecution) -> serde_json::Value {
        serde_json::to_value(value).unwrap()
    }

    #[test]
    fn edits_pass_through_untouched_unless_ask_before_edits_is_on() {
        let permissions = Permissions::default();
        for tool in EDIT_TOOLS {
            match permissions.review_edit(edit(tool)) {
                ai::ToolPreExecutionOutcome::Continue(value) => {
                    assert_eq!(wire(&value), wire(&edit(tool)));
                }
                _ => panic!("{tool} was intercepted with edits allowed"),
            }
        }
        permissions.edits.set(Edits::Ask);
        for tool in EDIT_TOOLS {
            match permissions.review_edit(edit(tool)) {
                ai::ToolPreExecutionOutcome::Ask(decision) => {
                    assert_eq!(wire(&decision.value), wire(&edit(tool)));
                    assert_eq!(decision.reason, EDIT_REASON);
                }
                _ => panic!("{tool} was not held for approval"),
            }
        }
        assert_eq!(
            permissions.display(),
            r#"{"allow_edits_until_goal_ends":false,"edits":"ask","terminal":"auto"}"#
        );
    }

    #[test]
    fn an_edit_grant_lasts_until_its_goal_is_no_longer_active() {
        let permissions = Permissions::default();
        permissions.select_edits(Edits::Ask);
        permissions.edit_grant.replace(Some("goal-1".into()));
        permissions.expire_edit_grant(Some("goal-1"));
        assert!(matches!(
            permissions.review_edit(edit("edit_file")),
            ai::ToolPreExecutionOutcome::Continue(_)
        ));
        permissions.expire_edit_grant(None);
        assert!(matches!(
            permissions.review_edit(edit("write_file")),
            ai::ToolPreExecutionOutcome::Ask(_)
        ));

        permissions.edit_grant.replace(Some("goal-1".into()));
        permissions.expire_edit_grant(Some("goal-2"));
        assert!(
            permissions.edit_grant.borrow().is_none(),
            "a new goal does not inherit the grant"
        );
        permissions.edit_grant.replace(Some("goal-2".into()));
        permissions.select_edits(Edits::Ask);
        assert!(
            permissions.edit_grant.borrow().is_none(),
            "choosing a setting ends the grant"
        );
    }

    #[test]
    fn changing_the_checked_command_consumes_its_admission() {
        let permissions = Permissions::default();
        permissions.admit("1".into(), "ls".into(), Mode::Auto);
        assert_eq!(permissions.take("1", "pwd"), None);
        assert_eq!(permissions.take("1", "ls"), None);
    }
}
