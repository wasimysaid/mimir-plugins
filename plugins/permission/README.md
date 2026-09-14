# Approve each tool call

A small independent Rust Wasm plugin that gates agent tool calls on
one human decision. It registers only the public Agent Interception
`tool-pre-execution` callback and returns `ask` with the unchanged effective
request. Mimir owns the inline Approve/Deny menu above the composer, waits for
the answer, and invokes the tool only after approval. The guest does not own
terminal geometry, an input loop, or a pending answer resource.

The manifest selects TUI only: this example is not installed as a noninteractive
approval policy in ACP or headless sessions. Denial, cancellation, a dropped
answer, and a run deadline do not approve the effect. Every model tool call asks
again, including reads, question tools, and nested Tool Catalog invocations.
This is deliberately not a security
sandbox, persistent grant system, or permission-level replacement. Direct
filesystem/process operations inside a tool are not additional tool boundaries.

## Build and install

Requires Rust's `wasm32-wasip2` target and `wasm-tools`. Build the host
first, then build this independent Cargo workspace from the repository root:

```sh
CARGO_TARGET_DIR=target/plugin-capabilities/permission/build cargo build --locked \
  --manifest-path plugins/permission/Cargo.toml \
  --target wasm32-wasip2 --release
mkdir -p target/plugin-capabilities/permission/package/dev.mimir.permission
cp target/plugin-capabilities/permission/build/wasm32-wasip2/release/mimir_permission.wasm target/plugin-capabilities/permission/package/dev.mimir.permission/plugin.wasm
cp plugins/permission/mimir-plugin.toml plugins/permission/LICENSE \
  target/plugin-capabilities/permission/package/dev.mimir.permission/
wasm-tools validate target/plugin-capabilities/permission/package/dev.mimir.permission/plugin.wasm
```

Copy the package directory into `<agent-directory>/plugins/` and start a fresh
TUI without rebuilding the host. The package uses `mimir-plugin-sdk` and has no internal host crate dependency. Run its focused guest test with `cargo test --locked --manifest-path
plugins/permission/Cargo.toml`.

For live verification, request one file-writing call and approve it; request a
different sentinel write and deny it; finally cancel a pending approval. Check
the first effect exists, neither later effect exists, the menu disappears, and
the next human turn still works. Guest unit tests alone cannot establish these
host execution and input-routing properties.
