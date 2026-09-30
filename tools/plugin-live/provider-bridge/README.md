# SDK process-backed model provider

Before building, complete the [packaged SDK setup](../../../README.md#packaged-sdk-setup).

This runtime plugin contributes `process-bridge/local` through the public Model Provider Catalog. Each inference calls `/bin/sh` through the SDK process API, so it requires no native provider credentials.

The first model request uses the offered native `shell` tool to run the harmless command `printf bridge-host-tool-ok`. After the host sends the successful tool result in the second model request, the bridge emits its SDK process result as the final answer. Tool-free side requests return that process text directly instead of requesting an unavailable tool.

```sh
cargo build --locked --manifest-path tools/plugin-live/provider-bridge/Cargo.toml --target wasm32-wasip2 --release
mkdir -p tools/plugin-live/provider-bridge/dist
cp tools/plugin-live/provider-bridge/mimir-plugin.toml tools/plugin-live/provider-bridge/dist/
cp tools/plugin-live/provider-bridge/target/wasm32-wasip2/release/mimir_provider_bridge_example.wasm tools/plugin-live/provider-bridge/dist/plugin.wasm
mimir plugin check tools/plugin-live/provider-bridge/dist
mimir plugin install tools/plugin-live/provider-bridge/dist
mimir
```

In the TUI, open `/model`, select `process-bridge/local`, and send a prompt. The fixture uses Mimir's normal native `shell` tool; no extra tool plugin or native model credential is required.
