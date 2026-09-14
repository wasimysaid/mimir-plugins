#[cfg(any(target_arch = "wasm32", test))]
mod protocol;

#[cfg(any(target_arch = "wasm32", test))]
mod language;

#[cfg(target_arch = "wasm32")]
mod component;
