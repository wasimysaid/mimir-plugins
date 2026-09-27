#[cfg(any(target_arch = "wasm32", test))]
mod thread;

#[cfg(target_arch = "wasm32")]
mod component;
