//! Native Claude Code delegation, distinct from the inference-only provider.
//! CC owns its tools and persisted transcript; Mimir owns the subprocess lifetime.

use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaudeCode {
    /// The complete task. Claude Code does not see this conversation.
    pub prompt: String,
    /// A short label for the task, shown to the user.
    pub description: Option<String>,
    /// sonnet (default), opus, opus5.5, fable, haiku, or an exact claude-* model ID.
    #[serde(default = "default_model")]
    pub model: String,
    /// off, minimal, low, medium, high, xhigh or max. Omit for Claude Code's default.
    pub reasoning_level: Option<String>,
    /// full (default): Claude Code's own tools, without asking for approval.
    /// read: only Read, Grep and Glob.
    #[serde(default)]
    pub mode: Mode,
    /// A session_id from an earlier call, to continue that session.
    pub resume: Option<String>,
    /// Absolute path to work in. Defaults to Mimir's working directory.
    pub working_directory: Option<String>,
    /// Stop after this many seconds. No limit by default.
    pub timeout_seconds: Option<u32>,
    /// Stop after this many turns; reaching it is a failure. No limit by default.
    pub max_turns: Option<u32>,
}

#[derive(Debug, Default, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Read,
    #[default]
    Full,
}

fn default_model() -> String {
    "sonnet".into()
}

impl ClaudeCode {
    pub fn environment(&self) -> Vec<(String, String)> {
        let mut env: Vec<_> = [
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_PROFILE",
            "ANTHROPIC_FEDERATION_RULE_ID",
            "ANTHROPIC_ORGANIZATION_ID",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "CLAUDE_CODE_USE_FOUNDRY",
        ]
        .into_iter()
        .map(|name| (name.to_string(), String::new()))
        .collect();
        env.push(("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS".into(), "1".into()));
        // The environment takes precedence over --effort in CC. Clear an
        // inherited value when omitted/off, or pin it to the explicit request.
        let effort = self
            .reasoning_level
            .as_deref()
            .and_then(crate::convert::cli_effort);
        env.push((
            "CLAUDE_CODE_EFFORT_LEVEL".into(),
            match effort {
                Some(crate::convert::Effort::Level(level)) => level.into(),
                _ => String::new(),
            },
        ));
        env
    }

    pub fn arguments(&self) -> Result<Vec<String>, String> {
        if self.prompt.trim().is_empty() {
            return Err("prompt must not be empty".into());
        }
        if self.timeout_seconds == Some(0) || self.max_turns == Some(0) {
            return Err("timeout_seconds and max_turns must be positive when supplied".into());
        }
        if self
            .working_directory
            .as_ref()
            .is_some_and(|path| !path.starts_with('/'))
        {
            return Err("working_directory must be an absolute native path".into());
        }
        let model = match crate::models::find(&self.model) {
            Some(model) => model.cli,
            None if self.model.starts_with("claude-")
                && self
                    .model
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'.') =>
            {
                &self.model
            }
            None => return Err(
                "model must be sonnet, opus, opus5.5, fable, haiku, or an exact claude-* model ID"
                    .into(),
            ),
        };
        let tools = match self.mode {
            Mode::Read => "Read,Grep,Glob",
            Mode::Full => "default",
        };
        let mut args: Vec<String> = [
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--setting-sources",
            "",
            "--strict-mcp-config",
            "--mcp-config",
            "{\"mcpServers\":{}}",
            "--disable-slash-commands",
            "--settings",
            "{\"autoMemoryEnabled\":false}",
            "--tools",
            tools,
            "--permission-mode",
            if self.mode == Mode::Full {
                "bypassPermissions"
            } else {
                "dontAsk"
            },
            "--model",
            model,
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        if let Some(turns) = self.max_turns {
            args.extend(["--max-turns".into(), turns.to_string()]);
        }
        if self.mode == Mode::Read {
            args.extend(["--allowedTools".into(), "Read,Grep,Glob".into()]);
        }
        if let Some(level) = &self.reasoning_level {
            match crate::convert::cli_effort(level).ok_or(
                "invalid reasoning_level; expected off, minimal, low, medium, high, xhigh, or max",
            )? {
                crate::convert::Effort::Disabled => {
                    args.extend(["--thinking".into(), "disabled".into()])
                }
                crate::convert::Effort::Level(level) => {
                    args.extend(["--effort".into(), level.into()])
                }
            }
        }
        if let Some(session) = &self.resume {
            if !valid_session_id(session) {
                return Err(
                    "resume must be a Claude Code session UUID returned by an earlier call".into(),
                );
            }
            args.extend(["--resume".into(), session.clone()]);
        }
        Ok(args)
    }
}

