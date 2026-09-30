//! Foreground native CC calls. No retained jobs, detached futures, or scheduler.

use crate::native::{self, ClaudeCode};
use futures::FutureExt;
use mimir_plugin_sdk::wit_bindgen::StreamResult;
use mimir_plugin_sdk::{
    CallContext, Tool,
    raw::{agent_types, process},
    tool, wit_stream,
};
use wasip3::clocks::monotonic_clock;

impl Tool for ClaudeCode {
    type Plugin = crate::component::ClaudeCodePlugin;
    const NAME: &'static str = "claude_code";
    const DESCRIPTION: &'static str = "Delegate a self-contained task to a real Claude Code session using CC's own tools, not Mimir's. Waits and returns its report, session_id, and served-model usage. Set model (sonnet, opus5.5, fable, opus, haiku or exact ID) and reasoning_level. Default full mode uses CC's tools with permission bypass for authorized coding work; optional read mode only permits Read/Grep/Glob. Sessions persist in Claude Code's store; pass resume to continue in the same working_directory. Mimir history is not forwarded. Do not overlap writes to the same files. Cancellation/timeout stops owned work but does not undo edits. Distinct from the inference-only claude-code Agent Runtime profile.";
    const PERMISSION: tool::PermissionLevel = tool::PermissionLevel::Execute;
    const USE_SCOPE: tool::UseScope = tool::UseScope::AllModes;

    async fn run(
        self,
        _: &Self::Plugin,
        context: &CallContext,
    ) -> Result<agent_types::ToolResult, String> {
        let arguments = self.arguments()?;
        let (mut stdin, stdin_reader) = wit_stream::new::<u8>();
        let running = process::start(
            context,
            &process::StartOptions {
                program: "claude".into(),
                arguments,
                working_directory: self.working_directory.clone(),
                // CC owns credentials and sessions. Prevent ambient API/provider
                // and effort selectors from silently overriding this task.
                environment: self
                    .environment()
                    .into_iter()
                    .map(|(name, value)| process::EnvironmentVariable { name, value })
                    .collect(),
            },
            Some(stdin_reader),
        )
        .map_err(|error| format!("could not start Claude Code: {error:?}"))?;
        let process::Running {
            child,
            stdout,
            stderr,
            stdin_completion,
            completion,
        } = running;
        // Drop unfinished I/O futures before awaiting process recovery.
        let result = {
            let work = async {
                let send = async {
                    let remaining = stdin.write_all(self.prompt.into_bytes()).await;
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
                let ((), stdout, stderr, status) = futures::try_join!(
                    send,
                    collect(stdout, 4 * 1024 * 1024),
                    collect(stderr, 64 * 1024),
                    async {
                        completion
                            .await
                            .map_err(|error| format!("Claude Code process: {error:?}"))
                    }
                )?;
                native::report(&stdout, status.success, &stderr)
            }
            .fuse();
            let deadline =
                monotonic_clock::wait_for(u64::from(self.timeout_seconds) * 1_000_000_000).fuse();
            let cancelled = context.cancelled().fuse();
            futures::pin_mut!(work, deadline, cancelled);
            futures::select! {
                result = work => result,
                _ = deadline => Err(format!("Claude Code timed out after {} seconds; edits and its persisted transcript may remain", self.timeout_seconds)),
                _ = cancelled => Err("Claude Code cancelled; edits and its persisted transcript may remain".into()),
            }
        };
        // Even successful CC exit may leave descendants. Settle the entire owned
        // process resource before returning; dropping a handle is not our proof.
        child
            .cancel()
            .await
            .map_err(|error| format!("Claude Code cleanup failed: {error:?}"))?;
        let report = result?;
        let mut output =
            tool::text(serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?);
        output.is_error = report["is_error"].as_bool().unwrap_or(true);
        // Native tools may have edited files even if CC failed. Retrying blindly
        // can duplicate work; the caller should inspect and resume deliberately.
        output.model_guidance = Some("Native CC may have changed files even on failure. Inspect the report and workspace before retrying; use resume for deliberate continuation.".into());
        Ok(output)
    }
}

async fn collect(output: process::Output, limit: usize) -> Result<Vec<u8>, String> {
    let process::Output {
        mut data,
        completion,
    } = output;
    let mut bytes = Vec::new();
    loop {
        let (status, chunk) = data.read(Vec::with_capacity(8192)).await;
        if bytes.len() + chunk.len() > limit {
            return Err(format!("Claude Code output exceeded {limit} bytes"));
        }
        bytes.extend(chunk);
        if matches!(status, StreamResult::Dropped) {
            break;
        }
    }
    completion
        .await
        .map_err(|error| format!("Claude Code output: {error:?}"))?;
    Ok(bytes)
}
