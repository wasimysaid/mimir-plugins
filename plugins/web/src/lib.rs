#[cfg(any(target_arch = "wasm32", test))]
mod content;

#[cfg(target_arch = "wasm32")]
mod component;