fn valid_session_id(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, c)| {
            if [8, 13, 18, 23].contains(&index) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn request(extra: Value) -> ClaudeCode {
        let mut value = json!({"prompt":"Inspect this repo"});
        value
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(value).unwrap()
    }
    #[test]
    fn read_mode_is_explicit_and_sessions_persist() {
        let args = request(json!({"mode":"read"})).arguments().unwrap();
        assert!(args.windows(2).any(|w| w == ["--tools", "Read,Grep,Glob"]));
        assert!(
            args.windows(2)
                .any(|w| w == ["--permission-mode", "dontAsk"])
        );
        assert!(!args.contains(&"--no-session-persistence".into()));
        assert!(!args.contains(&"--system-prompt".into()));
        assert!(!args.contains(&"--effort".into()));
    }
    #[test]
    fn explicit_model_effort_and_resume_reach_cc() {
        let id = "01234567-89ab-cdef-0123-456789abcdef";
        let args = request(
            json!({"model":"opus5.5","reasoning_level":"medium","mode":"full","resume":id}),
        )
        .arguments()
        .unwrap();
        for pair in [
            ["--model", "claude-opus-5-5"],
            ["--effort", "medium"],
            ["--resume", id],
            ["--permission-mode", "bypassPermissions"],
        ] {
            assert!(args.windows(2).any(|w| w == pair));
        }
        assert!(args.windows(2).any(|w| w == ["--tools", "default"]));
    }
    #[test]
    fn default_work_is_capable_and_effort_overrides_ambient_settings() {
        assert_eq!(request(json!({})).mode, Mode::Full);
        let env: std::collections::HashMap<_, _> = request(json!({"reasoning_level":"medium"}))
            .environment()
            .into_iter()
            .collect();
        assert_eq!(env["CLAUDE_CODE_EFFORT_LEVEL"], "medium");
        assert_eq!(env["CLAUDE_CODE_DISABLE_BACKGROUND_TASKS"], "1");
        assert_eq!(env["ANTHROPIC_API_KEY"], "");
        assert_eq!(env["ANTHROPIC_PROFILE"], "");
    }

    #[test]
    fn execution_defaults_do_not_impose_turn_or_wall_clock_limits() {
        let args = request(json!({})).arguments().unwrap();
        assert!(!args.iter().any(|arg| arg == "--max-turns"), "{args:?}");
        let args = request(json!({"max_turns":null,"timeout_seconds":null}))
            .arguments()
            .unwrap();
        assert!(!args.iter().any(|arg| arg == "--max-turns"));
    }

    #[test]
    fn explicit_limits_above_the_old_ceilings_are_preserved() {
        let args = request(json!({"max_turns":150,"timeout_seconds":3600}))
            .arguments()
            .unwrap();
        assert!(args.windows(2).any(|pair| pair == ["--max-turns", "150"]));
    }

    #[test]
    fn malformed_inputs_are_rejected_before_starting_work() {
        for extra in [
            json!({"prompt":" "}),
            json!({"model":"--help"}),
            json!({"reasoning_level":"bogus"}),
            json!({"resume":"other-session"}),
            json!({"timeout_seconds":0}),
            json!({"max_turns":0}),
            json!({"working_directory":"relative"}),
        ] {
            assert!(request(extra).arguments().is_err());
        }
    }
    #[test]
    fn model_aliases_and_exact_ids_are_supported() {
        for model in [
            "sonnet",
            "opus",
            "opus5.5",
            "fable",
            "haiku",
            "claude-opus-5-5",
        ] {
            assert!(request(json!({"model":model})).arguments().is_ok());
        }
        let args = request(json!({"reasoning_level":"off"}))
            .arguments()
            .unwrap();
        assert!(args.windows(2).any(|w| w == ["--thinking", "disabled"]));
    }
}
