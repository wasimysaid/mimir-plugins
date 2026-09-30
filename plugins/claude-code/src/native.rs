//! Native Claude Code delegation, distinct from the inference-only provider.
//! CC owns its tools and persisted transcript; Mimir owns the subprocess lifetime.

use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaudeCode {
    /// Self-contained task. Claude Code does not receive the Mimir conversation.
    pub prompt: String,
    /// sonnet (default), opus, opus5.5, fable, haiku, or an exact Claude model ID.
    #[serde(default = "default_model")]
    pub model: String,
    /// off, minimal (= low), low, medium, high, xhigh, or max. Omit for CC default.
    pub reasoning_level: Option<String>,
    /// full (default): CC's native tools with permission bypass; read: Read/Grep/Glob only.
    #[serde(default)]
    pub mode: Mode,
    /// Resume the returned Claude Code session UUID. Omit to start a fresh session.
    pub resume: Option<String>,
    /// Absolute native repository path. Omit to use Mimir's working directory.
    pub working_directory: Option<String>,
    /// Wall-clock limit, 1..1800 seconds; default 300. Timeout awaits process cleanup.
    #[serde(default = "default_timeout")]
    pub timeout_seconds: u32,
    /// Maximum CC agent turns, 1..100; default 30. Hitting the limit is an error.
    #[serde(default = "default_turns")]
    pub max_turns: u32,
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
fn default_timeout() -> u32 {
    300
}
fn default_turns() -> u32 {
    30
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
        if !(1..=1800).contains(&self.timeout_seconds) || !(1..=100).contains(&self.max_turns) {
            return Err("timeout_seconds must be 1..1800 and max_turns must be 1..100".into());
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
            "json",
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
            "--max-turns",
            &self.max_turns.to_string(),
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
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

/// Return CC's own result and usage, including served-model keys. Do not turn
/// a permission denial, budget/turn limit, or success-shaped is_error into success.
pub fn report(stdout: &[u8], success: bool, stderr: &[u8]) -> Result<Value, String> {
    let value: Value = serde_json::from_slice(stdout).map_err(|error| {
        format!(
            "Claude Code returned invalid JSON ({error}); stderr: {}",
            String::from_utf8_lossy(stderr)
        )
    })?;
    if value.get("type").and_then(Value::as_str) != Some("result") {
        return Err("Claude Code did not return a terminal result".into());
    }
    let denials = value.get("permission_denials").and_then(Value::as_array);
    let failed = !success
        || value.get("is_error").and_then(Value::as_bool) == Some(true)
        || value.get("subtype").and_then(Value::as_str) != Some("success")
        || denials.is_some_and(|items| !items.is_empty());
    Ok(json!({
        "is_error": failed,
        "session_id": value.get("session_id"),
        "result": value.get("result"),
        "subtype": value.get("subtype"),
        "errors": value.get("errors").or_else(|| value.get("error")),
        "permission_denials": value.get("permission_denials"),
        "num_turns": value.get("num_turns"),
        "usage": value.get("usage"),
        "model_usage": value.get("modelUsage"),
        "stderr": if failed { String::from_utf8_lossy(stderr).to_string() } else { String::new() },
    }))
}

#[cfg(test)]
mod tests {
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
    fn malformed_inputs_are_rejected_before_starting_work() {
        for extra in [
            json!({"prompt":" "}),
            json!({"model":"--help"}),
            json!({"reasoning_level":"bogus"}),
            json!({"resume":"other-session"}),
            json!({"timeout_seconds":0}),
            json!({"timeout_seconds":1801}),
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
    #[test]
    fn results_preserve_actual_model_usage_and_failures() {
        let mut value = json!({"type":"result","subtype":"success","is_error":false,"result":"done","session_id":"id","modelUsage":{"claude-opus-5-5":{"outputTokens":12}}});
        let parse =
            |v: &Value, status| report(v.to_string().as_bytes(), status, b"diagnostic").unwrap();
        assert_eq!(
            parse(&value, true)["model_usage"]["claude-opus-5-5"]["outputTokens"],
            12
        );
        assert_eq!(parse(&value, false)["is_error"], true);
        value["is_error"] = json!(true);
        assert_eq!(parse(&value, true)["is_error"], true);
        value["is_error"] = json!(false);
        value["subtype"] = json!("error_max_turns");
        value["errors"] = json!(["turn limit"]);
        assert_eq!(parse(&value, true)["errors"], json!(["turn limit"]));
        assert_eq!(parse(&value, true)["is_error"], true);
        value["subtype"] = json!("success");
        value["permission_denials"] = json!([{"tool_name":"Write"}]);
        assert_eq!(parse(&value, true)["is_error"], true);
        assert!(
            report(b"not json", false, b"bad model")
                .unwrap_err()
                .contains("bad model")
        );
    }
}
