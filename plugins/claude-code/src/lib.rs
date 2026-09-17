//! claude-code: a Mimir plugin exposing the installed Claude Code CLI as
//! the `claude-bridge` model provider and the `claude-code` subagent profile.
//!
//! Pure protocol modules (`convert`, `events`, `control`, `models`,
//! `profile`) build and test on any target; `component` is the WebAssembly
//! plugin itself.

mod control;
mod convert;
mod events;
mod models;
mod profile;

#[cfg(target_arch = "wasm32")]
mod component;
