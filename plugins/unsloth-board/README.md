# Unsloth Board

Before building, complete the [packaged SDK setup](../../README.md#packaged-sdk-setup).
This TUI consumer now pins SDK **0.6.2** (`mimir:tui@5.0.0`); rebuild its Wasm
component for the matching host. If local Cargo configuration still patches SDK
0.6.0, pass `--config "patch.crates-io.mimir-plugin-sdk.path=\"$SDK_PACKAGE\""`
to the build below, with `SDK_PACKAGE` pointing to the extracted 0.6.2 package.

Native Mimir task board for the `dev.mimir.unsloth` runner. `/unsloth` lists shared
tasks and exposes inspect, start, resume, steer, cancel and cleanup controls.
The runner owns all workflow state and execution; this TUI-only companion calls
its tools. Install both packages. Headless/ACP users need only the runner and can
use `unsloth_task` or `/unsloth-tasks`.

Build and package:

```sh
cargo build --locked --target wasm32-wasip2 --release
mkdir -p dist
cp mimir-plugin.toml dist/
cp target/wasm32-wasip2/release/mimir_unsloth_board.wasm dist/plugin.wasm
mimir plugin check dist
mimir plugin install dist
```

Requires a host supporting `mimir:tui@5.0.0`; the runner's tool interface is unchanged.
Closing the board leaves tasks running while their owning session activation remains
live. Reloading/closing that owner interrupts its tasks; use explicit resume.
No credentials or workflow state are stored in this UI package.
