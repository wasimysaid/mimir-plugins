//! User-rule configuration, layered by Mimir's global/project plugin settings.
//!
//! Field names follow pi-verdict's `pi-verdict.json` so an existing rule set
//! ports over unchanged. Lenient by design: an invalid entry is skipped and
//! reported as a warning, never disabling the gate (`allow`/`deny` compile
//! failures, non-string `denyPaths` entries, malformed JSON). An absent
//! `denyPaths` carries the starter list from pi-verdict's first-run template;
//! `[]` opts out explicitly.

use regex::Regex;
use serde::Deserialize;

/// Starter protected-path list, mirroring pi-verdict's first-run template.
pub const STARTER_DENY_PATHS: &[&str] = &[
    "~/.ssh/",
    "~/.profile",
    "~/.gnupg",
    "~/.mc",
    "~/.zshrc",
    "~/.bashrc",
];

/// Validated gate configuration.
#[derive(Debug, Clone)]
pub struct Config {
    pub allow: Vec<Regex>,
    pub deny: Vec<Regex>,
    /// User-declared protected paths: plain paths, normalized by the tool side.
    pub deny_paths: Vec<String>,
    /// Built-in danger/path floor switch; the self-protection layer ignores it.
    pub builtin_deny_floor: bool,
    /// Classifier model spec `provider/model[:reasoning]`; `None` inherits the
    /// session model ("self-reflection").
    pub classifier_model: Option<String>,
    /// Notify every verdict, including allows.
    pub debug: bool,
}

/// Raw JSON shape; unknown fields are ignored so host-side schema additions
/// never break the gate.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct RawConfig {
    allow: Vec<serde_json::Value>,
    deny: Vec<serde_json::Value>,
    /// `None` (absent or null) selects the starter list; `Some(vec![])` opts out.
    deny_paths: Option<Vec<serde_json::Value>>,
    builtin_deny_floor: Option<bool>,
    classifier_model: Option<serde_json::Value>,
    debug: Option<bool>,
}

