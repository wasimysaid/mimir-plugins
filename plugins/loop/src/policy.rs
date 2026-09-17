use serde::Deserialize;

pub const MIN_DELAY: u64 = 5;
pub const MAX_INTERVAL: u64 = 86_400;
pub const MAINTENANCE: &str = "Review the current task and workspace for useful maintenance or unfinished verification. Perform one bounded, safe next step and report the result. Do not invent work or repeat completed changes. If nothing needs attention, say so briefly.";

#[derive(Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub delay_seconds: u64,
    pub failure_delay_seconds: u64,
    pub max_failures: u32,
    pub max_judge_failures: u32,
    pub judge_model: Option<String>,
    pub judge_reasoning: Option<JudgeReasoning>,
    pub verify_turn: bool,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            delay_seconds: 60,
            failure_delay_seconds: 30,
            max_failures: 3,
            max_judge_failures: 3,
            judge_model: None,
            judge_reasoning: None,
            verify_turn: false,
        }
    }
}
impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if !(MIN_DELAY..=MAX_INTERVAL).contains(&self.delay_seconds) {
            return Err("loop.delay_seconds must be between 5 and 86400".into());
        }
        if !(MIN_DELAY..=MAX_INTERVAL).contains(&self.failure_delay_seconds) {
            return Err("loop.failure_delay_seconds must be between 5 and 86400".into());
        }
        if self.max_failures == 0 || self.max_failures > 100 {
            return Err("loop.max_failures must be between 1 and 100".into());
        }
        if self.max_judge_failures == 0 || self.max_judge_failures > 100 {
            return Err("loop.max_judge_failures must be between 1 and 100".into());
        }
        if self
            .judge_model
            .as_ref()
            .is_some_and(|model| model.trim().is_empty() || model.len() > 512)
        {
            return Err(
                "loop.judge_model must be a non-empty model id of at most 512 bytes".into(),
            );
        }
        Ok(())
    }
}

/// Judge reasoning effort. Kebab-case names match Model Runtime levels.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum JudgeReasoning {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

#[derive(Debug, PartialEq)]
pub enum JudgeMode {
    Prompt,
    Until(String),
    Forever,
}

