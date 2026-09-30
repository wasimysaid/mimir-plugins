//! The bridge's model catalog: Mimir model ids, display metadata, and the
//! Claude Code CLI model argument each one selects. Context windows and output
//! limits were measured against the installed CLI on a subscription login
//! (the `modelUsage` block of a `claude -p` result).

/// One catalog entry. `mcp`-side models are addressed by the Mimir id;
/// `cli` is the exact `--model` argument.
#[must_use]
pub struct BridgeModel {
    /// Model id inside the `claude-bridge` provider, e.g. `sonnet`.
    pub id: &'static str,
    /// Human-readable name for Mimir's model picker.
    pub name: &'static str,
    /// Exact `--model` value passed to the Claude Code CLI.
    pub cli: &'static str,
    /// Context window in tokens (drives Mimir's compaction threshold).
    pub context_window: u64,
    /// Maximum output tokens per assistant message.
    pub max_output_tokens: u32,
}

/// Models offered by the provider, in picker order.
pub const MODELS: &[BridgeModel] = &[
    BridgeModel {
        id: "sonnet",
        name: "Claude Sonnet 5",
        cli: "claude-sonnet-5",
        context_window: 1_000_000,
        max_output_tokens: 64_000,
    },
    BridgeModel {
        id: "opus",
        name: "Claude Opus 5",
        cli: "claude-opus-5",
        context_window: 1_000_000,
        max_output_tokens: 64_000,
    },
    BridgeModel {
        id: "opus5.5",
        name: "Claude Opus 5.5",
        cli: "claude-opus-5-5",
        context_window: 1_000_000,
        max_output_tokens: 128_000,
    },
    BridgeModel {
        id: "fable",
        name: "Claude Fable 5.1",
        cli: "claude-fable-5-1",
        context_window: 1_000_000,
        max_output_tokens: 128_000,
    },
    BridgeModel {
        id: "haiku",
        name: "Claude Haiku 4.5",
        cli: "claude-haiku-4-5",
        context_window: 200_000,
        max_output_tokens: 32_000,
    },
];

/// Resolve a Mimir model id to its catalog entry.
#[must_use]
pub fn find(id: &str) -> Option<&'static BridgeModel> {
    MODELS.iter().find(|model| model.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_ids_are_unique_and_resolvable() {
        let mut ids: Vec<_> = MODELS.iter().map(|model| model.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), MODELS.len());
        for model in MODELS {
            assert_eq!(find(model.id).map(|found| found.cli), Some(model.cli));
        }
    }

    #[test]
    fn opus_versions_are_explicit() {
        assert_eq!(find("opus5.5").unwrap().cli, "claude-opus-5-5");
        assert_eq!(find("opus").unwrap().cli, "claude-opus-5");
    }

    #[test]
    fn unknown_models_do_not_resolve() {
        assert!(find("gpt-9").is_none());
        assert!(find("").is_none());
    }
}