impl Config {
    /// Parse and validate plugin configuration JSON. Returns the effective
    /// configuration plus one warning per skipped entry; parse failures fall
    /// back to the defaults (the floor and self-protection stay on).
    pub fn load(json: &str) -> (Self, Vec<String>) {
        let trimmed = json.trim();
        if trimmed.is_empty() {
            return (Self::default(), Vec::new());
        }
        let raw: RawConfig = match serde_json::from_str(trimmed) {
            Ok(raw) => raw,
            Err(error) => {
                return (
                    Self::default(),
                    vec![format!(
                        "configuration parse failed: {error} — user rules not loaded"
                    )],
                );
            }
        };
        let mut warnings = Vec::new();
        let compile = |list: &[serde_json::Value], warnings: &mut Vec<String>| {
            list.iter()
                .filter_map(|value| value.as_str())
                .filter_map(|source| match Regex::new(source) {
                    Ok(re) => Some(re),
                    Err(error) => {
                        warnings.push(format!("skipped invalid regex {source:?}: {error}"));
                        None
                    }
                })
                .collect::<Vec<_>>()
        };
        let deny_paths = raw.deny_paths.map_or_else(
            || {
                STARTER_DENY_PATHS
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect()
            },
            |list| {
                list.iter()
                    .filter_map(|value| match value {
                        serde_json::Value::String(s) if !s.trim().is_empty() => {
                            Some(s.trim().to_string())
                        }
                        // Whitespace-only and null entries skip silently.
                        serde_json::Value::String(_) | serde_json::Value::Null => None,
                        other => {
                            warnings.push(format!("denyPaths: skipped non-string entry {other}"));
                            None
                        }
                    })
                    .collect()
            },
        );
        let classifier_model = match raw.classifier_model {
            Some(serde_json::Value::String(s)) if !s.trim().is_empty() => {
                Some(s.trim().to_string())
            }
            Some(other) if !other.is_null() => {
                warnings.push(format!(
                    "classifierModel: skipped non-string value {other}, using the session model"
                ));
                None
            }
            _ => None,
        };
        (
            Self {
                allow: compile(&raw.allow, &mut warnings),
                deny: compile(&raw.deny, &mut warnings),
                deny_paths,
                builtin_deny_floor: raw.builtin_deny_floor.unwrap_or(true),
                classifier_model,
                debug: raw.debug.unwrap_or(false),
            },
            warnings,
        )
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            allow: Vec::new(),
            deny: Vec::new(),
            deny_paths: STARTER_DENY_PATHS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            builtin_deny_floor: true,
            classifier_model: None,
            debug: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_carry_the_starter_deny_paths_and_floor() {
        let (config, warnings) = Config::load("{}");
        assert!(warnings.is_empty());
        assert!(config.allow.is_empty() && config.deny.is_empty());
        assert_eq!(config.deny_paths, STARTER_DENY_PATHS);
        assert!(config.builtin_deny_floor);
        assert!(config.classifier_model.is_none());
        assert!(!config.debug);
    }

    #[test]
    fn empty_and_missing_json_fall_back_to_defaults() {
        for json in ["", "   "] {
            let (config, warnings) = Config::load(json);
            assert_eq!(config.deny_paths, STARTER_DENY_PATHS);
            assert!(warnings.is_empty());
        }
    }

    #[test]
    fn upstream_camel_case_field_names_parse() {
        let json = r#"{
            "allow": ["^ls\\b"],
            "deny": ["rm "],
            "denyPaths": ["/proj/personal"],
            "builtinDenyFloor": false,
            "classifierModel": "zai/glm-5.3-flash:low",
            "debug": true
        }"#;
        let (config, warnings) = Config::load(json);
        assert!(warnings.is_empty());
        assert_eq!(config.allow.len(), 1);
        assert_eq!(config.deny.len(), 1);
        assert_eq!(config.deny_paths, ["/proj/personal"]);
        assert!(!config.builtin_deny_floor);
        assert_eq!(
            config.classifier_model.as_deref(),
            Some("zai/glm-5.3-flash:low")
        );
        assert!(config.debug);
    }

    #[test]
    fn empty_deny_paths_list_opts_out_of_the_starter_list() {
        let (config, _) = Config::load(r#"{"denyPaths": []}"#);
        assert!(config.deny_paths.is_empty());
    }

    #[test]
    fn null_deny_paths_still_means_starter_list() {
        let (config, _) = Config::load(r#"{"denyPaths": null}"#);
        assert_eq!(config.deny_paths, STARTER_DENY_PATHS);
    }

    #[test]
    fn invalid_regexes_are_skipped_and_reported() {
        let json = r#"{"allow": ["^ls\\b", "([unclosed"], "deny": ["(?:bad"]}"#;
        let (config, warnings) = Config::load(json);
        assert_eq!(config.allow.len(), 1);
        assert!(config.deny.is_empty());
        assert_eq!(warnings.len(), 2);
        assert!(warnings[0].contains("unclosed"));
    }

    #[test]
    fn non_string_deny_paths_entries_are_skipped_with_warning() {
        let json = r#"{"denyPaths": ["~/.ssh/", 42, null, "  "]}"#;
        let (config, warnings) = Config::load(json);
        assert_eq!(config.deny_paths, ["~/.ssh/"]);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("42"));
    }

    #[test]
    fn malformed_json_falls_back_to_defaults_with_warning() {
        let (config, warnings) = Config::load("{not json");
        assert_eq!(config.deny_paths, STARTER_DENY_PATHS);
        assert!(config.builtin_deny_floor);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("parse failed"));
    }

    #[test]
    fn non_string_classifier_model_warns_and_falls_back() {
        let (config, warnings) = Config::load(r#"{"classifierModel": 7}"#);
        assert!(config.classifier_model.is_none());
        assert_eq!(warnings.len(), 1);
    }
}
