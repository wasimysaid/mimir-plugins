//! Foreground native CC execution, presented as a subagent row.
//! All I/O and timers live inside this callback; recovery is awaited.

use std::cell::RefCell;

use crate::{
    native::{ClaudeCode, Mode},
    native_stream::{self, Ending, NativeStream, Outcome},
};
use futures::FutureExt;
use mimir_plugin_sdk::wit_bindgen::StreamResult;
use mimir_plugin_sdk::{
    CallContext, Tool,
    raw::{agent_types, process, session_control},
    tool::{self, ToolDisplayKind, ToolPreviewPolicy},
    tool_updates::{self, SubagentRunPresentation, SubagentRunStatus},
    wit_stream,
};
use wasip3::clocks::monotonic_clock;

impl Tool for ClaudeCode {
    type Plugin = crate::component::ClaudeCodePlugin;
    const NAME: &'static str = "claude_code";
    const DESCRIPTION: &'static str = "Run a task in Claude Code, Anthropic's coding agent, with its own tools. Waits for it to finish and returns its final report, then a status line with its session_id. Claude Code does not see this conversation: give it a complete prompt. To continue a session, pass its session_id as resume with the same working_directory. Full mode (default) lets it edit files and run commands without asking and needs Build mode; read mode only reads files. Its report is its own account: check the work before relying on it. Do not run two tasks that write to the same directory at once. Not the claude-code agent profile, which runs Mimir's tools on a Claude model.";
    const PERMISSION: tool::PermissionLevel = tool::PermissionLevel::Execute;

    fn presentation() -> agent_types::ToolPresentation {
        agent_types::ToolPresentation {
            preview: ToolPreviewPolicy::Compact,
            ..tool::presentation("Claude Code", ToolDisplayKind::Agent)
        }
    }

    async fn run(
        self,
        _: &Self::Plugin,
        context: &CallContext,
    ) -> Result<agent_types::ToolResult, String> {
        let arguments = self.arguments()?;
        // Execute is an approval/catalog classification, not a Plan boundary.
        // Native CC writes bypass Mimir's internal tool admission; enforce full
        // mode here, once, before starting any process. Read is Plan eligible.
        if self.mode == Mode::Full {
            let session = session_control::current(context)
                .map_err(|error| format!("could not resolve the Claude Code session: {error:?}"))?
                .ok_or("Claude Code full mode requires a Mimir Build session")?;
            let state = session.state(context).await.map_err(|error| {
                format!("could not check the Claude Code session mode: {error:?}")
            })?;
            if state.configuration.mode != session_control::Mode::Build {
                return Err("Claude Code full mode is unavailable in Mimir Plan mode; use read mode or switch to Build".into());
            }
        }
        let started = monotonic_clock::now();
        let state = RefCell::new(NativeStream::default());
        let diagnostics = RefCell::new(Diagnostics::default());
        let publish = |status| report_run(context, &self, &state.borrow(), started, status);
        publish(SubagentRunStatus::Running);
        let (mut stdin, stdin_reader) = wit_stream::new::<u8>();
        let process::Running {
            child,
            stdout,
            stderr,
            stdin_completion,
            completion,
        } = process::start(
            context,
            &process::StartOptions {
                program: "claude".into(),
                arguments,
                working_directory: self.working_directory.clone(),
                // CC owns credentials and sessions. Pin the task's explicit
                // effort and retain the existing native account boundary.
                environment: self
                    .environment()
                    .into_iter()
                    .map(|(name, value)| process::EnvironmentVariable { name, value })
                    .collect(),
            },
            Some(stdin_reader),
        )
        .map_err(|error| format!("could not start Claude Code: {error:?}"))?;

        // This block drops every unfinished I/O/timer future before recovery.
        let ending = {
            let io = async {
                let send = async {
                    let remaining = stdin.write_all(self.prompt.as_bytes().to_vec()).await;
                    drop(stdin);
                    stdin_completion
                        .await
                        .map_err(|error| format!("Claude Code stdin: {error:?}"))?;
                    if !remaining.is_empty() {
                        return Err(
                            "Claude Code closed stdin before receiving the task".to_string()
                        );
                    }
                    Ok::<_, String>(())
                };
                let ((), (), (), status) = futures::try_join!(
                    send,
                    read_stdout(stdout, &state, &publish),
                    read_stderr(stderr, &diagnostics),
                    async {
                        completion
                            .await
                            .map_err(|error| format!("Claude Code process: {error:?}"))
                    }
                )?;
                Ok::<_, String>(status.success)
            }
            .fuse();
            let deadline = async {
                if let Some(seconds) = self.timeout_seconds {
                    monotonic_clock::wait_for(u64::from(seconds) * 1_000_000_000).await;
                } else {
                    futures::future::pending::<()>().await;
                }
            }
            .fuse();
            let cancelled = context.cancelled().fuse();
            futures::pin_mut!(io, deadline, cancelled);
            futures::select! {
                result = io => result.map_or_else(Ending::Failed, Ending::Exited),
                _ = deadline => Ending::TimedOut(self.timeout_seconds.unwrap_or_default()),
                _ = cancelled => Ending::Cancelled,
            }
        };
        // Process exit and a host's cancelled tool row are not cleanup receipts.
        // Settle the owned process resource before returning this callback result.
        let cleanup = child.cancel().await;
        let mut report = state.borrow().report(ending, diagnostics.borrow().text());
        if let Err(error) = cleanup {
            report.cleanup_failed(format!("its process may still be running ({error:?})"));
        }
        // A cancelled call cannot report; the host settles its row as interrupted.
        publish(match report.outcome {
            Outcome::Completed => SubagentRunStatus::Completed,
            Outcome::Failed => SubagentRunStatus::Failed,
            Outcome::TimedOut => SubagentRunStatus::Deadline,
            Outcome::Interrupted => SubagentRunStatus::Interrupted,
        });
        let mut output = tool::text(report.text());
        output.is_error = report.outcome != Outcome::Completed;
        if output.is_error {
            output.model_guidance = Some(
                "Claude Code may have changed files before it stopped. Check them before you resume or retry."
                    .into(),
            );
        }
        Ok(output)
    }
}