#[derive(Debug, PartialEq)]
pub struct Schedule {
    pub interval: Option<u64>,
    pub prompt: String,
    pub judge: JudgeMode,
}
impl Schedule {
    pub fn parse(tail: &str) -> Result<Self, String> {
        let tail = tail.trim();
        let (first, rest) = tail.split_once(char::is_whitespace).unwrap_or((tail, ""));
        let interval = if first.as_bytes().first().is_some_and(u8::is_ascii_digit) {
            let split = first
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(first.len());
            let (digits, unit) = first.split_at(split);
            let multiplier = match unit {
                "s" => 1,
                "m" => 60,
                "h" => 3600,
                _ => {
                    return Err(
                        "Use a whole-number interval with s, m or h (for example 5m)".into(),
                    );
                }
            };
            let seconds = digits
                .parse::<u64>()
                .ok()
                .and_then(|n| n.checked_mul(multiplier))
                .filter(|n| (MIN_DELAY..=MAX_INTERVAL).contains(n))
                .ok_or("Loop interval must be between 5s and 24h")?;
            Some(seconds)
        } else {
            None
        };
        let body = if interval.is_some() {
            rest.trim()
        } else {
            tail
        };
        let (judge, prompt) = if let Some(prompt) = body.strip_prefix("--forever") {
            if !prompt.is_empty() && !prompt.starts_with(char::is_whitespace) {
                return Err("Use `--forever <prompt>`".into());
            }
            (JudgeMode::Forever, prompt.trim())
        } else if let Some(until) = body.strip_prefix("--until") {
            if !until.starts_with(char::is_whitespace) {
                return Err("Use `--until <condition> -- <prompt>`".into());
            }
            let until = until.trim_start();
            let (condition, prompt) = until
                .split_once(" -- ")
                .or_else(|| until.strip_suffix(" --").map(|condition| (condition, "")))
                .ok_or("Use `--until <condition> -- <prompt>`")?;
            let condition = condition.trim();
            if condition.is_empty() {
                return Err("Loop completion condition cannot be empty".into());
            }
            if condition.len() > 8192 {
                return Err("Loop completion condition exceeds 8192 bytes".into());
            }
            (JudgeMode::Until(condition.into()), prompt.trim())
        } else {
            (JudgeMode::Prompt, body)
        };
        if prompt.len() > 8192 {
            return Err("Loop prompt exceeds 8192 bytes".into());
        }
        Ok(Self {
            interval,
            prompt: prompt.into(),
            judge,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Completion {
    Success,
    Failure,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompletionAction {
    Ignored,
    Continue,
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Met,
    NotMet,
}

/// One admission slot, no tick queue. Times are monotonic seconds.
pub struct Policy {
    pub stopped: bool,
    pub receipt: Option<String>,
    pub due: u64,
    pub completed: u64,
    pub consecutive_failures: u32,
    pub judge_failures: u32,
    pub last_verdict: Option<String>,
    pub stop_reason: Option<String>,
    submitted: u64,
    admitting: bool,
    interval: Option<u64>,
    delay: u64,
    failure_delay: u64,
    max_failures: u32,
    max_judge_failures: u32,
}
impl Policy {
    pub fn new(now: u64, interval: Option<u64>, config: &Config) -> Self {
        Self {
            stopped: false,
            receipt: None,
            due: now,
            completed: 0,
            consecutive_failures: 0,
            judge_failures: 0,
            last_verdict: None,
            stop_reason: None,
            submitted: now,
            admitting: false,
            interval,
            delay: config.delay_seconds,
            failure_delay: config.failure_delay_seconds,
            max_failures: config.max_failures,
            max_judge_failures: config.max_judge_failures,
        }
    }
    pub fn begin(&mut self, now: u64) -> bool {
        if self.stopped || self.admitting || self.receipt.is_some() || now < self.due {
            return false;
        }
        self.admitting = true;
        self.submitted = now;
        true
    }
    pub fn accepted(&mut self, receipt: String) {
        // Acceptance can race stop. Always record it for the stop handshake.
        self.admitting = false;
        self.receipt = Some(receipt);
    }

    /// Admit a follow-up verification turn. Unlike `begin`, this ignores the
    /// next due time and does not count as an iteration submission; the turn
    /// follows the just-settled iteration immediately.
    pub fn begin_follow_up(&mut self) -> bool {
        if self.stopped || self.admitting || self.receipt.is_some() {
            return false;
        }
        self.admitting = true;
        true
    }
    pub fn stop(&mut self) {
        self.stop_with_reason("stopped explicitly");
    }
    pub fn stop_with_reason(&mut self, reason: impl Into<String>) {
        self.stopped = true;
        self.stop_reason = Some(reason.into());
    }
    pub fn complete(
        &mut self,
        receipt: &str,
        now: u64,
        completion: Completion,
    ) -> CompletionAction {
        if self.receipt.as_deref() != Some(receipt) {
            return CompletionAction::Ignored;
        }
        self.receipt = None;
        match completion {
            Completion::Cancelled => {
                self.stop_with_reason("iteration was cancelled or interrupted");
                CompletionAction::Stopped
            }
            Completion::Failure => self.failure_streak(now),
            Completion::Success => {
                self.completed = self.completed.saturating_add(1);
                self.consecutive_failures = 0;
                self.due = match self.interval {
                    Some(interval) => self
                        .submitted
                        .saturating_add(interval)
                        .max(now.saturating_add(MIN_DELAY)),
                    None => now.saturating_add(self.delay),
                };
                CompletionAction::Continue
            }
        }
    }
    /// Count one failed acceptance-cycle turn against the shared budget.
    fn failure_streak(&mut self, now: u64) -> CompletionAction {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if self.consecutive_failures >= self.max_failures {
            self.stop_with_reason(format!(
                "iteration failed {} consecutive times",
                self.consecutive_failures
            ));
            CompletionAction::Stopped
        } else {
            self.due = now.saturating_add(self.failure_delay);
            CompletionAction::Continue
        }
    }

    /// Settle a follow-up verification turn without counting another
    /// completed iteration. Failures share the iteration budget; success
    /// only resets the streak and leaves the next due time in place.
    pub fn settled_verification(
        &mut self,
        receipt: &str,
        now: u64,
        completion: Completion,
    ) -> CompletionAction {
        if self.receipt.as_deref() != Some(receipt) {
            return CompletionAction::Ignored;
        }
        self.receipt = None;
        match completion {
            Completion::Cancelled => {
                self.stop_with_reason("verification was cancelled or interrupted");
                CompletionAction::Stopped
            }
            Completion::Failure => self.failure_streak(now),
            Completion::Success => {
                self.consecutive_failures = 0;
                CompletionAction::Continue
            }
        }
    }

    pub fn judged(&mut self, result: Result<Verdict, String>) -> CompletionAction {
        match result {
            Ok(Verdict::Met) => {
                self.judge_failures = 0;
                self.last_verdict = Some("met".into());
                self.stop_with_reason("completion condition was judged met");
                CompletionAction::Stopped
            }
            Ok(Verdict::NotMet) => {
                self.judge_failures = 0;
                self.last_verdict = Some("not_met".into());
                CompletionAction::Continue
            }
            Err(error) => {
                self.judge_failures = self.judge_failures.saturating_add(1);
                self.last_verdict = Some(format!("judge error: {error}"));
                if self.judge_failures >= self.max_judge_failures {
                    self.stop_with_reason(format!(
                        "completion judge failed {} consecutive times: {error}",
                        self.judge_failures
                    ));
                    CompletionAction::Stopped
                } else {
                    CompletionAction::Continue
                }
            }
        }
    }
}

pub fn parse_verdict(text: &str) -> Result<Verdict, String> {
    match text.trim().to_ascii_lowercase().as_str() {
        "met" => Ok(Verdict::Met),
        "not_met" => Ok(Verdict::NotMet),
        _ => Err("judge returned neither `met` nor `not_met`".into()),
    }
}

/// Compose the text submitted for one iteration.
///
/// `--until` loops state the user's own condition in the submitted turn so the
/// agent works toward it; judge verdicts never enter session history.
pub fn iteration_text(prompt: &str, acceptance: Option<&str>) -> String {
    match acceptance {
        Some(condition) => {
            format!("{prompt}\n\nAcceptance criterion (this loop resubmits until met): {condition}")
        }
        None => prompt.to_string(),
    }
}

/// Compose the submitted verification turn.
///
/// The verification turn runs with the session's tools and gathers its own
/// evidence; its output is what the tool-free judge classifies.
pub fn verification_text(condition: &str) -> String {
    format!(
        "Independently verify this acceptance criterion using the session's tools, and report the concrete evidence you gathered. Do not trust earlier reports; check reality.\n\nAcceptance criterion: {condition}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config::default()
    }

    #[test]
    fn iteration_text_appends_only_until_acceptance() {
        assert_eq!(iteration_text("check the deploy", None), "check the deploy");
        assert_eq!(
            iteration_text("check the deploy", Some("deployment is healthy")),
            "check the deploy\n\nAcceptance criterion (this loop resubmits until met): deployment is healthy"
        );
    }

    #[test]
    fn judge_reasoning_parses_model_runtime_levels() {
        let config: Config =
            serde_json::from_str(r#"{"judge_reasoning":"x-high"}"#).expect("kebab level parses");
        assert_eq!(config.judge_reasoning, Some(JudgeReasoning::XHigh));
        assert!(
            serde_json::from_str::<Config>(r#"{"judge_reasoning":"turbo"}"#).is_err(),
            "unknown reasoning levels must be rejected"
        );
    }

    #[test]
    fn verification_turn_settles_without_counting_an_iteration() {
        let mut policy = Policy::new(100, Some(300), &config());
        assert!(policy.begin(100));
        policy.accepted("one".into());
        assert_eq!(
            policy.complete("one", 110, Completion::Success),
            CompletionAction::Continue
        );
        assert!(policy.begin_follow_up());
        policy.accepted("verify".into());
        assert!(!policy.begin_follow_up(), "one follow-up at a time");
        assert_eq!(
            policy.settled_verification("verify", 120, Completion::Failure),
            CompletionAction::Continue
        );
        assert_eq!(policy.consecutive_failures, 1);
        assert_eq!(policy.due, 120 + config().failure_delay_seconds);
        assert_eq!(policy.completed, 1);
        assert!(policy.begin_follow_up());
        policy.accepted("verify2".into());
        assert_eq!(
            policy.settled_verification("verify2", 140, Completion::Success),
            CompletionAction::Continue
        );
        assert_eq!(policy.consecutive_failures, 0);
        assert_eq!(policy.due, 120 + config().failure_delay_seconds);
        assert!(policy.begin_follow_up());
        policy.accepted("verify3".into());
        assert_eq!(
            policy.settled_verification("verify3", 160, Completion::Cancelled),
            CompletionAction::Stopped
        );
        assert!(policy.stopped);
    }

    #[test]
    fn verification_text_states_the_criterion() {
        assert!(verification_text("tests pass").contains("Acceptance criterion: tests pass"));
    }

    #[test]
    fn parse_intervals_modes_and_omissions() {
        for (text, seconds) in [("5s hi", 5), ("5m hi", 300), ("24h hi", 86400)] {
            assert_eq!(
                Schedule::parse(text).unwrap(),
                Schedule {
                    interval: Some(seconds),
                    prompt: "hi".into(),
                    judge: JudgeMode::Prompt,
                }
            );
        }
        assert_eq!(Schedule::parse("  ").unwrap().prompt, "");
        assert_eq!(Schedule::parse("5m").unwrap().prompt, "");
        assert_eq!(Schedule::parse("check status").unwrap().interval, None);
        assert_eq!(
            Schedule::parse("5m --until deployment is healthy -- check deploy").unwrap(),
            Schedule {
                interval: Some(300),
                prompt: "check deploy".into(),
                judge: JudgeMode::Until("deployment is healthy".into()),
            }
        );
        assert_eq!(
            Schedule::parse("--forever keep checking").unwrap(),
            Schedule {
                interval: None,
                prompt: "keep checking".into(),
                judge: JudgeMode::Forever,
            }
        );
        assert_eq!(Config::default().delay_seconds, 60);
        Config::default().validate().unwrap();
        assert!(!MAINTENANCE.is_empty());
    }

    #[test]
    fn invalid_intervals_modes_and_configuration() {
        for text in [
            "0s",
            "1s",
            "5",
            "1.5m",
            "99d",
            "25h",
            "999999999999999999999999999h",
            "--until done",
            "--until -- task",
            "--foreverish task",
        ] {
            assert!(Schedule::parse(text).is_err(), "{text}");
        }
        assert!(Schedule::parse(&"x".repeat(8193)).is_err());
        assert!(Schedule::parse(&format!("--until {} -- task", "x".repeat(8193))).is_err());
        assert!(
            Config {
                delay_seconds: 0,
                ..config()
            }
            .validate()
            .is_err()
        );
        assert!(
            Config {
                failure_delay_seconds: 0,
                ..config()
            }
            .validate()
            .is_err()
        );
        assert!(
            Config {
                max_failures: 0,
                ..config()
            }
            .validate()
            .is_err()
        );
        assert!(
            Config {
                judge_model: Some(" ".into()),
                ..config()
            }
            .validate()
            .is_err()
        );
        assert!(serde_json::from_str::<Config>("{\"unknown\":true}").is_err());
    }

    #[test]
    fn no_overlap_and_exact_completion() {
        let mut p = Policy::new(100, Some(10), &config());
        assert!(p.begin(100));
        assert!(!p.begin(100));
        p.accepted("ours".into());
        assert!(!p.begin(1000));
        assert_eq!(
            p.complete("someone-else", 1000, Completion::Success),
            CompletionAction::Ignored
        );
        assert!(!p.begin(1000));
        assert_eq!(
            p.complete("ours", 1000, Completion::Success),
            CompletionAction::Continue
        );
        assert_eq!(p.due, 1005);
        assert!(!p.begin(1004));
        assert!(p.begin(1005));
    }

    #[test]
    fn self_pacing_starts_after_completion_not_ticks() {
        let mut p = Policy::new(0, None, &config());
        assert!(p.begin(0));
        p.accepted("a".into());
        p.complete("a", 200, Completion::Success);
        assert_eq!(p.due, 260);
        assert!(!p.begin(259));
        assert!(p.begin(260));
    }

    #[test]
    fn stop_racing_acceptance_keeps_cancellation_target() {
        let mut p = Policy::new(0, Some(5), &config());
        assert!(p.begin(0));
        p.stop();
        p.accepted("late".into());
        assert_eq!(p.receipt.as_deref(), Some("late"));
        assert!(!p.begin(500));
        p.complete("late", 500, Completion::Success);
        assert!(!p.begin(1000));
    }

    #[test]
    fn failures_back_off_reset_and_stop_at_the_budget() {
        let mut c = config();
        c.max_failures = 3;
        c.failure_delay_seconds = 12;
        let mut p = Policy::new(0, None, &c);
        for (id, now) in [("a", 0), ("b", 12)] {
            assert!(p.begin(now));
            p.accepted(id.into());
            assert_eq!(
                p.complete(id, now, Completion::Failure),
                CompletionAction::Continue
            );
            assert_eq!(p.due, now + 12);
            assert!(!p.stopped);
        }
        assert_eq!(p.consecutive_failures, 2);
        assert!(p.begin(24));
        p.accepted("success".into());
        p.complete("success", 24, Completion::Success);
        assert_eq!(p.consecutive_failures, 0);

        assert!(p.begin(84));
        p.accepted("c".into());
        p.complete("c", 84, Completion::Failure);
        assert!(p.begin(96));
        p.accepted("d".into());
        p.complete("d", 96, Completion::Failure);
        assert!(p.begin(108));
        p.accepted("e".into());
        assert_eq!(
            p.complete("e", 108, Completion::Failure),
            CompletionAction::Stopped
        );
        assert!(p.stopped);
        assert_eq!(p.completed, 1);
    }

    #[test]
    fn cancellation_stops_without_using_failure_budget() {
        let mut p = Policy::new(0, None, &config());
        p.begin(0);
        p.accepted("a".into());
        assert_eq!(
            p.complete("a", 10, Completion::Cancelled),
            CompletionAction::Stopped
        );
        assert!(p.stopped);
        assert_eq!(p.consecutive_failures, 0);
    }

    #[test]
    fn judge_is_strict_bounded_and_resets_its_failure_streak() {
        assert_eq!(parse_verdict(" MET \n").unwrap(), Verdict::Met);
        assert_eq!(parse_verdict("not_met").unwrap(), Verdict::NotMet);
        assert!(parse_verdict("met because it passed").is_err());

        let mut c = config();
        c.max_judge_failures = 2;
        let mut p = Policy::new(0, None, &c);
        assert_eq!(
            p.judged(Err("bad output".into())),
            CompletionAction::Continue
        );
        assert_eq!(p.judge_failures, 1);
        assert_eq!(p.judged(Ok(Verdict::NotMet)), CompletionAction::Continue);
        assert_eq!(p.judge_failures, 0);
        assert_eq!(p.last_verdict.as_deref(), Some("not_met"));
        p.judged(Err("offline".into()));
        assert_eq!(
            p.judged(Err("still offline".into())),
            CompletionAction::Stopped
        );
        assert!(
            p.stop_reason
                .as_deref()
                .is_some_and(|reason| reason.contains("2 consecutive times"))
        );
    }
}
