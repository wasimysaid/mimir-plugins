#[cfg(any(target_arch = "wasm32", test))]
mod draft;

#[cfg(target_arch = "wasm32")]
mod component;
