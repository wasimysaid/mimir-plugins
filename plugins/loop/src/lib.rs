#[cfg(target_arch = "wasm32")]
mod component;
#[cfg(any(target_arch = "wasm32", test))]
mod lifecycle;
#[cfg(any(target_arch = "wasm32", test))]
mod policy;
