# Mimir Rust plugin template

Rename the crate, package ID, and artifact, then implement only the callback
traits the plugin uses. Keep every command, tool, shortcut, surface, service, or
provider registration in the `Plugin` activation state so dropping that state
withdraws its effects.
 Command descriptors must also choose an explicit
`Availability`: use `IdleOnly` for ordinary commands and `Any` only when the
callback is designed to run while its target session is active.

```sh
rustup target add wasm32-wasip2
cargo build --locked --target wasm32-wasip2 --release
wasm-tools validate target/wasm32-wasip2/release/mimir_counter.wasm
```

Copy the component to `dist/plugin.wasm` beside `mimir-plugin.toml`, then run
`mimir plugin check dist` and `mimir plugin install dist`. For provider, live
tool, composer, service, observation, state, and replay recipes, use the
[capability cookbook](https://github.com/wasimysaid/mimir-plugins/blob/main/docs/plugin-capabilities.md) rather than adding a
parallel runtime.
