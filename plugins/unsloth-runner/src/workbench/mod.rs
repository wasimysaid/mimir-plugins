//! Durable workflow policy; host adapters own execution and persistence.
#[cfg(target_arch = "wasm32")]
pub mod host;
pub mod model;
