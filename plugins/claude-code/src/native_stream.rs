//! Invocation-local projection of native Claude `stream-json` records: what
//! the worker is doing now, and the report its terminal result makes.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::native::ClaudeCode;

/// The host's limit for a run's model and phase texts.
const RUN_TEXT_CHARS: usize = 80;
/// The host's limit for a run's description.
const DESCRIPTION_CHARS: usize = 120;

#[derive(Default)]
pub struct NativeStream {
    pending: Vec<u8>,
    terminal: Option<Value>,
    session_id: Option<String>,
    model: Option<String>,
    current: Option<String>,
    tool_uses: BTreeSet<String>,
    last_assistant_message: Option<String>,
    revision: u64,
}

/// How the process ended, as this invocation saw it.
pub enum Ending {
    /// The process exited with this success status.
    Exited(bool),
    /// Its output could not be read.
    Failed(String),
    TimedOut(u32),
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Completed,
    Failed,
    TimedOut,
    Interrupted,
}

/// What the parent model gets back: Claude Code's own report and one status line.
pub struct Report {
    pub outcome: Outcome,
    problems: Vec<String>,
    response: Option<String>,
    partial: Option<String>,
    session_id: Option<String>,
    turns: Option<u64>,
    models: Vec<String>,
    cost_usd: Option<f64>,
    stderr: String,
}

impl NativeStream {
    /// Decode whole JSONL records, including records split inside UTF-8 characters.
    /// Returns whether the worker's visible state changed.
    pub fn push(&mut self, bytes: &[u8]) -> Result<bool, String> {
        let before = self.revision;
        for part in bytes.split_inclusive(|byte| *byte == b'\n') {
            self.pending.extend_from_slice(part);
            if part.last() == Some(&b'\n') {
                let record = std::mem::take(&mut self.pending);
                self.record(&record)?;
            }
        }
        Ok(self.revision != before)
    }

    pub fn finish(&mut self) -> Result<(), String> {
        let remaining = std::mem::take(&mut self.pending);
        self.record(&remaining)?;
        if self.terminal.is_none() {
            return Err("Claude Code exited without a terminal result".into());
        }
        Ok(())
    }

