#[cfg(any(target_arch = "wasm32", test))]
mod config;
#[cfg(any(target_arch = "wasm32", test))]
mod policy;

#[cfg(target_arch = "wasm32")]
mod component;
