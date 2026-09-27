#[cfg(any(target_arch = "wasm32", test))]
mod request;

#[cfg(target_arch = "wasm32")]
mod component;
