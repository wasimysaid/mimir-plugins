# Lens

A Rust Wasm Component providing real Rust, TypeScript/JavaScript, and Python
language-server diagnostics and definitions. Three lazy connections are owned
by the plugin activation. The guest uses the Rust plugin SDK and owns the `lens`
tool.

```json
{"operation":"diagnostics","path":"src/main.rs"}
{"operation":"diagnostics","path":"main.ts"}
{"operation":"definition","path":"main.py","line":3,"column":2}
{"operation":"format","path":"main.ts"}
{"operation":"check","path":"main.py"}
```

File extensions select the connection. Paths are relative to the session cwd,
or absolute; start in the project root. Navigation uses 1-based lines and
UTF-16 columns. Successful `write_file` and `edit_file` tools receive diagnostics
for up to three affected supported files. No unrelated scan or shell-edit
interception is performed. Completion titles are Diagnosed, Located, Formatted,
and Checked through ordinary tool presentation metadata.

| Files | Real server | Explicit format | Explicit check |
| --- | --- | --- | --- |
| `.rs` | `rust-analyzer` | `cargo fmt --all` | `cargo clippy --all-targets` |
| `.ts`, `.tsx`, `.js`, `.jsx`, `.mts`, `.cts`, `.mjs`, `.cjs` | `typescript-language-server --stdio` | `prettier --write PATH` | `tsc --noEmit --pretty false` (current tsconfig project) |
| `.py`, `.pyi` | `pyright-langserver --stdio` | `ruff format PATH` | `pyright PATH` |

Format/check require a path to select non-Rust; omitted path means the Cargo
workspace. Formatting changes real files. Cargo checks can execute build
scripts. Check failures are errors with actual compiler output, not clean
diagnostic results. Missing executables are explicit errors, not fallback.

Diagnostics synchronize current file contents with didOpen/didChange. Rust and
Python use LSP `textDocument/diagnostic`; only complete reports count as current.
Rust waits for workspace loading and disables check-on-save. TypeScript uses
the server's documented `typescript.tsserverRequest` execute command for
`syntacticDiagnosticsSync` and `semanticDiagnosticsSync`: both responses follow
the current synchronization, avoiding stale unversioned push notifications.
These are real language-server requests, not CLI diagnostic substitutes.
Formatting does not implicitly resynchronize; request diagnostics afterward.

Operations observe host cancellation and a 45-second protocol deadline. Failed
requests cancel their process, without replay; open a new session to reconnect.
The host owns and reaps each server and its descendants at activation retirement.
Files are limited to 1 MiB and displayed diagnostics/output are bounded. This is
a focused capability example, not an editor's complete LSP feature set.

## Dependencies and setup

`lsp-types` provides actual typed diagnostics, severities, ranges and definition
locations; TypeScript's protocol result is adapted into those same types.
`serde`/`serde_json` handle JSON-RPC/tool contracts, `url` handles file URIs,
`wasip3` provides guest filesystem/clock access, and `mimir-plugin-sdk` supplies
the public WIT bindings. The short Content-Length framing loop uses the host's
owned process resource because native transport crates' OS process/Tokio handles
cannot replace that WIT resource in this `wasm32-wasip2` component.
No unused dependency or homemade general LSP client framework is included.

Install external tools on PATH (tested versions shown):

```sh
rustup component add rust-analyzer rust-src rustfmt clippy
npm install -g typescript-language-server@6.0.0 typescript@5.9.3 pyright@1.1.413 prettier@3.9.6
uv tool install ruff==0.16.6
```

TypeScript 5.9.3 is intentional: the language server requires the JavaScript
`tsserver.js` distribution; a package without it cannot initialize. Project
dependencies and tsconfig still govern checking. Install into a project-local
prefix and prepend its `node_modules/.bin` to PATH instead if preferred.

Build the host first, then this independent package. No host rebuild is needed
to install the resulting component into a fresh session's normal global catalog:

```sh
cargo build --locked --bin mimir
rustup target add wasm32-wasip2
cargo install wasm-tools --version 1.258.0 --locked
CARGO_TARGET_DIR=target/plugin-capabilities/lens cargo test --locked --manifest-path plugins/lens/Cargo.toml
CARGO_TARGET_DIR=target/plugin-capabilities/lens cargo build --locked --manifest-path plugins/lens/Cargo.toml --target wasm32-wasip2 --release
mkdir -p target/plugin-capabilities/lens/package
cp target/plugin-capabilities/lens/wasm32-wasip2/release/mimir_lens_plugin.wasm target/plugin-capabilities/lens/package/plugin.wasm
cp plugins/lens/mimir-plugin.toml plugins/lens/LICENSE plugins/lens/UPSTREAM.md target/plugin-capabilities/lens/package/
wasm-tools validate target/plugin-capabilities/lens/package/plugin.wasm
mimir plugin install target/plugin-capabilities/lens/package
```

Set `MIMIR_CODING_AGENT_DIR` to your chosen agent home before installing. This
package has its own workspace and lockfile. Required Services are Plugin Runtime, Host System, Agent
Runtime interception and Tool Catalog. No TUI import is necessary.

To exercise it, introduce a wrong string assignment to a number/int in a small
project for each language; request diagnostics and a function's definition,
fix with `edit_file`, inspect post-edit feedback, then format and check. Pure
protocol unit tests supplement, but do not replace, actual installed-guest runs.
