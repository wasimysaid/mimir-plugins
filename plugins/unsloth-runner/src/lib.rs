//! Unsloth Runner: a personal Mimir plugin that launches the Unsloth helper
//! scripts (GitHub Actions staging CI, Kaggle/Colab notebook runs, and other
//! checked-in helpers) as foreground tool calls or background jobs.
pub mod evidence;
pub mod plan;

#[cfg(target_arch = "wasm32")]
mod component;

pub mod workbench;
