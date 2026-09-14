# Memory

A separately built Rust Wasm Component inspired by [pi-memory](UPSTREAM.md).
The guest owns Markdown append/replace/delete operations. It imports
`mimir-plugin-sdk` and uses serde/serde_json for tool contracts, without internal
host crate dependencies.

Tools:

- `memory_write({"content":"A fact or source note."})` appends to MEMORY.md.
- `memory_write({"mode":"replace","content":"The complete revised document."})`
  replaces the document; read first when retaining existing facts.
- `memory_read({})` returns the whole document and its revision.
- `memory_write({"mode":"delete"})` permanently deletes the document. This has
  no undo; earlier chat messages still exist. An explicit empty content string
  is also accepted with delete; any nonempty content is an error. Empty append
  or replace writes never imply deletion.

The one document lives in **global Plugin State** under `dev.mimir.memory`, key
`MEMORY.md`: all sessions and projects within one agent home share it. Keep
project qualifications in facts when relevant. It survives plugin retirement,
disablement, package removal, and process restart. Delete explicitly before
removing the package if you want to erase it. Writes use revision checks; a
concurrent modification returns an error instead of silently losing data.

The document is limited to 32 KiB. Its automatic prompt section is at most
4,096 Unicode characters including the explanatory header/truncation marker.
The plugin loads it on activation and refreshes it on user turns and writes;
unchanged revisions leave the section untouched. Replacement and deletion use
the plugin's exact section generation, preserving other plugins' sections.
The full content remains available through `memory_read`. Long content is
truncated at the end only for automatic inclusion.

Build Mimir first (`cargo build --locked --bin mimir`), then run these independent
package commands from the repository root:

```sh
rustup target add wasm32-wasip2
cargo install wasm-tools --version 1.258.0 --locked
CARGO_TARGET_DIR=target/plugin-stabilization/memory cargo test --locked \
  --manifest-path plugins/memory/Cargo.toml
CARGO_TARGET_DIR=target/plugin-stabilization/memory cargo build --locked \
  --manifest-path plugins/memory/Cargo.toml --target wasm32-wasip2 --release
mkdir -p target/plugin-stabilization/memory/package
cp target/plugin-stabilization/memory/wasm32-wasip2/release/mimir_memory_plugin.wasm target/plugin-stabilization/memory/package/plugin.wasm
cp plugins/memory/mimir-plugin.toml plugins/memory/LICENSE plugins/memory/UPSTREAM.md \
  target/plugin-stabilization/memory/package/
wasm-tools validate target/plugin-stabilization/memory/package/plugin.wasm
```

The package uses `mimir-plugin-sdk` for typed Services, callbacks and JSON conversion. Memory exports
only turn-input and tool-execution handlers. The package has its own Cargo
workspace and lockfile. Build Mimir first, then this package; installing
it does not require rebuilding Mimir. Install into a chosen agent home's normal
global catalog and open a fresh session:

```sh
export MIMIR_CODING_AGENT_DIR=/absolute/path/to/isolated-agent-home
mkdir -p "$MIMIR_CODING_AGENT_DIR/plugins/dev.mimir.memory"
cp target/plugin-stabilization/memory/package/* \
  "$MIMIR_CODING_AGENT_DIR/plugins/dev.mimir.memory/"
```

Installed packages are enabled by default unless disabled in settings. It works
without TUI: actual imports require Plugin Runtime, Plugin State, Prompt and
Context, Agent Runtime interception, and Tool Catalog Services. Their absence
leaves the Mount inactive. The web package's explicit save operation calls
`memory_write` through its operation-scoped Tool Catalog snapshot; ordinary web
search has no dependency on this memory tool.

Inspect the document through `memory_read`, or decode the host-owned persistence
representation without modifying it:

```sh
node -e 'const fs = require("node:fs"); const s = JSON.parse(fs.readFileSync(process.argv[1])); const e = s.entries.find(e => Buffer.from(e.key).toString() === "MEMORY.md"); if (e) process.stdout.write(Buffer.from(e.value));' \
  "$MIMIR_CODING_AGENT_DIR/plugin-state/global/dev.mimir.memory/state.json"
```

The Markdown value is stored as UTF-8 bytes inside the Service's transactional
JSON namespace, not a separate filesystem Markdown file. No guest filesystem
access or second storage copy is involved. Node is used only for this optional
inspection command; the plugin does not require it.

To exercise recall, ask the model to remember a distinctive fact using
`memory_write`, confirm using `memory_read`, and ask a follow-up about the fact.
Then start a fresh session and ask about it without repeating the fact. Verify
the tool output and persisted state, not only a verbal claim to remember.
