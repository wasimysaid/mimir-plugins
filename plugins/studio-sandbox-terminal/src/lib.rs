use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
};

use mimir_plugin_sdk::{
    CallContext, Capability, Commands, Plugin, ShellLaunch, ToolPreExecution,
    exports::human_command_handler::{CommandOutcome, CommandRequest},
    has, json,
    raw::{
        agent_handlers, agent_interception, agent_types as ai, host_paths, human_commands,
        plugin_state::{self, StateScope},
        process, session_control,
    },
    wit_bindgen::StreamResult,
    wit_stream,
};
use serde::{Deserialize, Serialize};

const SHELL: &str = "shell";
const PERMISSIONS: &str = "permissions";
const EDIT_TOOLS: [&str; 2] = ["edit_file", "write_file"];
const EDIT_REASON: &str = "Ask before edits is on.";
const UNREADABLE: &str =
    "This conversation's saved permissions could not be read, so the defaults are in use.";
const UNSAVED: &str =
    "These permissions could not be saved, so they last only until this conversation is reopened.";

#[derive(Copy, Clone, Default, PartialEq, Eq, Debug, Deserialize, Serialize)]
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    terminal: Option<Mode>,
    edits: Option<Edits>,
    allow_edits_until_goal_ends: Option<bool>,
}

#[derive(Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum ShellAction {
    #[default]
    Run,
    Inspect,
    Terminate,
}

/// The part of the native `shell` input this plugin reads.
#[derive(Deserialize)]
struct ShellInput {
    #[serde(default)]
    action: ShellAction,
    #[serde(default)]
    command: String,
}

struct Runner {
    python: String,
    script: String,
}

impl Runner {
    fn from_host() -> Option<Self> {
        Some(Self {
            python: std::env::var("UNSLOTH_CODING_SANDBOX_PYTHON").ok()?,
            script: std::env::var("UNSLOTH_CODING_SANDBOX_RUNNER").ok()?,
        })
    }

    /// The runner's verdict on a command: 0 runs, 10 asks. `None` when it exited
    /// without a code or could not be started.
    async fn check(&self, context: &CallContext, command: &str, mode: Mode) -> Option<i32> {
        let cwd = std::env::current_dir().ok()?;
        let working_directory = host_paths::to_host(cwd.to_str()?).ok()?;
        let request = serde_json::json!({ "command": command }).to_string();
        let (mut input, reader) = wit_stream::new();
        let running = process::start(
            context,
            &process::StartOptions {
                program: self.python.clone(),
                arguments: vec![
                    "-I".into(),
                    self.script.clone(),
                    mode.label().into(),
                    "check".into(),
                ],
                working_directory: Some(working_directory),
                environment: Vec::new(),
            },
            Some(reader),
        )
        .ok()?;
        let (unsent, (), (), status, stdin_status) = futures::join!(
            async {
                let remaining = input.write_all(request.into_bytes()).await;
                drop(input);
                remaining
            },
            drain(running.stdout),
            drain(running.stderr),
            async { running.completion.await },
            async { running.stdin_completion.await }
        );
        if !unsent.is_empty() || stdin_status.is_err() {
            return None;
        }
        status.ok()?.code
    }

    /// Wraps a launch in `python -I RUNNER MODE exec SESSION ROOT`, followed by
    /// the shell's own argv.
    fn launcher(&self, mode: Mode, session: ai::Mode) -> Result<ai::ShellLauncher, String> {
        let root = std::env::current_dir().map_err(|e| e.to_string())?;
        let root = host_paths::to_host(root.to_str().ok_or("Project path must be UTF-8")?)?;
        let session = match session {
            ai::Mode::Build => "build",
            ai::Mode::Plan => "plan",
        };
        Ok(ai::ShellLauncher {
            program: self.python.clone(),
            arguments: vec![
                "-I".into(),
                self.script.clone(),
                mode.label().into(),
                "exec".into(),
                session.into(),
                root,
            ],
        })
    }
}

