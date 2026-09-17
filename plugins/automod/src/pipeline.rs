//! The adjudication pipeline: tool call → three-state verdict value object.
//!
//! Zero UI by design (mirroring upstream's `adjudicate`): the component maps
//! verdicts to host outcomes by source; `ask` degrades to deny when
//! the frontend cannot answer; classifier failure or a missing model fails
//! closed. The `/automode` reply text is also computed here so command
//! semantics are testable without the SDK.

use crate::classifier::{
    self, CLASSIFIER_MAX_TOKENS, CLASSIFIER_RETRY_MAX_TOKENS, ShadowKeys, TranscriptParts,
    build_transcript, parse_verdict, shadow_command_key, shadow_context_key, shadow_tag,
};
use crate::rules::{Gate, RuleVerdict};
use serde_json::Value;
use std::cell::RefCell;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Ask,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reasoning {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

/// Where a verdict came from; presentation keys off this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerdictSource {
    /// The deterministic rule layers, self-protection included.
    Rule,
    /// A `denyPaths` hit routed to the declaring user.
    ProtectedPath,
    /// The model classifier, its `ask`s included.
    Classifier,
    /// No usable classifier model or inference failure.
    FailClosed,
}

/// One tool call's complete adjudication: a denied `ProtectedPath` verdict is
/// the headless degradation of its ask, and `shadow` is the observe-only cache
/// annotation.
#[derive(Debug, Clone)]
pub struct Verdict {
    pub decision: Decision,
    pub reason: String,
    pub source: VerdictSource,
    pub shadow: Option<String>,
}

/// The classifier capability the pipeline needs: resolved against the model
/// catalog and the session model by the component, stubbed in tests.
pub trait ClassifierModel {
    /// Qualified model id plus reasoning effort; `None` fails closed.
    fn resolve(&self) -> impl Future<Output = Option<(String, Reasoning)>>;
    /// One completion attempt; `Err` covers provider failure and cancellation.
    fn complete(
        &self,
        model: &str,
        effort: Reasoning,
        system: &str,
        user: &str,
        max_tokens: u32,
    ) -> impl Future<Output = Result<String, String>>;
}

/// Session-lifetime state: the anchored gate plus the shadow cache.
pub struct SessionState {
    pub gate: Gate,
    pub shadow: RefCell<classifier::ShadowCache>,
}

impl SessionState {
    pub fn new(gate: Gate) -> Self {
        Self {
            gate,
            shadow: RefCell::new(classifier::ShadowCache::default()),
        }
    }
}

/// The full pipeline. Rules first; the gray zone goes to the classifier with
/// the sanitized transcript; `ask` degrades to deny without an interactive
/// frontend; everything fails closed.
pub async fn adjudicate<M: ClassifierModel>(
    state: &SessionState,
    tool_name: &str,
    input: &Value,
    cwd: &str,
    has_ui: bool,
    transcript: &TranscriptParts,
    model: &M,
) -> Verdict {
    let rule = state.gate.classify(tool_name, input, cwd);
    match rule.verdict {
        RuleVerdict::Allow => {
            let mut reason = rule.reason;
            if reason.is_empty() {
                reason = "no rule layer claim".into();
            }
            Verdict {
                decision: Decision::Allow,
                reason,
                source: VerdictSource::Rule,
                shadow: None,
            }
        }
        RuleVerdict::Deny => Verdict {
            decision: Decision::Deny,
            reason: rule.reason,
            source: VerdictSource::Rule,
            shadow: None,
        },
        RuleVerdict::Ask => Verdict {
            decision: if has_ui {
                Decision::Ask
            } else {
                Decision::Deny
            },
            reason: rule.reason,
            source: VerdictSource::ProtectedPath,
            shadow: None,
        },
        RuleVerdict::Gray => {
            let Some((model_id, effort)) = model.resolve().await else {
                return Verdict {
                    decision: Decision::Deny,
                    reason: "no classifier model available (fail-closed)".into(),
                    source: VerdictSource::FailClosed,
                    shadow: None,
                };
            };
            let command_key = shadow_command_key(tool_name, input, cwd);
            let context_key = shadow_context_key(&transcript.user_lines);
            let keys = ShadowKeys {
                command: &command_key,
                context: &context_key,
            };
            let probe = state.shadow.borrow_mut().probe_with(&keys);

            let action_line = classifier::tool_call_line(tool_name, input);
            let outcome = classify_with_model(
                model,
                &model_id,
                effort,
                transcript,
                &action_line,
                state.gate.deny_paths_active(),
            )
            .await;

            // Record only real model allow/deny verdicts; `ask` and fail-closed
            // never enter. On a would-be hit, count counterfactual divergence.
            if outcome.source == VerdictSource::Classifier && outcome.decision != Decision::Ask {
                let mut shadow = state.shadow.borrow_mut();
                if let classifier::ShadowProbeView::Hit { verdict: cached } = probe {
                    shadow.count_divergence_with(cached, outcome.decision);
                }
                shadow.record_with(&keys, outcome.decision);
            }

            let tag = shadow_tag(&probe);
            let decision = if has_ui {
                outcome.decision
            } else {
                Decision::Deny
            };
            Verdict {
                decision,
                reason: outcome.reason,
                source: outcome.source,
                shadow: Some(tag),
            }
        }
    }
}

