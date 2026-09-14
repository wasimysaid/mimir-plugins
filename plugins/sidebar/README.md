# Session sidebar

A small, independently built Rust Wasm observer. It contributes an Inspection
panel through the public TUI Broker, without private host state or terminal-frame
access. Its title comes from the first prompt observed in this activation;
model, context usage, tool activity and run status come from actual root-session
observations. Until observed, model/context are explicitly unavailable. Estimated
token counts are marked `≈`; no cost, LSP health or context values are invented.
Counters cover this activation, not reconstructed historical activity.

The visual reference is OpenCode's
[session sidebar](https://github.com/anomalyco/opencode/blob/5b1e31988ed74b821b3a7ca6647188446992aafc/packages/tui/src/routes/session/sidebar.tsx),
inspected at commit `5b1e31988ed74b821b3a7ca6647188446992aafc`. Its grouped headings,
panel background and padded layout informed this design; no upstream code was
copied. This is not a port of its plugin slots, workspace services or renderer.

The guest supplies semantic headings, paragraphs, key/value rows, spacing and a
progress block. Mimir owns theme, panel chrome, clipping and final geometry.
The current host renders explicit scene rows, not general paragraph wrapping.
This package fits its title/model to its preferred content width with a
Unicode-cell-aware ellipsis, and bounds its narrow summary likewise. This is a
small presentation choice, not a guest layout framework or SDK wrapping promise.
Wide terminals get a full-height sidebar with top-aligned content; the panel's
`fill-height` option stretches its background and divider, not its content.
Multiple fill panels share remaining height after content-sized panels.
Narrow terminals get a compact summary below
the transcript; tiny terminals hide Inspection panels so the composer keeps its
space. Streaming text does not republish the scene: only meaningful status,
context, model and tool events do. One activation-owned surface is refreshed;
teardown automatically removes it.

## Build and install

Requires Rust's `wasm32-wasip2` target and `wasm-tools`. Build the host
first, then build this separate locked workspace from the repository root:

```sh
CARGO_TARGET_DIR=target/plugin-capabilities/sidebar/build cargo build --locked \
  --manifest-path plugins/sidebar/Cargo.toml \
  --target wasm32-wasip2 --release
mkdir -p target/plugin-capabilities/packages/dev.mimir.sidebar
cp target/plugin-capabilities/sidebar/build/wasm32-wasip2/release/mimir_sidebar.wasm target/plugin-capabilities/packages/dev.mimir.sidebar/plugin.wasm
cp plugins/sidebar/mimir-plugin.toml plugins/sidebar/LICENSE \
  target/plugin-capabilities/packages/dev.mimir.sidebar/
wasm-tools validate target/plugin-capabilities/packages/dev.mimir.sidebar/plugin.wasm
```

Copy the resulting `dev.mimir.sidebar` directory into the normal
`<agent-directory>/plugins/` catalog and start a fresh TUI without rebuilding the
host. It uses `mimir-plugin-sdk` without internal Mimir Rust crates. The manifest is TUI-only.

Focused tests: `CARGO_TARGET_DIR=target/plugin-capabilities/sidebar/build cargo test
--locked --manifest-path plugins/sidebar/Cargo.toml`. Live verification should
observe a real prompt, model/context update, tool start and completion, resize to
120×40, 80×24 and 40×12, and session teardown. Build/tests alone do not prove live
delivery or visual integration.
