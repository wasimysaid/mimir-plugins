//! The `claude-code` subagent profile's data: the launchable name, catalog
//! description, model binding, and instruction body. `component` assembles
//! these into an Agent Runtime profile contribution at activation.

/// The launchable name shown in Mimir's subagent catalog.
pub const NAME: &str = "claude-code";
/// One-line catalog description (Mimir truncates entries at 140 characters).
pub const DESCRIPTION: &str = "General-purpose coding subagent: inference runs on Claude through the claude-bridge plugin provider; every tool executes through Mimir.";
/// The provider/model selector the profile is bound to.
pub const MODEL_CLASS: &str = "claude-bridge/sonnet";
/// Instruction body delivered as the subagent's guidance.
pub const INSTRUCTIONS: &str = include_str!("instructions.md");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_and_binding_match_the_agent_catalog_contract() {
        assert_eq!(NAME, "claude-code");
        assert!(
            NAME.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        );
        assert!(!NAME.starts_with('-'));
        assert!(!NAME.ends_with('-'));
        assert_eq!(MODEL_CLASS, "claude-bridge/sonnet");
    }

    #[test]
    fn description_fits_the_catalog_limit() {
        assert!(!DESCRIPTION.trim().is_empty());
        assert!(DESCRIPTION.chars().count() <= 140);
    }

    #[test]
    fn instructions_are_frontmatter_free_guidance() {
        assert!(INSTRUCTIONS.trim().len() > 100);
        assert!(!INSTRUCTIONS.trim_start().starts_with("---"));
        assert!(INSTRUCTIONS.contains("claude-code subagent"));
        assert!(INSTRUCTIONS.contains("Mimir owns the workspace"));
        assert!(INSTRUCTIONS.contains("never claim verification you did not run"));
    }
}
