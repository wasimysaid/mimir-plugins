//! claude-code: a Mimir plugin exposing the installed Claude Code CLI as
//! the native `claude_code` task tool, `claude-bridge` model provider, and
//! inference-only `claude-code` subagent profile.
//!
//! Pure protocol modules (`convert`, `events`, `control`, `models`,
//! `profile`) build and test on any target; `component` is the WebAssembly
//! plugin itself.

mod control;
mod convert;
mod events;
mod models;
mod native;
mod native_stream;
mod profile;

#[cfg(target_arch = "wasm32")]
mod component;
#[cfg(target_arch = "wasm32")]
mod native_process;
