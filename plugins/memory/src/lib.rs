#[cfg(any(target_arch = "wasm32", test))]
mod document;

#[cfg(target_arch = "wasm32")]
mod component;