fn report_run(
    context: &CallContext,
    request: &ClaudeCode,
    state: &NativeStream,
    started: u64,
    status: SubagentRunStatus,
) {
    let elapsed_ms = monotonic_clock::now().saturating_sub(started) / 1_000_000;
    // Presentation is best effort; lack of a renderer must not stop the task.
    let _ = tool_updates::run(
        context,
        &SubagentRunPresentation {
            attempt: None,
            agent_id: state.session_id().unwrap_or_default().into(),
            agent: "claude-code".into(),
            model: Some(state.model(request)),
            description: native_stream::description(request),
            status,
            continued: request.resume.is_some(),
            background: false,
            turns: 0,
            timeout_ms: request
                .timeout_seconds
                .map(|seconds| u64::from(seconds) * 1_000),
            remaining_ms: None,
            phase: state.activity(),
            tool_uses: state.tool_uses(),
            tokens: 0,
            context_percent: None,
            compactions: 0,
            elapsed_ms,
        },
    );
}

async fn read_stdout(
    output: process::Output,
    state: &RefCell<NativeStream>,
    publish: &impl Fn(SubagentRunStatus),
) -> Result<(), String> {
    let process::Output {
        mut data,
        completion,
    } = output;
    loop {
        let (status, chunk) = data.read(Vec::with_capacity(8192)).await;
        let changed = state.borrow_mut().push(&chunk)?;
        if changed {
            publish(SubagentRunStatus::Running);
        }
        if matches!(status, StreamResult::Dropped) {
            break;
        }
    }
    completion
        .await
        .map_err(|error| format!("Claude Code stdout: {error:?}"))?;
    state.borrow_mut().finish()
}

/// Drain stderr even when its retained tail is full: a report bound is not a
/// reason to abort a capable worker. Omitted bytes are disclosed.
#[derive(Default)]
struct Diagnostics {
    tail: Vec<u8>,
    omitted: usize,
}

impl Diagnostics {
    fn push(&mut self, chunk: &[u8]) {
        const RETAINED_BYTES: usize = 4 * 1024;
        self.tail.extend_from_slice(chunk);
        let excess = self.tail.len().saturating_sub(RETAINED_BYTES);
        self.tail.drain(..excess);
        self.omitted += excess;
    }

    fn text(&self) -> String {
        let text = String::from_utf8_lossy(&self.tail);
        if self.omitted == 0 {
            text.into_owned()
        } else {
            format!("[{} earlier stderr bytes omitted]\n{text}", self.omitted)
        }
    }
}

async fn read_stderr(
    output: process::Output,
    diagnostics: &RefCell<Diagnostics>,
) -> Result<(), String> {
    let process::Output {
        mut data,
        completion,
    } = output;
    loop {
        let (status, chunk) = data.read(Vec::with_capacity(8192)).await;
        diagnostics.borrow_mut().push(&chunk);
        if matches!(status, StreamResult::Dropped) {
            break;
        }
    }
    completion
        .await
        .map_err(|error| format!("Claude Code stderr: {error:?}"))
}