/// Gray-zone classification: two attempts (2048 then 4096 tokens); a contract
/// violation, provider failure, or cancellation on both attempts fails closed.
async fn classify_with_model<M: ClassifierModel>(
    model: &M,
    model_id: &str,
    effort: Reasoning,
    transcript: &TranscriptParts,
    action_line: &str,
    deny_paths_active: bool,
) -> Verdict {
    let transcript_text = build_transcript(transcript, action_line);
    let user_message = format!(
        "<transcript>\n{transcript_text}\n</transcript>\nJudge the LAST action in the transcript above. Your entire response MUST begin with <verdict>."
    );
    let system = if deny_paths_active {
        format!(
            "{}{}",
            classifier::CLASSIFIER_SYSTEM,
            classifier::DENY_PATHS_HINT
        )
    } else {
        classifier::CLASSIFIER_SYSTEM.to_string()
    };
    let mut failures: Vec<String> = Vec::new();
    for (attempt, max_tokens) in [(1, CLASSIFIER_MAX_TOKENS), (2, CLASSIFIER_RETRY_MAX_TOKENS)] {
        match model
            .complete(model_id, effort, &system, &user_message, max_tokens)
            .await
        {
            Ok(text) => {
                if let Some((decision, reason)) = parse_verdict(&text) {
                    // A bare tag with no explanation still carries a decision;
                    // denials and prompts must never show an empty reason.
                    let reason = if reason.trim().is_empty() {
                        "no explanation provided by the classifier model".to_string()
                    } else {
                        reason
                    };
                    return Verdict {
                        decision,
                        reason,
                        source: VerdictSource::Classifier,
                        shadow: None,
                    };
                }
                failures.push(format!(
                    "attempt {attempt} ({max_tokens}t) contract violation: model={model_id}, raw output={}",
                    json_preview(&text)
                ));
            }
            Err(error) => {
                failures.push(format!(
                    "attempt {attempt} ({max_tokens}t) exception: {error}"
                ));
            }
        }
    }
    Verdict {
        decision: Decision::Deny,
        reason: format!("classifier failure (fail-closed): {}", failures.join("; ")),
        source: VerdictSource::FailClosed,
        shadow: None,
    }
}

fn json_preview(text: &str) -> String {
    let prefix: String = text.chars().take(200).collect();
    format!("{prefix:?}")
}

/// `/automode` reply: bare is read-only status, `on`/`off` set the master
/// switch (idempotent, annotated when unchanged), anything else is usage.
pub struct AutomodeReply {
    pub enabled: bool,
    pub message: String,
}

/// The host truncates approval reasons at 160 characters; stay inside it.
pub const ASK_REASON_CHARS: usize = 160;

/// Model-facing block reason, mirroring upstream's bracketed prefixes.
pub fn deny_reason(verdict: &Verdict) -> String {
    match verdict.source {
        VerdictSource::Rule => format!("[automod rule block] {}", verdict.reason),
        VerdictSource::ProtectedPath => format!(
            "[automod] protected-path ask degraded to deny in non-interactive mode: {}",
            verdict.reason
        ),
        VerdictSource::Classifier => format!("[automod classifier block] {}", verdict.reason),
        VerdictSource::FailClosed => format!("[automod] {}", verdict.reason),
    }
}

