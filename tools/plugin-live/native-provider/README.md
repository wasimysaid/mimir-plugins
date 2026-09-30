# SDK native HTTP provider

Before building, complete the [packaged SDK setup](../../../README.md#packaged-sdk-setup).

This callback-free SDK example registers `native-http-fixture/fixture-model` on Mimir's existing OpenAI Chat Completions transport, then refreshes its model snapshot through the retained registration. The plugin declares model metadata and names the host API-key environment variable; credential contents never cross the component contract. Its omitted `cache_hints` uses the API format default; plugins can provide the record to customize or disable automatic hints.

Set `MIMIR_NATIVE_FIXTURE_URL` to an OpenAI-compatible API root and `MIMIR_NATIVE_FIXTURE_KEY` to its API key, then build and install:

```sh
cargo build --locked --manifest-path tools/plugin-live/native-provider/Cargo.toml --target wasm32-wasip2 --release
mkdir -p tools/plugin-live/native-provider/dist
cp tools/plugin-live/native-provider/mimir-plugin.toml tools/plugin-live/native-provider/dist/
cp tools/plugin-live/native-provider/target/wasm32-wasip2/release/mimir_native_provider_example.wasm tools/plugin-live/native-provider/dist/plugin.wasm
mimir plugin check tools/plugin-live/native-provider/dist
mimir plugin install tools/plugin-live/native-provider/dist
```

The plugin exports only lifecycle; streaming, tool calls, usage, cancellation, and response normalization are handled by Mimir's native provider implementation.