async fn drain(mut output: process::Output) {
    loop {
        let (state, _) = output.data.read(Vec::with_capacity(1024)).await;
        if matches!(state, StreamResult::Dropped) {
            return;
        }
    }
}

/// What the user chose for this session. Stored under the session's ID in the
/// plugin's global state, so it survives a Mimir restart.
#[derive(Clone, Default, PartialEq, Eq, Debug, Deserialize, Serialize)]
struct Settings {
    terminal: Mode,
    edits: Edits,
    /// The goal whose end revokes the user's "allow edits until the goal ends".
    edit_grant: Option<String>,
}

// A declined or cancelled call never launches. Keep a bounded set of one-use
// admissions, and refuse a late launch whose entry has been retired.
/// Where a session's settings are saved.
struct Saved {
    key: Vec<u8>,
    save: fn(&[u8], &Settings) -> Result<(), String>,
}

#[derive(Default)]
struct Permissions {
    settings: RefCell<Settings>,
    admissions: RefCell<VecDeque<(String, String, Mode)>>,
    saved: Option<Saved>,
    /// A sentence for the person, shown once with the next permissions reply.
    notice: Cell<Option<&'static str>>,
}

impl Permissions {
    /// Restores a session's settings from its stored entry. An entry that cannot
    /// be read or parsed leaves the defaults, and the person is told.
    fn restore(saved: Option<Saved>, stored: Result<Option<Vec<u8>>, String>) -> Self {
        let restored = match stored {
            Ok(None) => Ok(Settings::default()),
            Ok(Some(value)) => serde_json::from_slice(&value).map_err(|e| e.to_string()),
            Err(error) => Err(error),
        };
        let (settings, notice) = match restored {
            Ok(settings) => (settings, None),
            Err(error) => {
                eprintln!("Could not restore the Studio permissions: {error}");
                (Settings::default(), Some(UNREADABLE))
            }
        };
        Self {
            settings: RefCell::new(settings),
            admissions: RefCell::default(),
            saved,
            notice: Cell::new(notice),
        }
    }

    fn mode(&self) -> Mode {
        self.settings.borrow().terminal
    }