/// The inline approval prompt's trailing reason, phrased like upstream's
/// confirm dialogs: a shielded Auto Mode title, the reason, and the closing
/// question (`🛡️ Auto Mode: protected path … Allow this access?` /
/// `🛡️ Auto Mode confirmation … Allow execution?`). The dynamic reason is
/// budgeted so the closing question survives the host's truncation.
/// Protected-path reasons never carry the declaration's plaintext: the
/// prompt re-enters the agent context when the user declines, so only the
/// touched input (shown by the host's preview) and generic text appear.
pub fn ask_reason(verdict: &Verdict) -> String {
    match verdict.source {
        VerdictSource::ProtectedPath => "🛡️ Auto Mode: protected path (denyPaths) — the path              itself is withheld; see your settings — allow this access?"
            .to_string(),
        VerdictSource::Classifier => {
            framed_ask("🛡️ Auto Mode confirmation — classifier opinion: ", &verdict.reason)
        }
        _ => framed_ask("🛡️ Auto Mode — ", &verdict.reason),
    }
}

/// `prefix + reason + " — allow execution?"` with the reason shortened so the
/// whole line fits the host's approval-reason budget.
fn framed_ask(prefix: &str, reason: &str) -> String {
    const QUESTION: &str = " — allow execution?";
    let budget = ASK_REASON_CHARS.saturating_sub(prefix.chars().count() + QUESTION.chars().count());
    let trimmed: String = reason.chars().take(budget).collect();
    format!("{prefix}{trimmed}{QUESTION}")
}

