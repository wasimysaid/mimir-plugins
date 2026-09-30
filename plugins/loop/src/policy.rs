use serde::Deserialize;

pub const MIN_DELAY: u64 = 5;
pub const MAX_INTERVAL: u64 = 86_400;
/// The default prompt for bare `/loop`: continue unfinished conversation work
/// first, then bounded maintenance. No new initiatives, and the loop may stop
/// itself once nothing remains.
pub const MAINTENANCE: &str = "Continue any unfinished work from this conversation, reusing what earlier turns already established. If nothing remains unfinished, review the workspace for unfinished verification or useful maintenance and perform one bounded, safe next step. Do not start new initiatives, invent work, or repeat completed changes. Irreversible actions are only permitted when they continue work the conversation already authorized. When nothing needs attention, stop the loop and say so briefly.";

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
pub struct Schedule {
    pub interval: Option<u64>,
    pub prompt: String,
    /// `--until` acceptance condition; ordinary loops do not judge.
    pub until: Option<String>,
}
/// One interval unit in natural form: `45m`, `45 min`, `45 minutes`.
fn interval_multiplier(unit: &str) -> Option<u64> {
    Some(match unit.trim().to_ascii_lowercase().as_str() {
        "s" | "sec" | "secs" | "second" | "seconds" => 1,
        "m" | "min" | "mins" | "minute" | "minutes" => 60,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3_600,
        "d" | "day" | "days" => 86_400,
        _ => return None,
    })
}
/// Parse `<digits><unit>` into seconds within the schedule bounds.
fn interval_seconds(digits: &str, unit: &str) -> Option<u64> {
    digits
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(interval_multiplier(unit)?))
        .filter(|seconds| (MIN_DELAY..=MAX_INTERVAL).contains(seconds))
}
/// Split one leading interval from the tail: `45m check`, `45 minutes check`.
/// Unparseable prefixes stay part of the prompt.
fn leading_interval(tail: &str) -> (Option<u64>, &str) {
    let first = tail.split(char::is_whitespace).next().unwrap_or("");
    if !first.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        return (None, tail);
    }
    let split = first
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(first.len());
    let digits = &first[..split];
    if split < first.len() {
        // Digits and unit share one token: `45m`.
        return match interval_seconds(digits, &first[split..]) {
            Some(seconds) => (Some(seconds), tail[first.len()..].trim_start()),
            None => (None, tail),
        };
    }
    // Bare digits may precede a unit word: `45 minutes check`.
    let rest = tail[first.len()..].trim_start();
    let unit = rest.split(char::is_whitespace).next().unwrap_or("");
    match interval_seconds(digits, unit) {
        Some(seconds) => (Some(seconds), rest[unit.len()..].trim_start()),
        None => (None, tail),
    }
}
/// Split one trailing `every <interval>` clause: `check CI every 2 hours`.
/// Only a whole trailing clause matches; inner phrases stay in the prompt.
fn trailing_interval(body: &str) -> Option<(u64, &str)> {
    let lower = body.to_ascii_lowercase();
    let position = lower.rfind(" every ")?;
    let clause = body[position + " every ".len()..].trim_start();
    let (seconds, remainder) = leading_interval(clause);
    (seconds.is_some() && remainder.trim().is_empty())
        .then(|| (seconds.unwrap_or_default(), body[..position].trim()))
}
impl Schedule {
    pub fn parse(tail: &str) -> Result<Self, String> {
        let tail = tail.trim();
        let stripped = tail.strip_prefix("every ").map(str::trim_start);
        let (interval, body) = match stripped {
            Some(rest) => match leading_interval(rest) {
                (Some(seconds), remainder) => (Some(seconds), remainder),
                // The word `every` belonged to the prompt after all.
                (None, _) => (None, tail),
            },
            None => leading_interval(tail),
        };
        let (interval, body) = match interval {
            None => match trailing_interval(body) {
                Some((seconds, prompt)) => (Some(seconds), prompt),
                None => (None, body),
            },
            Some(seconds) => (Some(seconds), body),
        };
        if let Some(rest) = body.strip_prefix("--forever")
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            return Err(
                "`--forever` is no longer needed: ordinary loops repeat until stopped, and `--until` still judges its condition"
                    .into(),
            );
        }
        let (until, prompt) = if let Some(until) = body.strip_prefix("--until") {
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
            (Some(condition.to_string()), prompt.trim())
        } else {
            (None, body.trim())
        };
        if prompt.len() > 8192 {
            return Err("Loop prompt exceeds 8192 bytes".into());
        }
        Ok(Self {
            interval,
            prompt: prompt.into(),
            until,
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
    /// A delay requested from inside a loop turn; applied when it settles.
    requested_delay: Option<u64>,
    /// A stop requested from inside a loop turn; applied when it settles.
    stop_request: Option<String>,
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
            requested_delay: None,
            stop_request: None,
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
        self.stop_request = None;
        self.requested_delay = None;
        self.stop_reason = Some(reason.into());
    }
    /// Whether the loop runs self-paced (no fixed interval).
    pub fn is_self_paced(&self) -> bool {
        self.interval.is_none()
    }
    /// Whether no turn is admitting or outstanding.
    pub fn idle(&self) -> bool {
        !self.admitting && self.receipt.is_none()
    }
    /// Stop the loop from inside one of its own turns; applied when that
    /// turn settles so it can finish normally.
    pub fn request_stop(&mut self, reason: impl Into<String>) {
        if !self.stopped && self.stop_request.is_none() {
            self.stop_request = Some(reason.into());
        }
    }
    /// Pick the next self-paced delay from inside a loop turn, within the
    /// schedule bounds.
    pub fn request_delay(&mut self, delay_seconds: u64) {
        self.requested_delay = Some(delay_seconds.clamp(MIN_DELAY, MAX_INTERVAL));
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
        let requested_delay = self.requested_delay.take();
        if let Some(reason) = self.stop_request.take()
            && !self.stopped
        {
            self.stop_with_reason(reason);
            return CompletionAction::Stopped;
        }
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
                    // Self-paced: the settled turn may pick its own delay;
                    // otherwise wait the configured fallback.
                    None => now.saturating_add(requested_delay.unwrap_or(self.delay)),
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
        if let Some(reason) = self.stop_request.take()
            && !self.stopped
        {
            self.stop_with_reason(reason);
            return CompletionAction::Stopped;
        }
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
    fn natural_interval_forms_lead() {
        for (text, seconds) in [
            ("45m hi", 2_700),
            ("45 minutes hi", 2_700),
            ("every 45 minutes hi", 2_700),
            ("every 45m hi", 2_700),
            ("5s hi", 5),
            ("30 seconds hi", 30),
            ("2 hours hi", 7_200),
            ("1h hi", 3_600),
            ("24h hi", 86_400),
        ] {
            assert_eq!(
                Schedule::parse(text).unwrap().interval,
                Some(seconds),
                "{text}"
            );
        }
        assert_eq!(Schedule::parse("45m").unwrap().prompt, "");
        assert_eq!(Schedule::parse("every 45 minutes").unwrap().prompt, "");
        // Unparseable prefixes stay part of the prompt, not an error.
        let schedule = Schedule::parse("45 bottles of spring water").unwrap();
        assert_eq!(schedule.interval, None);
        assert_eq!(schedule.prompt, "45 bottles of spring water");
        // `every` that introduces no interval belongs to the prompt.
        let schedule = Schedule::parse("every little thing").unwrap();
        assert_eq!(schedule.interval, None);
        assert_eq!(schedule.prompt, "every little thing");
    }

    #[test]
    fn natural_interval_forms_trail() {
        let schedule = Schedule::parse("check CI every 2 hours").unwrap();
        assert_eq!(schedule.interval, Some(7_200));
        assert_eq!(schedule.prompt, "check CI");
        let schedule = Schedule::parse("watch the deploy every 30m").unwrap();
        assert_eq!(schedule.interval, Some(1_800));
        assert_eq!(schedule.prompt, "watch the deploy");
        // Only a whole trailing clause matches; inner phrases stay.
        let schedule = Schedule::parse("mention every 2 hours in the report").unwrap();
        assert_eq!(schedule.interval, None);
        assert_eq!(schedule.prompt, "mention every 2 hours in the report");
        // A leading interval wins; a later `every` stays in the prompt.
        let schedule = Schedule::parse("45m check CI every 2 hours").unwrap();
        assert_eq!(schedule.interval, Some(2_700));
        assert_eq!(schedule.prompt, "check CI every 2 hours");
    }

    #[test]
    fn until_conditions_parse_and_forever_is_gone() {
        let schedule = Schedule::parse("5m --until deployment is healthy -- check deploy").unwrap();
        assert_eq!(schedule.interval, Some(300));
        assert_eq!(schedule.until.as_deref(), Some("deployment is healthy"));
        assert_eq!(schedule.prompt, "check deploy");
        let schedule = Schedule::parse("--until tests pass --").unwrap();
        assert_eq!(schedule.until.as_deref(), Some("tests pass"));
        assert_eq!(schedule.prompt, "");
        for text in [
            "--until done",
            "--until -- task",
            "--forever keep checking",
            "--forever task",
        ] {
            assert!(Schedule::parse(text).is_err(), "{text}");
        }
        assert!(Schedule::parse(&"x".repeat(8193)).is_err());
        assert!(Schedule::parse(&format!("--until {} -- task", "x".repeat(8193))).is_err());
        // Ordinary prompts carry no implicit judge.
        let schedule = Schedule::parse("check status").unwrap();
        assert_eq!(schedule.until, None);
        assert_eq!(Config::default().delay_seconds, 60);
        Config::default().validate().unwrap();
        assert!(!MAINTENANCE.is_empty());
    }

    #[test]
    fn self_stop_and_self_pace_settle_with_the_turn() {
        let mut p = Policy::new(0, None, &config());
        assert!(p.begin(0));
        p.accepted("a".into());
        p.request_delay(600);
        p.request_stop("its purpose is complete");
        assert_eq!(
            p.complete("a", 100, Completion::Success),
            CompletionAction::Stopped
        );
        assert!(p.stopped);
        assert!(
            p.stop_reason
                .as_deref()
                .is_some_and(|reason| reason.contains("purpose"))
        );

        // Self-paced fallback waits the configured delay after completion.
        let mut p = Policy::new(0, None, &config());
        assert!(p.begin(0));
        p.accepted("b".into());
        assert_eq!(
            p.complete("b", 10, Completion::Success),
            CompletionAction::Continue
        );
        assert_eq!(p.due, 10 + config().delay_seconds);

        // A turn-requested delay replaces the fallback.
        let mut p = Policy::new(0, None, &config());
        assert!(p.begin(0));
        p.accepted("c".into());
        p.request_delay(600);
        p.complete("c", 10, Completion::Success);
        assert_eq!(p.due, 610);

        // Fixed intervals keep their schedule; delays are a self-paced hint.
        let mut p = Policy::new(0, Some(300), &config());
        assert!(p.begin(0));
        p.accepted("d".into());
        p.request_delay(600);
        p.complete("d", 10, Completion::Success);
        assert_eq!(p.due, 300);
        assert!(!p.is_self_paced());

        // Requests clamp to the schedule bounds and are one-shot.
        let mut p = Policy::new(0, None, &config());
        p.request_delay(1);
        assert_eq!(p.requested_delay, Some(MIN_DELAY));
        p.request_delay(9_999_999);
        assert_eq!(p.requested_delay, Some(MAX_INTERVAL));
        p.accepted("e".into());
        p.complete("e", 0, Completion::Cancelled);
        assert_eq!(p.requested_delay, None, "a settled turn drains requests");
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

    #[test]
    fn configuration_bounds_are_strict() {
        for config in [
            Config {
                delay_seconds: 0,
                ..config()
            },
            Config {
                failure_delay_seconds: 0,
                ..config()
            },
            Config {
                max_failures: 0,
                ..config()
            },
            Config {
                judge_model: Some(" ".into()),
                ..config()
            },
        ] {
            assert!(config.validate().is_err());
        }
        assert!(serde_json::from_str::<Config>("{\"unknown\":true}").is_err());
    }
}
