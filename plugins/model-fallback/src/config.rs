use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};

fn default_provider_id() -> String {
    "fallback".into()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capabilities {
    pub streaming: bool,
    pub tool_use: bool,
    pub vision: bool,
    pub thinking: bool,
    pub system_prompt: bool,
    pub caching: bool,
}

impl Default for Capabilities {
    fn default() -> Self {
        Self {
            streaming: true,
            tool_use: true,
            vision: false,
            thinking: true,
            system_prompt: true,
            caching: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelConfig {
    pub name: String,
    pub candidates: Vec<String>,
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u32>,
    pub capabilities: Capabilities,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub provider_id: String,
    pub fallback_on_fatal: bool,
    pub models: BTreeMap<String, ModelConfig>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawConfig {
    #[serde(default = "default_provider_id")]
    provider_id: String,
    #[serde(default)]
    fallback_on_fatal: bool,
    models: BTreeMap<String, RawModelConfig>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RawModelConfig {
    Candidates(Vec<String>),
    Detailed(RawDetailedModel),
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawDetailedModel {
    name: Option<String>,
    candidates: Vec<String>,
    context_window: Option<u64>,
    max_output_tokens: Option<u32>,
    #[serde(default)]
    capabilities: RawCapabilities,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawCapabilities {
    streaming: Option<bool>,
    tool_use: Option<bool>,
    vision: Option<bool>,
    thinking: Option<bool>,
    system_prompt: Option<bool>,
    caching: Option<bool>,
}

impl RawCapabilities {
    fn resolve(self) -> Capabilities {
        let defaults = Capabilities::default();
        Capabilities {
            streaming: self.streaming.unwrap_or(defaults.streaming),
            tool_use: self.tool_use.unwrap_or(defaults.tool_use),
            vision: self.vision.unwrap_or(defaults.vision),
            thinking: self.thinking.unwrap_or(defaults.thinking),
            system_prompt: self.system_prompt.unwrap_or(defaults.system_prompt),
            caching: self.caching.unwrap_or(defaults.caching),
        }
    }
}

impl Config {
    pub fn parse(json: &str) -> Result<Self, String> {
        let raw: RawConfig = serde_json::from_str(json)
            .map_err(|error| format!("invalid model-fallback configuration: {error}"))?;
        let provider_id = raw.provider_id.trim().to_string();
        if provider_id.is_empty() || provider_id.contains('/') {
            return Err("providerId must be a non-empty provider ID without '/'".into());
        }
        if raw.models.is_empty() {
            return Err("models must contain at least one virtual model".into());
        }

        let mut models = BTreeMap::new();
        for (raw_id, raw_model) in raw.models {
            let id = raw_id.trim().to_string();
            if id.is_empty() {
                return Err("virtual model IDs must not be empty".into());
            }
            let (name, candidates, context_window, max_output_tokens, capabilities) =
                match raw_model {
                    RawModelConfig::Candidates(candidates) => (
                        format!("{id} (fallback)"),
                        candidates,
                        None,
                        None,
                        Capabilities::default(),
                    ),
                    RawModelConfig::Detailed(model) => (
                        model
                            .name
                            .filter(|name| !name.trim().is_empty())
                            .unwrap_or_else(|| format!("{id} (fallback)")),
                        model.candidates,
                        model.context_window.filter(|value| *value > 0),
                        model.max_output_tokens.filter(|value| *value > 0),
                        model.capabilities.resolve(),
                    ),
                };
            if candidates.len() < 2 {
                return Err(format!(
                    "model {id:?} must have at least two fallback candidates"
                ));
            }
            let mut seen = HashSet::new();
            let mut validated = Vec::with_capacity(candidates.len());
            for raw_candidate in candidates {
                let candidate = raw_candidate.trim().to_string();
                let Some((candidate_provider, candidate_model)) = candidate.split_once('/') else {
                    return Err(format!(
                        "candidate {candidate:?} for model {id:?} must be qualified as provider/model"
                    ));
                };
                if candidate_provider.is_empty() || candidate_model.is_empty() {
                    return Err(format!(
                        "candidate {candidate:?} for model {id:?} must be qualified as provider/model"
                    ));
                }
                if candidate_provider == provider_id {
                    return Err(format!(
                        "candidate {candidate:?} recursively targets fallback provider {provider_id:?}"
                    ));
                }
                if !seen.insert(candidate.clone()) {
                    return Err(format!(
                        "candidate {candidate:?} is duplicated for model {id:?}"
                    ));
                }
                validated.push(candidate);
            }
            models.insert(
                id,
                ModelConfig {
                    name,
                    candidates: validated,
                    context_window,
                    max_output_tokens,
                    capabilities,
                },
            );
        }

        Ok(Self {
            provider_id,
            fallback_on_fatal: raw.fallback_on_fatal,
            models,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_short_and_detailed_models() {
        let config = Config::parse(
            r#"{
                "providerId":"router",
                "models":{
                    "glm-5.3":["a/glm-5.3","b/glm-5.3"],
                    "coder":{
                        "name":"Coder fallback",
                        "candidates":["a/coder","b/coder"],
                        "contextWindow":131072,
                        "maxOutputTokens":32768,
                        "capabilities":{"vision":true,"thinking":false}
                    }
                }
            }"#,
        )
        .unwrap();

        assert_eq!(config.provider_id, "router");
        assert_eq!(config.models["glm-5.3"].name, "glm-5.3 (fallback)");
        assert_eq!(config.models["coder"].context_window, Some(131_072));
        assert_eq!(config.models["coder"].max_output_tokens, Some(32_768));
        assert!(config.models["coder"].capabilities.vision);
        assert!(!config.models["coder"].capabilities.thinking);
    }

    #[test]
    fn defaults_to_safe_fatal_handling() {
        let config = Config::parse(r#"{"models":{"model":["a/model","b/model"]}}"#).unwrap();
        assert_eq!(config.provider_id, "fallback");
        assert!(!config.fallback_on_fatal);
    }

    #[test]
    fn rejects_unqualified_duplicate_and_recursive_candidates() {
        for (json, expected) in [
            (
                r#"{"models":{"model":["bare","b/model"]}}"#,
                "must be qualified",
            ),
            (
                r#"{"models":{"model":["a/model","a/model"]}}"#,
                "duplicated",
            ),
            (
                r#"{"models":{"model":["fallback/model","a/model"]}}"#,
                "recursively targets",
            ),
        ] {
            assert!(Config::parse(json).unwrap_err().contains(expected));
        }
    }

    #[test]
    fn rejects_unknown_fields_and_single_candidate_chains() {
        assert!(
            Config::parse(r#"{"models":{"model":["a/model","b/model"]},"typo":true}"#)
                .unwrap_err()
                .contains("unknown field")
        );
        assert!(
            Config::parse(r#"{"models":{"model":["a/model"]}}"#)
                .unwrap_err()
                .contains("at least two")
        );
    }
}