    /// Applies `next` at once, then saves it so a restart restores it. A failed
    /// save keeps `next` in force and tells the person.
    fn apply(&self, next: Settings) {
        let previous = self.settings.replace(next.clone());
        if previous == next {
            return;
        }
        if previous.terminal != next.terminal {
            self.admissions.borrow_mut().clear();
        }
        if let Some(saved) = &self.saved
            && let Err(error) = (saved.save)(&saved.key, &next)
        {
            eprintln!("Could not save the Studio permissions: {error}");
            self.notice.set(Some(UNSAVED));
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
        (admitted == command && self.mode() == mode).then_some(mode)
    }

    fn change(&self, change: Change, active_goal: Option<String>) {
        let mut next = self.settings.borrow().clone();
        if let Some(mode) = change.terminal {
            next.terminal = mode;
        }
        if let Some(edits) = change.edits {
            next.edits = edits;
            next.edit_grant = None;
        }
        if change.allow_edits_until_goal_ends.is_some() {
            next.edit_grant = active_goal;
        }
        self.apply(next);
    }

    fn expire_edit_grant(&self, active_goal: Option<&str>) {
        let mut next = self.settings.borrow().clone();
        if next.edit_grant.as_deref() != active_goal {
            next.edit_grant = None;
        }
        self.apply(next);
    }

    fn review_edit(&self, input: ai::ToolPreExecution) -> ai::ToolPreExecutionOutcome {
        let settings = self.settings.borrow();
        if settings.edits == Edits::Allow || settings.edit_grant.is_some() {
            return ai::ToolPreExecutionOutcome::Continue(input);
        }
        ai::ToolPreExecutionOutcome::Ask(ai::ToolPreExecutionDecision {
            value: input,
            reason: EDIT_REASON.into(),
        })
    }

    fn display(&self) -> String {
        let settings = self.settings.borrow();
        let mut reply = serde_json::json!({
            "terminal": settings.terminal,
            "edits": settings.edits,
            "allow_edits_until_goal_ends": settings.edit_grant.is_some(),
        });
        if let Some(notice) = self.notice.take() {
            reply["notice"] = notice.into();
        }
        reply.to_string()
    }
}

/// How to bring a session's stored entry, at `current` revision, to `settings`.
/// Only sessions with a choice of their own keep an entry.
#[derive(Debug, PartialEq, Eq)]
enum Write {
    Keep,
    Delete(u64),
    Put(Option<u64>),
}

fn write_for(current: Option<u64>, settings: &Settings) -> Write {
    match current {
        Some(revision) if *settings == Settings::default() => Write::Delete(revision),
        None if *settings == Settings::default() => Write::Keep,
        _ => Write::Put(current),
    }
}

fn store(key: &[u8], settings: &Settings) -> Result<(), String> {
    let current = plugin_state::get(StateScope::Global, key)
        .map_err(|error| format!("{error:?}"))?
        .map(|entry| entry.revision);
    match write_for(current, settings) {
        Write::Keep => Ok(()),
        Write::Delete(revision) => plugin_state::delete(StateScope::Global, key, revision),
        Write::Put(expected) => plugin_state::put(
            StateScope::Global,
            key,
            expected,
            &serde_json::to_vec(settings).expect("settings serialize"),
        )
        .map(drop),
    }
    .map_err(|error| format!("{error:?}"))
}

struct Terminal {
    runner: Option<Runner>,
    permissions: Permissions,
    _command: Option<human_commands::Registration>,
}

impl Plugin for Terminal {
    async fn activate(context: &CallContext) -> Result<Self, String> {
        let runner = Runner::from_host();
        let intercepts = has(Capability::AgentRuntime);
        if intercepts {
            for (id, point) in [
                ("approve-studio-shell", ai::Point::ToolPreExecution),
                ("launch-studio-shell", ai::Point::ShellLaunch),
            ] {
                agent_interception::register(
                    agent_handlers::AgentInterceptor::new(id),
                    point,
                    ai::Placement::Normal,
                )?;
            }
        }
        // Only the interceptors above can fail activation: without them Mimir
        // would start shell commands directly, outside the sandbox.
        let command = if intercepts && runner.is_some() && has(Capability::HumanCommands) {
            human_commands::add(&human_commands::Descriptor {
                name: PERMISSIONS.into(),
                description: "Show or choose this conversation's Studio permissions".into(),
                argument: human_commands::Argument::Optional("JSON permissions change".into()),
                availability: human_commands::Availability::Any,
                aliases: Vec::new(),
                order: 0,
            })
            .inspect_err(|error| eprintln!("Could not add the permissions command: {error}"))
            .ok()
        } else {
            None
        };
        let session = context
            .snapshot()
            .inspect_err(|error| eprintln!("Could not identify the Studio session: {error}"))
            .ok()
            .and_then(|operation| operation.session_id);
        let saved = session.map(|id| Saved {
            key: format!("permissions/{id}").into_bytes(),
            save: store,
        });
        let stored = match &saved {
            Some(saved) => plugin_state::get(StateScope::Global, &saved.key)
                .map(|entry| entry.map(|entry| entry.value))
                .map_err(|error| format!("{error:?}")),
            None => Ok(None),
        };
        Ok(Self {
            runner,
            permissions: Permissions::restore(saved, stored),
            _command: command,
        })
    }
}

impl Terminal {
    async fn refresh_edit_grant(&self, context: &CallContext) -> Result<(), String> {
        if self.permissions.settings.borrow().edit_grant.is_some() {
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
            self.permissions.change(change, goal);
        }
        self.refresh_edit_grant(context).await?;
        Ok(CommandOutcome::Display(self.permissions.display()))
    }
}

async fn active_goal(context: &CallContext) -> Result<Option<String>, String> {
    let Some(session) = session_control::current(context)
        .map_err(|e| format!("Could not resolve the Studio session: {e:?}"))?
    else {
        return Ok(None);
    };
    let state = session
        .state(context)
        .await
        .map_err(|e| format!("Could not read the Studio session: {e:?}"))?;
    Ok(state
        .goal
        .filter(|goal| goal.phase == session_control::GoalPhase::Active)
        .map(|goal| goal.id))
}

impl Terminal {
    /// Admits a native shell run under the current terminal mode, asking first
    /// when the mode or the runner's check says so.
    async fn review_shell(
        &self,
        context: &CallContext,
        input: ai::ToolPreExecution,
    ) -> ai::ToolPreExecutionOutcome {
        let Some(runner) = self.runner.as_ref() else {
            return ai::ToolPreExecutionOutcome::Continue(input);
        };
        let Ok(ShellInput {
            action: ShellAction::Run,
            command,
        }) = json::from_wire(input.input.clone())
        else {
            return ai::ToolPreExecutionOutcome::Continue(input);
        };
        let mode = self.permissions.mode();
        let ask = match mode {
            Mode::Off | Mode::Full => false,
            Mode::Ask | Mode::Auto => match (mode, runner.check(context, &command, mode).await) {
                (_, Some(0)) => false,
                (Mode::Ask, _) | (_, Some(10)) => true,
                _ => {
                    return ai::ToolPreExecutionOutcome::Deny(ai::ToolPreExecutionDecision {
                        value: input,
                        reason: "Studio could not check this command, so it did not run.".into(),
                    });
                }
            },
        };
        self.permissions
            .admit(input.tool_call_id.clone(), command, mode);
        if ask {
            ai::ToolPreExecutionOutcome::Ask(ai::ToolPreExecutionDecision {
                value: input,
                reason: "It runs in Studio's sandbox and can change files only in this project."
                    .into(),
            })
        } else {
            ai::ToolPreExecutionOutcome::Continue(input)
        }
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
        if input.tool_name == SHELL {
            return Ok(self.review_shell(context, input).await);
        }
        Ok(ai::ToolPreExecutionOutcome::Continue(input))
    }
}

impl ShellLaunch for Terminal {
    async fn intercept_shell_launch(
        &self,
        _: &CallContext,
        _: &str,
        launch: ai::ShellLaunch,
    ) -> Result<Option<ai::ShellLauncher>, String> {
        let runner = self
            .runner
            .as_ref()
            .ok_or("Studio's terminal runner is unavailable, so no shell command can run in this conversation.")?;
        let mode = self
            .permissions
            .take(&launch.tool_call_id, &launch.command)
            .ok_or("This command was not checked under the current terminal permissions. Run it again.")?;
        runner.launcher(mode, launch.mode).map(Some)
    }
}

mimir_plugin_sdk::export!(Terminal, commands, tool_pre_execution, shell_launch);

#[cfg(test)]
mod tests {
    use super::*;

