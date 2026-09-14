use serde::{Deserialize, Serialize};

// min width, preferred width, min height, max height. The one responsive
// scene is also the narrow/tiny fallback; terminal extent handles scrolling.
pub const VIEW_BOUNDS: (u16, u16, u16, u16) = (1, 80, 3, 512);

#[test]
fn view_geometry_respects_broker_limits_at_all_layout_sizes() {
    let (min_width, preferred_width, min_height, max_height) = VIEW_BOUNDS;
    // Same inequalities as TUI Broker validate_scene; neither dimension may
    // exceed 512. This tests the dimensions actually fed into the WIT scene.
    assert!(min_width > 0 && preferred_width >= min_width && preferred_width <= 512);
    assert!(min_height > 0 && max_height >= min_height && max_height <= 512);
    for (columns, rows) in [(120, 40), (80, 24), (40, 12)] {
        assert!(min_width <= columns && min_height <= rows);
    }
}

#[derive(Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub model: Option<String>,
    pub max_messages: u32,
    pub max_bytes: u32,
    pub max_tokens: u32,
    pub answer_bytes: usize,
    pub history_entries: usize,
    pub history_bytes: usize,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            model: None,
            max_messages: 5,
            max_bytes: 32_768,
            max_tokens: 2048,
            answer_bytes: 16_384,
            history_entries: 10,
            history_bytes: 131_072,
        }
    }
}
impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if self.max_messages > 4096
            || self.max_bytes > 4 * 1024 * 1024
            || !(1..=32_768).contains(&self.max_tokens)
            || !(1..=65_536).contains(&self.answer_bytes)
            || !(1..=32).contains(&self.history_entries)
            || !(1024..=262_144).contains(&self.history_bytes)
        {
            return Err("Invalid btw bounds (see README configuration limits)".into());
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Answer {
    pub question: String,
    pub text: String,
    pub context: String,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct History {
    pub entries: Vec<Answer>,
    pub selected: usize,
}
impl History {
    pub fn push(&mut self, answer: Answer, config: &Config) -> Result<(), String> {
        let mut next = self.clone();
        next.entries.push(answer);
        next.selected = next.entries.len() - 1;
        next.bound(config);
        if next.entries.is_empty() {
            return Err("Answer exceeds btw history budget; previous answer retained".into());
        }
        *self = next;
        Ok(())
    }
    pub fn bound(&mut self, config: &Config) {
        while self.entries.len() > config.history_entries
            || serde_json::to_vec(self).map_or(true, |bytes| bytes.len() > config.history_bytes)
        {
            if self.entries.is_empty() {
                break;
            }
            self.entries.remove(0);
            self.selected = self.selected.saturating_sub(1);
        }
        self.selected = self.selected.min(self.entries.len().saturating_sub(1));
    }
    pub fn navigate(&mut self, forward: bool) {
        self.selected = if forward {
            self.selected
                .saturating_add(1)
                .min(self.entries.len().saturating_sub(1))
        } else {
            self.selected.saturating_sub(1)
        };
    }
    pub fn latest(&mut self) {
        self.selected = self.entries.len().saturating_sub(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn answer(text: &str) -> Answer {
        Answer {
            question: "why?".into(),
            text: text.into(),
            context: "last 5".into(),
        }
    }
    #[test]
    fn defaults_and_limits() {
        let c: Config = serde_json::from_str("{}").unwrap();
        assert_eq!(c.max_messages, 5);
        assert_eq!(c.max_bytes, 32768);
        c.validate().unwrap();
        assert!(
            Config {
                max_messages: 4097,
                ..c.clone()
            }
            .validate()
            .is_err()
        );
        assert!(serde_json::from_str::<Config>("{\"whole_session\":true}").is_err());
    }
    #[test]
    fn count_bound_and_navigation() {
        let c = Config {
            history_entries: 2,
            ..Config::default()
        };
        let mut h = History::default();
        h.navigate(true);
        h.navigate(false);
        for text in ["a", "b", "c"] {
            h.push(answer(text), &c).unwrap();
        }
        assert_eq!(h.entries.len(), 2);
        assert_eq!(h.entries[0].text, "b");
        assert_eq!(h.selected, 1);
        h.navigate(false);
        h.navigate(false);
        assert_eq!(h.selected, 0);
        h.navigate(true);
        h.navigate(true);
        assert_eq!(h.selected, 1);
        h.navigate(false);
        h.latest();
        assert_eq!(h.selected, 1);
    }
    #[test]
    fn serialized_byte_budget_and_previous_answer_survive_failure() {
        let c = Config {
            history_bytes: 180,
            ..Config::default()
        };
        let mut h = History::default();
        h.push(answer("saved"), &c).unwrap();
        assert!(h.push(answer(&"💡".repeat(100)), &c).is_err());
        assert_eq!(h.entries[0].text, "saved");
        for _ in 0..20 {
            h.push(answer("\\\"\n"), &c).unwrap();
        }
        assert!(serde_json::to_vec(&h).unwrap().len() <= c.history_bytes);
    }
    #[test]
    fn owner_state_roundtrip_and_revised_limits() {
        let mut h = History::default();
        for text in ["a", "b", "c"] {
            h.push(answer(text), &Config::default()).unwrap();
        }
        let mut restored: History =
            serde_json::from_slice(&serde_json::to_vec(&h).unwrap()).unwrap();
        restored.bound(&Config {
            history_entries: 1,
            ..Config::default()
        });
        assert_eq!(restored.entries[0].text, "c");
        assert_eq!(restored.selected, 0);
    }
}
