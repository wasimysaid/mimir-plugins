use serde::Deserialize;

pub const MIN_DELAY: u64 = 5;
pub const MAX_INTERVAL: u64 = 86_400;
pub const MAINTENANCE: &str = "Review the current task and workspace for useful maintenance or unfinished verification. Perform one bounded, safe next step and report the result. Do not invent work or repeat completed changes. If nothing needs attention, say so briefly.";

#[derive(Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub delay_seconds: u64,
}
impl Default for Config {
    fn default() -> Self {
        Self { delay_seconds: 60 }
    }
}
impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if !(MIN_DELAY..=MAX_INTERVAL).contains(&self.delay_seconds) {
            return Err("loop.delay_seconds must be between 5 and 86400".into());
        }
        Ok(())
    }
}
#[derive(Debug, PartialEq)]
pub struct Schedule {
    pub interval: Option<u64>,
    pub prompt: String,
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
        let prompt = if interval.is_some() {
            rest.trim()
        } else {
            tail
        };
        if prompt.len() > 8192 {
            return Err("Loop prompt exceeds 8192 bytes".into());
        }
        Ok(Self {
            interval,
            prompt: prompt.into(),
        })
    }
}

/// One admission slot, no tick queue. Times are monotonic seconds.
pub struct Policy {
    pub stopped: bool,
    pub receipt: Option<String>,
    pub due: u64,
    pub completed: u64,
    submitted: u64,
    admitting: bool,
    interval: Option<u64>,
    delay: u64,
}
impl Policy {
    pub fn new(now: u64, interval: Option<u64>, delay: u64) -> Self {
        Self {
            stopped: false,
            receipt: None,
            due: now,
            completed: 0,
            submitted: now,
            admitting: false,
            interval,
            delay,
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
    pub fn stop(&mut self) {
        self.stopped = true;
    }
    pub fn complete(&mut self, receipt: &str, now: u64, success: bool) -> bool {
        if self.receipt.as_deref() != Some(receipt) {
            return false;
        }
        self.receipt = None;
        if !success {
            self.stopped = true;
            return true;
        }
        self.completed += 1;
        self.due = match self.interval {
            Some(interval) => self
                .submitted
                .saturating_add(interval)
                .max(now.saturating_add(MIN_DELAY)),
            None => now.saturating_add(self.delay),
        };
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_intervals_and_omissions() {
        for (text, seconds) in [("5s hi", 5), ("5m hi", 300), ("24h hi", 86400)] {
            assert_eq!(
                Schedule::parse(text).unwrap(),
                Schedule {
                    interval: Some(seconds),
                    prompt: "hi".into()
                }
            );
        }
        assert_eq!(Schedule::parse("  ").unwrap().prompt, "");
        assert_eq!(Schedule::parse("5m").unwrap().prompt, "");
        assert_eq!(Schedule::parse("check status").unwrap().interval, None);
        assert_eq!(Config::default().delay_seconds, 60);
        Config::default().validate().unwrap();
        assert!(!MAINTENANCE.is_empty());
    }
    #[test]
    fn invalid_and_overflow_intervals() {
        for text in [
            "0s",
            "1s",
            "5",
            "1.5m",
            "99d",
            "25h",
            "999999999999999999999999999h",
        ] {
            assert!(Schedule::parse(text).is_err(), "{text}");
        }
        assert!(Schedule::parse(&"x".repeat(8193)).is_err());
        assert!(Config { delay_seconds: 0 }.validate().is_err());
    }
    #[test]
    fn no_overlap_and_exact_completion() {
        let mut p = Policy::new(100, Some(10), 60);
        assert!(p.begin(100));
        assert!(!p.begin(100));
        p.accepted("ours".into());
        assert!(!p.begin(1000));
        assert!(!p.complete("someone-else", 1000, true));
        assert!(!p.begin(1000));
        assert!(p.complete("ours", 1000, true));
        assert_eq!(p.due, 1005);
        assert!(!p.begin(1004));
        assert!(p.begin(1005));
    }
    #[test]
    fn self_pacing_starts_after_completion_not_ticks() {
        let mut p = Policy::new(0, None, 60);
        assert!(p.begin(0));
        p.accepted("a".into());
        p.complete("a", 200, true);
        assert_eq!(p.due, 260);
        assert!(!p.begin(259));
        assert!(p.begin(260));
    }
    #[test]
    fn stop_racing_acceptance_keeps_cancellation_target() {
        let mut p = Policy::new(0, Some(5), 60);
        assert!(p.begin(0));
        p.stop();
        p.accepted("late".into());
        assert_eq!(p.receipt.as_deref(), Some("late"));
        assert!(!p.begin(500));
        p.complete("late", 500, true);
        assert!(!p.begin(1000));
    }
    #[test]
    fn failed_or_missing_resync_receipt_stops_without_retry() {
        let mut p = Policy::new(0, None, 60);
        p.begin(0);
        p.accepted("a".into());
        p.complete("a", 10, false);
        assert!(p.stopped);
        assert!(!p.begin(10000));
        assert_eq!(p.completed, 0);
    }
}
