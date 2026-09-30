# Native composer SDK example

Before building, complete the [packaged SDK setup](../../../README.md#packaged-sdk-setup).
This TUI consumer now pins SDK **0.6.2** (`mimir:tui@5.0.0`); rebuild its Wasm
component for the matching host. If local Cargo configuration still patches SDK
0.6.0, pass `--config "patch.crates-io.mimir-plugin-sdk.path=\"$SDK_PACKAGE\""`
to the build below, with `SDK_PACKAGE` pointing to the extracted 0.6.2 package.

An SDK-only plugin demonstrating native draft snapshots and revision-checked edits,
an owned Ctrl+G shortcut bound to its existing Human Command, and bounded `#` issue
completions rendered by Mimir's existing suggestion menu.

```sh
cargo build --locked --manifest-path tools/plugin-live/composer/Cargo.toml --target wasm32-wasip2 --release
mkdir -p tools/plugin-live/composer/dist
cp tools/plugin-live/composer/mimir-plugin.toml tools/plugin-live/composer/dist/
cp tools/plugin-live/composer/target/wasm32-wasip2/release/mimir_composer_example.wasm tools/plugin-live/composer/dist/plugin.wasm
mimir plugin install tools/plugin-live/composer/dist
```

Type `#` to choose one of three sample issues. Ctrl+G executes the plugin's
`/example.composer:draft-issue` Human Command and prefixes the current draft.
The host rejects delayed completion edits after any intervening draft revision.

## Maintained host-test fixture

Unlike the frozen compatibility corpus, this fixture follows the current SDK ABI.
Rebuild after contract changes and update the hash below:

```sh
CARGO_TARGET_DIR=$PWD/target/quality/guests cargo build --locked --manifest-path tools/plugin-live/composer/Cargo.toml --target wasm32-wasip2 --release
cp target/quality/guests/wasm32-wasip2/release/mimir_composer_example.wasm crates/mimir-plugin/src/composer_example_guest.wasm
wasm-tools validate crates/mimir-plugin/src/composer_example_guest.wasm
sha256sum crates/mimir-plugin/src/composer_example_guest.wasm
# dbdc3ca38bfe4eb8746f7e7c0db724dffd0e421f7b6cd9e8869569d3e4f31ed0
```