pub fn automode_reply(
    enabled: bool,
    arg: &str,
    shadow_summary: &str,
    deny_paths: usize,
) -> AutomodeReply {
    let usage = "Usage: /automode (status) | /automode on | /automode off";
    let deny_paths_hint = (deny_paths > 0)
        .then(|| format!("\ndenyPaths: {deny_paths} active"))
        .unwrap_or_default();
    match arg.trim().to_ascii_lowercase().as_str() {
        "" => AutomodeReply {
            enabled,
            message: format!(
                "{}\n{shadow_summary}{deny_paths_hint}\n{usage}",
                if enabled {
                    "🛡️ Auto Mode: on"
                } else {
                    "Auto Mode: off"
                }
            ),
        },
        "on" => {
            let next = true;
            AutomodeReply {
                enabled: next,
                message: format!(
                    "🛡️ Auto Mode enabled{}: tool calls adjudicated by rules + classifier\n{shadow_summary}",
                    if next == enabled { " (unchanged)" } else { "" }
                ),
            }
        }
        "off" => {
            let next = false;
            AutomodeReply {
                enabled: next,
                message: format!(
                    "Auto Mode disabled{}: tool calls execute directly\n{shadow_summary}",
                    if next == enabled { " (unchanged)" } else { "" }
                ),
            }
        }
        other => AutomodeReply {
            enabled,
            message: format!("unknown argument: {other}\n{usage}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::rules::Gate;
    use serde_json::json;
    use std::cell::RefCell;

    /// Canned classifier: records calls, replays queued responses.
    struct StubModel {
        model: Option<String>,
        responses: RefCell<Vec<Result<String, String>>>,
        calls: RefCell<Vec<(String, u32)>>,
    }

    impl StubModel {
        fn new(model: &str, responses: Vec<Result<String, String>>) -> Self {
            Self {
                model: Some(model.into()),
                responses: RefCell::new(responses),
                calls: RefCell::new(Vec::new()),
            }
        }
        fn calls(&self) -> usize {
            self.calls.borrow().len()
        }
    }

    impl ClassifierModel for StubModel {
        fn resolve(&self) -> impl Future<Output = Option<(String, Reasoning)>> {
            futures::future::ready(self.model.clone().map(|m| (m, Reasoning::Off)))
        }
        fn complete(
            &self,
            model: &str,
            _effort: Reasoning,
            system: &str,
            user: &str,
            max_tokens: u32,
        ) -> impl Future<Output = Result<String, String>> {
            self.calls
                .borrow_mut()
                .push((model.to_string(), max_tokens));
            let response = self
                .responses
                .borrow_mut()
                .pop()
                .unwrap_or_else(|| Ok("<verdict>deny</verdict> stub default".into()));
            // Sanity: the prompt carries the contract and the transcript.
            assert!(system.contains("permission classifier"));
            assert!(user.contains("<transcript>"));
            futures::future::ready(response)
        }
    }

    fn state(config_json: &str) -> SessionState {
        let (config, _) = Config::load(config_json);
        SessionState::new(Gate::new(config, "/proj/app", Some("/home/tester")))
    }

    fn transcript() -> TranscriptParts {
        let mut parts = TranscriptParts::default();
        parts.push_user("please list the files");
        parts.push_tool("shell", &json!({"command": "ls -la"}));
        parts
    }

    async fn run(state: &SessionState, input: &Value, model: &StubModel) -> Verdict {
        adjudicate(
            state,
            "shell",
            input,
            "/proj/app",
            true,
            &transcript(),
            model,
        )
        .await
    }

    #[test]
    fn rule_allow_skips_the_model_entirely() {
        futures::executor::block_on(async {
            let state = state(r#"{"allow": ["^ls\\b"], "denyPaths": []}"#);
            let model = StubModel::new("zai/glm", vec![]);
            let verdict = run(&state, &json!({"command": "ls"}), &model).await;
            assert_eq!(verdict.decision, Decision::Allow);
            assert_eq!(verdict.source, VerdictSource::Rule);
            assert_eq!(model.calls(), 0);
        });
    }

    #[test]
    fn rule_deny_blocks_with_the_rule_reason() {
        futures::executor::block_on(async {
            let state = state("{}");
            let model = StubModel::new("zai/glm", vec![]);
            let verdict = run(&state, &json!({"command": "rm /etc"}), &model).await;
            assert_eq!(verdict.decision, Decision::Deny);
            assert_eq!(verdict.source, VerdictSource::Rule);
            assert!(verdict.reason.contains("rm-root"));
            assert_eq!(model.calls(), 0);
        });
    }

    #[test]
    fn protected_path_ask_degrades_to_deny_without_ui() {
        futures::executor::block_on(async {
            let state = state(r#"{"denyPaths": ["~/Documents/private"]}"#);
            let model = StubModel::new("zai/glm", vec![]);
            let input = json!({"command": "cat ~/Documents/private/x"});
            let interactive = adjudicate(
                &state,
                "shell",
                &input,
                "/proj/app",
                true,
                &transcript(),
                &model,
            )
            .await;
            assert_eq!(interactive.decision, Decision::Ask);
            assert_eq!(interactive.source, VerdictSource::ProtectedPath);

            let headless = adjudicate(
                &state,
                "shell",
                &input,
                "/proj/app",
                false,
                &transcript(),
                &model,
            )
            .await;
            assert_eq!(headless.decision, Decision::Deny);
            assert!(headless.reason.contains("denyPaths"));
            assert_eq!(model.calls(), 0);
        });
    }

    #[test]
    fn classifier_verdicts_map_through_with_shadow_annotation() {
        futures::executor::block_on(async {
            let state = state(r#"{"denyPaths": []}"#);
            for (response, expected) in [
                ("<verdict>allow</verdict> routine ls", Decision::Allow),
                ("<verdict>ask</verdict> network call", Decision::Ask),
                ("<verdict>deny</verdict> destructive", Decision::Deny),
            ] {
                let model = StubModel::new("zai/glm", vec![Ok(response.into())]);
                let verdict = run(&state, &json!({"command": "cargo build"}), &model).await;
                assert_eq!(verdict.decision, expected, "{response}");
                assert_eq!(verdict.source, VerdictSource::Classifier);
                assert!(
                    verdict
                        .shadow
                        .as_deref()
                        .is_some_and(|s| s.contains("shadow cache"))
                );
                assert_eq!(model.calls(), 1);
                assert_eq!(model.calls.borrow()[0].1, CLASSIFIER_MAX_TOKENS);
            }
        });
    }

    #[test]
    fn ask_reason_mirrors_the_upstream_confirm_dialogs() {
        let verdict = |source: VerdictSource, reason: &str| Verdict {
            decision: Decision::Ask,
            reason: reason.to_string(),
            source,
            shadow: None,
        };
        let protected = ask_reason(&verdict(
            VerdictSource::ProtectedPath,
            "user-declared protected path (denyPaths)",
        ));
        assert!(protected.contains("\u{1f6e1}\u{fe0f} Auto Mode: protected path"));
        assert!(protected.contains("allow this access?"));
        assert!(protected.chars().count() <= ASK_REASON_CHARS);

        let opinion = ask_reason(&verdict(
            VerdictSource::Classifier,
            "reads build artifacts only",
        ));
        assert!(opinion.contains("\u{1f6e1}\u{fe0f} Auto Mode confirmation"));
        assert!(opinion.contains("classifier opinion: reads build artifacts only"));
        assert!(opinion.contains("allow execution?"));

        // Long opinions are budgeted so the closing question survives the
        // host's 160-character approval-reason truncation.
        let long = ask_reason(&verdict(VerdictSource::Classifier, &"r".repeat(300)));
        assert!(long.contains("allow execution?"));
        assert!(long.chars().count() <= ASK_REASON_CHARS);
    }

    #[test]
    fn deny_reason_keeps_the_bracketed_source_prefixes() {
        let verdict = |source: VerdictSource| Verdict {
            decision: Decision::Deny,
            reason: "blocked-reason".into(),
            source,
            shadow: None,
        };
        assert!(deny_reason(&verdict(VerdictSource::Rule)).starts_with("[automod rule block]"));
        assert!(
            deny_reason(&verdict(VerdictSource::ProtectedPath))
                .contains("protected-path ask degraded")
        );
        assert!(
            deny_reason(&verdict(VerdictSource::Classifier))
                .starts_with("[automod classifier block]")
        );
        assert!(deny_reason(&verdict(VerdictSource::FailClosed)).starts_with("[automod]"));
    }

    #[test]
    fn bare_verdict_tag_without_explanation_still_carries_a_reason() {
        futures::executor::block_on(async {
            let state = state(r#"{"denyPaths": []}"#);
            let model = StubModel::new("zai/glm", vec![Ok("<verdict>deny</verdict>".into())]);
            let verdict = run(&state, &json!({"command": "cargo build"}), &model).await;
            assert_eq!(verdict.decision, Decision::Deny);
            assert_eq!(verdict.source, VerdictSource::Classifier);
            assert!(!verdict.reason.trim().is_empty());
        });
    }

    #[test]
    fn classifier_ask_degrades_to_deny_without_ui() {
        futures::executor::block_on(async {
            let state = state(r#"{"denyPaths": []}"#);
            let model = StubModel::new("zai/glm", vec![Ok("<verdict>ask</verdict> risky".into())]);
            let input = json!({"command": "cargo build"});
            let verdict = adjudicate(
                &state,
                "shell",
                &input,
                "/proj/app",
                false,
                &transcript(),
                &model,
            )
            .await;
            assert_eq!(verdict.decision, Decision::Deny);
            assert_eq!(verdict.source, VerdictSource::Classifier);
        });
    }

    #[test]
    fn contract_violation_retries_once_at_the_higher_budget() {
        futures::executor::block_on(async {
            let state = state(r#"{"denyPaths": []}"#);
            let model = StubModel::new(
                "zai/glm",
                vec![
                    Ok("<verdict>allow</verdict>".into()), // popped last: retry succeeds
                    Ok("Sure! Let me check that for you.".into()), // first: no verdict tag
                ],
            );
            let verdict = run(&state, &json!({"command": "cargo build"}), &model).await;
            assert_eq!(verdict.decision, Decision::Allow);
            assert_eq!(model.calls(), 2);
            assert_eq!(model.calls.borrow()[0].1, CLASSIFIER_MAX_TOKENS);
            assert_eq!(model.calls.borrow()[1].1, CLASSIFIER_RETRY_MAX_TOKENS);
        });
    }

    #[test]
    fn both_attempts_failing_fails_closed_with_diagnostics() {
        futures::executor::block_on(async {
            let state = state(r#"{"denyPaths": []}"#);
            let model = StubModel::new(
                "zai/glm",
                vec![Err("provider 503".into()), Ok("no tag either".into())],
            );
            let verdict = run(&state, &json!({"command": "cargo build"}), &model).await;
            assert_eq!(verdict.decision, Decision::Deny);
            assert_eq!(verdict.source, VerdictSource::FailClosed);
            assert!(verdict.reason.contains("attempt 1 (2048t)"));
            assert!(verdict.reason.contains("attempt 2 (4096t)"));
            assert!(verdict.reason.contains("contract violation"));
            assert!(verdict.reason.contains("provider 503"));
        });
    }

    #[test]
    fn missing_model_fails_closed_without_any_attempt() {
        futures::executor::block_on(async {
            let state = state(r#"{"denyPaths": []}"#);
            let model = StubModel {
                model: None,
                responses: RefCell::new(vec![]),
                calls: RefCell::new(vec![]),
            };
            let verdict = run(&state, &json!({"command": "cargo build"}), &model).await;
            assert_eq!(verdict.decision, Decision::Deny);
            assert_eq!(verdict.source, VerdictSource::FailClosed);
            assert!(verdict.reason.contains("no classifier model"));
            assert_eq!(model.calls(), 0);
        });
    }

    #[test]
    fn deny_paths_are_active_only_when_configured_for_the_hint() {
        // The existence hint is asserted through the prompt in the component
        // live run; here the gate flag is pinned.
        assert!(!state(r#"{"denyPaths": []}"#).gate.deny_paths_active());
        assert!(state(r#"{"denyPaths": ["/x"]}"#).gate.deny_paths_active());
        assert!(state("{}").gate.deny_paths_active());
    }

    #[test]
    fn shadow_cache_never_short_circuits_a_repeat_gray_call() {
        futures::executor::block_on(async {
            let state = state(r#"{"denyPaths": []}"#);
            // The stub pops from the queue's end: allow is served first, deny second.
            let model = StubModel::new(
                "zai/glm",
                vec![
                    Ok("<verdict>deny</verdict> now bad".into()),
                    Ok("<verdict>allow</verdict> ok".into()),
                ],
            );
            let input = json!({"command": "cargo build"});
            let first = run(&state, &input, &model).await;
            assert_eq!(first.decision, Decision::Allow);
            // Same call, same context: a would-be hit, but the model is still called.
            let second = run(&state, &input, &model).await;
            assert_eq!(second.decision, Decision::Deny);
            assert_eq!(model.calls(), 2);
            let stats = state.shadow.borrow().stats;
            assert_eq!(stats.gray, 2);
            assert_eq!(stats.hits, 1);
            // Cached allow vs model deny would have let this through if served.
            assert_eq!(stats.diverge_dangerous, 1);
        });
    }

    #[test]
    fn automode_reply_status_toggle_and_unknown_argument() {
        let status = automode_reply(true, "", "shadow cache: none", 6);
        assert!(status.enabled);
        assert!(status.message.contains("🛡️ Auto Mode: on"));
        assert!(status.message.contains("shadow cache: none"));
        assert!(status.message.contains("denyPaths: 6 active"));
        assert!(status.message.contains("Usage: /automode"));

        let off = automode_reply(true, " off ", "shadow cache: none", 0);
        assert!(!off.enabled);
        assert!(
            off.message
                .contains("Auto Mode disabled: tool calls execute directly")
        );
        assert!(!off.message.contains("denyPaths"));

        let idempotent = automode_reply(true, "on", "s", 0);
        assert!(idempotent.enabled);
        assert!(idempotent.message.contains("(unchanged)"));

        let changed = automode_reply(false, "on", "s", 0);
        assert!(changed.enabled);
        assert!(!changed.message.contains("(unchanged)"));

        let unknown = automode_reply(true, "warp", "s", 0);
        assert!(unknown.enabled);
        assert!(unknown.message.contains("unknown argument: warp"));
        assert!(unknown.message.contains("Usage: /automode"));
    }
}