    fn change(json: serde_json::Value) -> Change {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn mode_changes_and_admissions_are_scoped_to_one_activation() {
        let first = Permissions::default();
        let second = Permissions::default();
        first.admit("1".into(), "ls".into(), Mode::Auto);
        first.change(change(serde_json::json!({"terminal":"full"})), None);
        assert_eq!(first.take("1", "ls"), None);
        assert_eq!(second.mode(), Mode::Auto);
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
        permissions.change(change(serde_json::json!({"edits":"ask"})), None);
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
        let grant = || change(serde_json::json!({"allow_edits_until_goal_ends":true}));
        permissions.change(change(serde_json::json!({"edits":"ask"})), None);
        permissions.change(grant(), Some("goal-1".into()));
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

        permissions.change(grant(), Some("goal-1".into()));
        permissions.expire_edit_grant(Some("goal-2"));
        assert!(
            permissions
                .display()
                .contains(r#""allow_edits_until_goal_ends":false"#),
            "a new goal does not inherit the grant"
        );
        permissions.change(grant(), Some("goal-2".into()));
        permissions.change(change(serde_json::json!({"edits":"ask"})), None);
        assert!(
            permissions
                .display()
                .contains(r#""allow_edits_until_goal_ends":false"#),
            "choosing a setting ends the grant"
        );
    }

    #[test]
    fn only_a_native_shell_run_needs_an_admission() {
        let read = |input: serde_json::Value| {
            let input: ShellInput = json::from_wire(json::encode(input)).unwrap();
            (input.action == ShellAction::Run).then_some(input.command)
        };
        assert_eq!(read(serde_json::json!({"command":"ls"})), Some("ls".into()));
        assert_eq!(
            read(serde_json::json!({"action":"run","command":"pnpm dev","timeout_seconds":600})),
            Some("pnpm dev".into())
        );
        assert_eq!(
            read(serde_json::json!({"action":"inspect","session_id":4})),
            None
        );
        assert_eq!(
            read(serde_json::json!({"action":"terminate","session_id":4})),
            None
        );
    }

    #[test]
    fn changing_the_checked_command_consumes_its_admission() {
        let permissions = Permissions::default();
        permissions.admit("1".into(), "ls".into(), Mode::Auto);
        assert_eq!(permissions.take("1", "pwd"), None);
        assert_eq!(permissions.take("1", "ls"), None);
    }

    fn display(permissions: &Permissions) -> serde_json::Value {
        serde_json::from_str(&permissions.display()).unwrap()
    }

    #[test]
    fn restoring_keeps_a_choice_and_says_once_when_it_cannot() {
        let chosen = serde_json::to_vec(&Settings {
            terminal: Mode::Ask,
            edits: Edits::Ask,
            edit_grant: None,
        })
        .unwrap();
        assert_eq!(Permissions::restore(None, Ok(None)).mode(), Mode::Auto);
        let restored = Permissions::restore(None, Ok(Some(chosen)));
        assert_eq!(
            display(&restored),
            serde_json::json!({"terminal":"ask","edits":"ask","allow_edits_until_goal_ends":false})
        );
        for stored in [Ok(Some(b"{".to_vec())), Err("storage is offline".into())] {
            let restored = Permissions::restore(None, stored);
            assert_eq!(display(&restored)["notice"], UNREADABLE);
            assert_eq!(
                display(&restored),
                serde_json::json!({"terminal":"auto","edits":"allow","allow_edits_until_goal_ends":false}),
                "the defaults stay in use and the notice is shown once"
            );
        }
    }

    #[test]
    fn a_failed_save_still_tightens_the_permissions() {
        let permissions = Permissions::restore(
            Some(Saved {
                key: b"permissions/session".to_vec(),
                save: |_, _| Err("storage is offline".into()),
            }),
            Ok(None),
        );
        permissions.admit("1".into(), "ls".into(), Mode::Auto);
        permissions.change(change(serde_json::json!({"terminal":"ask"})), None);
        assert_eq!(permissions.mode(), Mode::Ask);
        assert_eq!(permissions.take("1", "ls"), None);
        assert_eq!(display(&permissions)["notice"], UNSAVED);
        assert_eq!(display(&permissions).get("notice"), None);
    }

    #[test]
    fn only_a_choice_of_its_own_keeps_a_stored_entry() {
        let chosen = Settings {
            terminal: Mode::Full,
            ..Settings::default()
        };
        assert_eq!(write_for(None, &Settings::default()), Write::Keep);
        assert_eq!(write_for(Some(3), &Settings::default()), Write::Delete(3));
        assert_eq!(write_for(None, &chosen), Write::Put(None));
        assert_eq!(write_for(Some(3), &chosen), Write::Put(Some(3)));
    }
}