    fn record(&mut self, bytes: &[u8]) -> Result<(), String> {
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(());
        }
        let value: Value = serde_json::from_slice(bytes)
            .map_err(|error| format!("Claude Code returned invalid stream-json: {error}"))?;
        if self.terminal.is_some() {
            return if value["type"] == "result" {
                Err("Claude Code emitted multiple terminal results".into())
            } else {
                Ok(())
            };
        }
        self.observe(value);
        Ok(())
    }

    fn observe(&mut self, value: Value) {
        if let Some(id) = value["session_id"].as_str()
            && self.session_id.as_deref() != Some(id)
        {
            self.session_id = Some(id.into());
            self.revision += 1;
        }
        match value["type"].as_str() {
            Some("system") if value["subtype"] == "init" => self.set_current("Working".into()),
            Some("system") if value["subtype"] == "compact_boundary" => {
                self.set_current("Compacting its context".into());
            }
            Some("stream_event") => {
                let event = &value["event"];
                if event["type"] == "message_start" {
                    self.observe_model(
                        &event["message"]["model"],
                        value["parent_tool_use_id"].is_null(),
                    );
                } else if event["type"] == "content_block_start"
                    && event["content_block"]["type"] == "tool_use"
                    && let Some(name) = event["content_block"]["name"].as_str()
                {
                    self.set_current(format!("Preparing {name}"));
                }
                // Text/thinking deltas and signatures are neither activity nor report.
            }
            Some("assistant") => {
                let message = &value["message"];
                self.observe_model(&message["model"], value["parent_tool_use_id"].is_null());
                let mut text = Vec::new();
                for block in message["content"].as_array().into_iter().flatten() {
                    match block["type"].as_str() {
                        Some("tool_use") => {
                            if let (Some(id), Some(name)) =
                                (block["id"].as_str(), block["name"].as_str())
                            {
                                if self.tool_uses.insert(id.into()) {
                                    self.revision += 1;
                                }
                                self.set_current(tool_action(name, &block["input"]));
                            }
                        }
                        Some("text") => text.extend(block["text"].as_str()),
                        _ => {}
                    }
                }
                if !text.is_empty() {
                    self.last_assistant_message = Some(text.join("\n"));
                }
            }
            Some("user") => {
                if value["message"]["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|block| block["type"] == "tool_result")
                {
                    self.set_current("Working".into());
                }
            }
            Some("result") => self.terminal = Some(value),
            _ => {}
        }
    }

    /// Records a top-level model. A child agent's model is not the worker's.
    fn observe_model(&mut self, value: &Value, primary: bool) {
        if let Some(model) = value.as_str().filter(|model| !model.is_empty())
            && primary
            && self.model.as_deref() != Some(model)
        {
            self.model = Some(model.into());
            self.revision += 1;
        }
    }

    fn set_current(&mut self, action: String) {
        if self.current.as_ref() != Some(&action) {
            self.current = Some(action);
            self.revision += 1;
        }
    }

    /// The worker's current action, as one short line.
    pub fn activity(&self) -> String {
        one_line(
            self.current.as_deref().unwrap_or("Starting"),
            RUN_TEXT_CHARS,
        )
    }

    /// The served model once observed, else the requested one, with the effort.
    pub fn model(&self, request: &ClaudeCode) -> String {
        let mut label = model_label(self.model.as_deref().unwrap_or(&request.model));
        if let Some(level) = &request.reasoning_level {
            label = format!("{label} · {level}");
        }
        one_line(&label, RUN_TEXT_CHARS)
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    pub fn tool_uses(&self) -> u32 {
        u32::try_from(self.tool_uses.len()).unwrap_or(u32::MAX)
    }

    /// Do not turn a permission denial, turn limit or success-shaped error
    /// into success, and keep what a stopped worker said last.
    pub fn report(&self, ending: Ending, stderr: String) -> Report {
        let field = |key: &str| self.terminal.as_ref().and_then(|result| result.get(key));
        let (outcome, problem) = match ending {
            Ending::Exited(success) => match &self.terminal {
                Some(result) => match failure(result, success) {
                    Some(reason) => (Outcome::Failed, Some(reason)),
                    None => (Outcome::Completed, None),
                },
                None => (
                    Outcome::Failed,
                    Some("Claude Code exited without a result".into()),
                ),
            },
            Ending::Failed(reason) => (Outcome::Failed, Some(reason)),
            Ending::TimedOut(seconds) => (
                Outcome::TimedOut,
                Some(format!(
                    "no result after {seconds} second{}",
                    if seconds == 1 { "" } else { "s" }
                )),
            ),
            Ending::Cancelled => (Outcome::Interrupted, None),
        };
        let served: Vec<String> = field("modelUsage")
            .and_then(Value::as_object)
            .map(|usage| usage.keys().cloned().collect())
            .unwrap_or_default();
        Report {
            outcome,
            problems: problem.into_iter().collect(),
            response: field("result")
                .and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty())
                .map(str::to_owned),
            partial: self.last_assistant_message.clone(),
            session_id: field("session_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| self.session_id.clone()),
            turns: field("num_turns").and_then(Value::as_u64),
            models: if served.is_empty() {
                self.model.iter().cloned().collect()
            } else {
                served
            },
            cost_usd: field("total_cost_usd").and_then(Value::as_f64),
            stderr,
        }
    }
}

impl Report {
    /// The process may outlive the call, so whatever Claude Code reported, it failed.
    pub fn cleanup_failed(&mut self, problem: String) {
        if self.outcome == Outcome::Completed {
            self.outcome = Outcome::Failed;
        }
        self.problems.push(problem);
    }

    /// Success leads with the report; anything else leads with what went wrong.
    pub fn text(&self) -> String {
        let body = match (&self.response, &self.partial) {
            (Some(response), _) => response.trim_end().to_owned(),
            (None, Some(partial)) => format!(
                "Claude Code's last message before it stopped:\n{}",
                partial.trim_end()
            ),
            (None, None) => "Claude Code returned no report.".into(),
        };
        let status = self.status();
        let mut text = if self.outcome == Outcome::Completed {
            format!("{body}\n\n{status}")
        } else {
            format!("{status}\n\n{body}")
        };
        let stderr = self.stderr.trim();
        if !stderr.is_empty() {
            text.push_str("\n\nClaude Code stderr:\n");
            text.push_str(stderr);
        }
        text
    }

    fn status(&self) -> String {
        let mut head = match self.outcome {
            Outcome::Completed => "Completed",
            Outcome::Failed => "Failed",
            Outcome::TimedOut => "Timed out",
            Outcome::Interrupted => "Interrupted",
        }
        .to_string();
        if !self.problems.is_empty() {
            head = format!("{head}: {}", self.problems.join("; "));
        }
        let mut parts = vec![head];
        if let Some(turns) = self.turns {
            parts.push(format!("{turns} turn{}", if turns == 1 { "" } else { "s" }));
        }
        if !self.models.is_empty() {
            parts.push(self.models.join(", "));
        }
        if let Some(cost) = self.cost_usd {
            parts.push(format!("${cost:.2}"));
        }
        if let Some(id) = &self.session_id {
            parts.push(format!("session_id {id}"));
        }
        parts.join(" · ")
    }
}

/// Why a terminal result is not a success, if it is not.
fn failure(result: &Value, success: bool) -> Option<String> {
    let denied = result["permission_denials"]
        .as_array()
        .is_some_and(|denials| !denials.is_empty());
    let errored = result["is_error"] == true || result["subtype"] != "success";
    if !(denied || errored || !success) {
        return None;
    }
    let reported = result["errors"]
        .as_array()
        .and_then(|errors| errors.first())
        .and_then(Value::as_str)
        .or_else(|| result["errors"].as_str())
        .or_else(|| result["error"].as_str());
    Some(if let Some(reason) = reported {
        one_line(reason, 160)
    } else if denied {
        "Claude Code was denied permission to use a tool".into()
    } else if let Some(text) = result["result"].as_str().filter(|_| errored)
        && let Some(line) = text.lines().find(|line| !line.trim().is_empty())
    {
        one_line(line, 160)
    } else if !success {
        "Claude Code exited unsuccessfully".into()
    } else {
        format!(
            "Claude Code ended with {}",
            result["subtype"].as_str().unwrap_or("an unknown outcome")
        )
    })
}

/// The row description: the caller's label, else the prompt's first line.
pub fn description(request: &ClaudeCode) -> String {
    let label = request
        .description
        .as_deref()
        .filter(|label| !label.trim().is_empty())
        .or_else(|| request.prompt.lines().find(|line| !line.trim().is_empty()))
        .unwrap_or("Claude Code task");
    one_line(label, DESCRIPTION_CHARS)
}

fn tool_action(name: &str, input: &Value) -> String {
    let field = |key: &str| input[key].as_str().map(|text| one_line(text, 100));
    let (verb, object) = match name {
        "Read" => ("Reading", field("file_path")),
        "Edit" => ("Editing", field("file_path")),
        "Write" => ("Writing", field("file_path")),
        "Grep" => ("Searching", field("pattern")),
        "Glob" => ("Finding", field("pattern")),
        "Bash" => ("Running", field("description").or_else(|| field("command"))),
        "WebSearch" => ("Searching the web for", field("query")),
        "WebFetch" => ("Fetching", field("url")),
        "Agent" => ("Delegating", field("description")),
        _ => return format!("Using {}", one_line(name, 100)),
    };
    format!("{verb} {}", object.unwrap_or_else(|| "files".into()))
}

fn model_label(model: &str) -> String {
    if let Some(known) = crate::models::MODELS
        .iter()
        .find(|entry| entry.id == model || entry.cli == model)
    {
        return known.name.trim_start_matches("Claude ").into();
    }
    if let Some(rest) = model.strip_prefix("claude-") {
        let mut parts: Vec<_> = rest.split('-').collect();
        // A dated snapshot names the same model: claude-haiku-4-5-20251001.
        if parts.len() > 3 && parts.last().is_some_and(|date| date.len() == 8) {
            parts.pop();
        }
        if (2..=3).contains(&parts.len())
            && parts[1..]
                .iter()
                .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        {
            let mut family = parts[0].to_owned();
            if let Some(first) = family.get_mut(..1) {
                first.make_ascii_uppercase();
            }
            return format!("{family} {}", parts[1..].join("."));
        }
    }
    one_line(model, 64)
}

fn one_line(text: &str, limit: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = text.chars().filter(|char| !char.is_control());
    let mut output: String = chars.by_ref().take(limit.saturating_sub(1)).collect();
    if chars.next().is_some() {
        output.push('…');
    }
    output
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn request() -> ClaudeCode {
        serde_json::from_value(json!({
            "prompt":"Exact handoff: héllo 🌱\nDo not commit.",
            "description":"Inspect the model picker",
            "model":"sonnet", "reasoning_level":"high", "mode":"read"
        }))
        .unwrap()
    }

    fn result(response: Value) -> Value {
        json!({"type":"result","subtype":"success","is_error":false,
               "session_id":"cc-session", "result":response, "num_turns":3,
               "total_cost_usd":0.4213,
               "modelUsage":{"claude-sonnet-5":{"outputTokens":12,"costUSD":0.42}}})
    }

    fn push(stream: &mut NativeStream, value: Value) -> bool {
        stream.push(format!("{value}\n").as_bytes()).unwrap()
    }

    fn finished(value: Value) -> NativeStream {
        let mut stream = NativeStream::default();
        push(&mut stream, value);
        stream.finish().unwrap();
        stream
    }

    #[test]
    fn arbitrary_byte_chunks_preserve_utf8_and_the_response() {
        let record = format!("{}", result(json!("héllo 🌱")));
        let mut stream = NativeStream::default();
        for byte in record.as_bytes() {
            stream.push(&[*byte]).unwrap();
        }
        stream.finish().unwrap();
        let text = stream.report(Ending::Exited(true), String::new()).text();
        assert!(text.starts_with("héllo 🌱\n\nCompleted"), "{text}");
        assert!(stream.pending.is_empty());
    }

    #[test]
    fn activity_is_the_current_action_without_thinking_or_token_chatter() {
        let mut stream = NativeStream::default();
        assert_eq!(stream.activity(), "Starting");
        let token = json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"SECRET-THOUGHT"}}});
        assert!(!push(&mut stream, token));
        push(
            &mut stream,
            json!({"type":"assistant","message":{"model":"claude-sonnet-5","content":[{"type":"tool_use","id":"read-1","name":"Read","input":{"file_path":"src/model_picker.rs"}}]}}),
        );
        assert_eq!(stream.activity(), "Reading src/model_picker.rs");
        assert_eq!(stream.tool_uses(), 1);
        push(
            &mut stream,
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"read-1","content":"fn main() {}"}]}}),
        );
        assert_eq!(stream.activity(), "Working");
        push(
            &mut stream,
            json!({"type":"system","subtype":"compact_boundary"}),
        );
        assert_eq!(stream.activity(), "Compacting its context");
        let long = json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"bash-1","name":"Bash","input":{"command":"x".repeat(300)}}]}});
        push(&mut stream, long);
        assert_eq!(stream.activity().chars().count(), RUN_TEXT_CHARS);
        assert_eq!(stream.tool_uses(), 2);
    }

    #[test]
    fn the_row_names_the_served_top_level_model_and_the_task() {
        let request = request();
        let mut stream = NativeStream::default();
        assert_eq!(stream.model(&request), "Sonnet 5 · high");
        let parent = json!({"type":"assistant","message":{"model":"claude-opus-5-5","content":[]}});
        assert!(push(&mut stream, parent));
        let child = json!({"type":"assistant","parent_tool_use_id":"cc-child","message":{"model":"claude-haiku-4-5","content":[]}});
        assert!(!push(&mut stream, child));
        assert_eq!(stream.model(&request), "Opus 5.5 · high");
        let dated = json!({"type":"assistant","message":{"model":"claude-haiku-4-5-20251001","content":[]}});
        push(&mut stream, dated);
        assert_eq!(stream.model(&request), "Haiku 4.5 · high");
        assert_eq!(description(&request), "Inspect the model picker");
        let mut unlabelled = request;
        unlabelled.description = Some(" ".into());
        assert_eq!(description(&unlabelled), "Exact handoff: héllo 🌱");
    }

    #[test]
    fn success_returns_the_report_then_one_status_line_without_usage_json() {
        let response = "My actual response.\n\nNo new headings, please.\n";
        let stream = finished(result(json!(response)));
        let report = stream.report(Ending::Exited(true), "compaction warning".into());
        assert_eq!(report.outcome, Outcome::Completed);
        assert_eq!(
            report.text(),
            "My actual response.\n\nNo new headings, please.\n\n\
             Completed · 3 turns · claude-sonnet-5 · $0.42 · session_id cc-session\n\n\
             Claude Code stderr:\ncompaction warning"
        );
    }

    #[test]
    fn failures_lead_with_the_reason_and_keep_partial_work() {
        let mut value = result(Value::Null);
        value["subtype"] = json!("error_max_turns");
        value["is_error"] = json!(true);
        value["errors"] = json!(["Reached maximum number of turns (30)"]);
        value["num_turns"] = json!(31);
        let mut stream = NativeStream::default();
        push(
            &mut stream,
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"Half done."}]}}),
        );
        push(&mut stream, value);
        let text = stream
            .report(Ending::Exited(true), "unrecognized_model".into())
            .text();
        assert!(
            text.starts_with(
                "Failed: Reached maximum number of turns (30) · 31 turns · claude-sonnet-5"
            ),
            "{text}"
        );
        assert!(text.contains("last message before it stopped:\nHalf done."));
        assert!(text.ends_with("Claude Code stderr:\nunrecognized_model"));

        for (change, reason) in [
            (
                json!({"permission_denials":[{"tool_name":"Write"}]}),
                "Failed: Claude Code was denied permission to use a tool",
            ),
            (
                json!({"is_error":true,"result":"API Error: model not found\nmore"}),
                "Failed: API Error: model not found",
            ),
        ] {
            let mut value = result(json!("done"));
            value
                .as_object_mut()
                .unwrap()
                .extend(change.as_object().unwrap().clone());
            let report = finished(value).report(Ending::Exited(true), String::new());
            assert_eq!(report.outcome, Outcome::Failed);
            assert!(report.text().starts_with(reason), "{}", report.text());
        }
        let report = finished(result(json!("done"))).report(Ending::Exited(false), String::new());
        assert!(
            report
                .text()
                .starts_with("Failed: Claude Code exited unsuccessfully")
        );
    }

    #[test]
    fn stopped_workers_keep_their_session_and_last_message() {
        let mut stream = NativeStream::default();
        push(
            &mut stream,
            json!({"type":"system","subtype":"init","session_id":"cc-known","model":"requested-label"}),
        );
        push(
            &mut stream,
            json!({"type":"assistant","message":{"model":"claude-opus-5-5","content":[{"type":"text","text":"I found the failing branch."}]}}),
        );
        let timed_out = stream.report(Ending::TimedOut(5), String::new());
        assert_eq!(timed_out.outcome, Outcome::TimedOut);
        assert_eq!(
            timed_out.text(),
            "Timed out: no result after 5 seconds · claude-opus-5-5 · session_id cc-known\n\n\
             Claude Code's last message before it stopped:\nI found the failing branch."
        );
        let mut cancelled = stream.report(Ending::Cancelled, String::new());
        assert!(
            cancelled
                .text()
                .starts_with("Interrupted · claude-opus-5-5")
        );
        cancelled.cleanup_failed("its process may still be running".into());
        assert_eq!(cancelled.outcome, Outcome::Interrupted);
        assert!(
            cancelled
                .text()
                .starts_with("Interrupted: its process may still be running")
        );
        let mut completed =
            finished(result(json!("done"))).report(Ending::Exited(true), String::new());
        completed.cleanup_failed("its process may still be running".into());
        assert_eq!(completed.outcome, Outcome::Failed);
    }

    #[test]
    fn malformed_missing_or_extra_terminal_records_fail_truthfully() {
        let mut stream = NativeStream::default();
        assert!(
            stream
                .push(b"not json\n")
                .unwrap_err()
                .contains("invalid stream-json")
        );
        assert!(
            NativeStream::default()
                .finish()
                .unwrap_err()
                .contains("without a terminal result")
        );
        let mut stream = NativeStream::default();
        push(&mut stream, result(json!("done")));
        // Future diagnostic events after the result are not extra hardening gates.
        assert!(!stream.push(b"{}\n").unwrap());
        let duplicate = format!("{}\n", result(json!("duplicate")));
        assert!(
            stream
                .push(duplicate.as_bytes())
                .unwrap_err()
                .contains("multiple terminal results")
        );
    }

    #[test]
    fn large_records_do_not_reintroduce_a_stdout_budget() {
        let response = "x".repeat(4 * 1024 * 1024 + 1);
        let bytes = format!("{}\n", result(json!(response)));
        let mut stream = NativeStream::default();
        for chunk in bytes.as_bytes().chunks(8192) {
            stream.push(chunk).unwrap();
        }
        stream.finish().unwrap();
        let text = stream.report(Ending::Exited(true), String::new()).text();
        assert!(text.starts_with(&response));
        assert!(stream.pending.is_empty());
    }
}
