//! Mimir-native rebuild of [pi-verdict](https://github.com/jesset/pi-verdict):
//! a permission gate that adjudicates every tool call before execution with
//! deterministic rules first and a context-aware model classifier for the gray
//! zone, resolving to allow, deny, or ask the user.
//!
//! `component` is the WebAssembly activation against Mimir's public plugin
//! SDK; the other modules are host-free and tested natively:
//!
//! - [`config`] parses and validates the user-rule configuration.
//! - [`paths`] is the lexical path normalization shared by the rule layers.
//! - [`rules`] is the deterministic pipeline: self-protection, built-in deny
//!   floor, user rules, and protected paths (`denyPaths`).
//! - [`classifier`] holds the classifier contract: prompt, sanitized
//!   transcript, `<verdict>` parsing, and the observe-only shadow cache.
//! - [`pipeline`] composes both into the three-state verdict value object.

mod classifier;
#[cfg(target_arch = "wasm32")]
mod component;
mod config;
mod paths;
mod pipeline;
mod rules;
