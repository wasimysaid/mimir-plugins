# Web access for Mimir

An independently built Rust Wasm Component inspired by
[nicobailon/pi-web-access](https://github.com/nicobailon/pi-web-access/tree/7ca5cdce4fdf33ddec3da4b1858215dcd0c0e382).
Inspected upstream revision: `7ca5cdce4fdf33ddec3da4b1858215dcd0c0e382`
(`README.md`, `index.ts`, `duckduckgo.ts`, and `exa.ts`). The minimal search,
readable-fetch and save workflow adapts the upstream MIT extension; its notice
is retained in `LICENSE`.

Three model-invoked tools work in TUI, ACP and headless sessions:

| Tool | Input | Behavior |
| --- | --- | --- |
| `source_search` | `{"query":"Rust HashMap entry API"}` | Search Exa and return up to five titles, URLs and excerpts. |
| `source_fetch` | `{"url":"https://doc.rust-lang.org/std/collections/struct.HashMap.html"}` | Fetch the selected page directly and extract readable HTML/text. |
| `source_save` | `{"url":"https://doc.rust-lang.org/std/collections/struct.HashMap.html","note":"HashMap entry supports updating or inserting a value."}` | Append the source and note through memory's `memory_write` tool. |

Exa is the single search provider. Launch Mimir with `EXA_API_KEY` already in its
environment; the guest reads it through standard WASI environment imports and
does not store or print it. Per the [Exa search API](https://exa.ai/docs/reference/search),
the guest sends `POST https://api.exa.ai/search` with an `x-api-key` header and
`{"query":"...","numResults":5,"contents":{"text":{"maxCharacters":3000}}}`.
Authenticated search never follows redirects or exposes provider error bodies.
Missing credentials, HTTP failures and empty/malformed results remain explicit
errors. There is no provider switch or automatic retry. DuckDuckGo was removed
after repeated real challenge/no-result responses; it is not a fallback.

Selected URLs are fetched directly through Host System's WASI HTTP interfaces,
without search credentials. Fetch follows at most five HTTP redirects, reads at most 2 MB of UTF-8
HTML/text, and returns at most 20,000 Unicode characters with explicit truncation.
It does not execute JavaScript or bypass paywalls/challenges. PDFs, video,
browser cookies, crawling, repo cloning, curator UI, provider catalogs and caches
are excluded.

`source_save` requires the independently installed `dev.mimir.memory` package
for that operation only. It captures the current Tool Catalog snapshot, invokes
the exact `memory_write` generation once, and drops the snapshot when the call
returns. It never reads private memory storage or substitutes another writer.
Missing or retiring memory produces an error; ordinary search and fetch remain
available. Successful writes follow memory's global durable document semantics;
plugin retirement cannot undo them. Read back with `memory_read`; memory's
explicit `memory_write` delete mode removes the document.

Build dependencies: `mimir-plugin-sdk` supplies the public typed bindings and
JSON conversion helpers, `wasip3` provides WASI 0.3 environment and HTTP access, `scraper` selects page content,
`html2text` renders readable pages, `url` handles escaping/redirects, and
`serde_json` handles Exa JSON, schemas and memory input. Required host Services are
Host System, Plugin Runtime, and Tool Catalog. The emitted imports declare
dependencies; there is no private host crate, native shell alias, TUI import or
second manifest dependency list.

## Build and install

Requires Rust with `wasm32-wasip2` and `wasm-tools` (tested with 1.258.0).
Install missing tools with `rustup target add wasm32-wasip2` and
`cargo install wasm-tools --version 1.258.0 --locked`.
Build Mimir first (`cargo build --locked --bin mimir`), then run these commands
from the repository root against the current public WIT contract:

```sh
CARGO_TARGET_DIR=target/plugin-stabilization/web/build cargo build --locked \
  --manifest-path plugins/web/Cargo.toml \
  --target wasm32-wasip2 --release
mkdir -p target/plugin-stabilization/web/package/dev.mimir.web
cp target/plugin-stabilization/web/build/wasm32-wasip2/release/mimir_web.wasm target/plugin-stabilization/web/package/dev.mimir.web/plugin.wasm
cp plugins/web/mimir-plugin.toml plugins/web/LICENSE \
  target/plugin-stabilization/web/package/dev.mimir.web/
wasm-tools validate target/plugin-stabilization/web/package/dev.mimir.web/plugin.wasm
```

Copy the resulting `dev.mimir.web` directory into Mimir's normal global catalog,
`<agent-directory>/plugins/dev.mimir.web`, and open a fresh session. The default
agent directory is `~/.mimir/agent`; use the existing isolated directory for live
tests. Do not rebuild Mimir after installation. This package has its own Cargo
workspace and lockfile. Host types and JSON conversion helpers come from `mimir-plugin-sdk`. Web exports
only its tool-execution handler.

Ask the model to use `source_search`, select a result, use `source_fetch`, then
answer a follow-up grounded in its content. With memory installed, explicitly
save a source note and read it back. Without memory, verify that saving fails
while a later search still works.

Focused parsing/formatting checks (these do not prove live provider/carrier use):

```sh
CARGO_TARGET_DIR=target/plugin-stabilization/web/host-tests \
  cargo test --locked --manifest-path plugins/web/Cargo.toml
cargo fmt --manifest-path plugins/web/Cargo.toml --check
CARGO_TARGET_DIR=target/plugin-stabilization/web/build \
  cargo clippy --locked --manifest-path plugins/web/Cargo.toml \
  --target wasm32-wasip2 --release -- -D warnings
```

The shared stabilization ledger records live model/frontend and provider-lifecycle
evidence. Successful compilation and parsing tests alone do not establish those
outcomes.
