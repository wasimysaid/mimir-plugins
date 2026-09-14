# Ask a question in Mimir

A minimal Rust Wasm Component inspired by
[@juicesharp/rpiv-ask-user-question](https://github.com/juicesharp/rpiv-mono/tree/338b264c1ca4fd8828cc849b632f4f7ad88d2e78/packages/rpiv-ask-user-question).
Inspected upstream revision: `338b264c1ca4fd8828cc849b632f4f7ad88d2e78`
(`README.md`, `index.ts`, `ask-user-question.ts` and
`tool/response-envelope.ts`). The upstream MIT notice is retained in `LICENSE`.

The model invokes `ask_user_question` with one question and two to four choices:

```json
{
  "question": "Which mascot should this project use?",
  "choices": [
    {"label": "Copper otter", "description": "Friendly and distinctive."},
    {"label": "Silver heron", "description": "Calm and precise."}
  ]
}
```

Mimir's TUI Broker owns the modal, keyboard/pointer input, custom-text row,
cancel action, responsive layout and focus restoration. The guest makes one
typed `ask` call and returns one result. It does not register an input callback
or implement a second UI event loop.

The transcript receives a readable question/answer. The model and tool metadata
receive structured JSON with the same question and one of:

- `{"status":"selected","index":0,"label":"Copper otter"}` (zero-based index).
- `{"status":"custom","text":"Amber fox"}`.
- `{"status":"cancelled"}`.

A broker or input error produces `status: "error"` and an error tool result;
it is never presented as a user's selection. Cancellation selects nothing and
must not be treated as approval or retried automatically. The agent can continue
using the actual answer after the call returns.

Required Services: Tool Catalog and TUI Broker, derived from executable imports.
The manifest allows all frontends so absence of the TUI Service leaves this
valid package inactive in ACP/headless; its tool is not offered there. There is
no fake TUI provider, console answer or Pi RPC/ACP compatibility path. Other
plugins continue normally. Multi-question questionnaires, multi-select,
previews, notes, localization and editor integration are excluded.

## Build and install

Requires Rust with `wasm32-wasip2` and `wasm-tools` (tested with 1.258.0).
Install missing tools with `rustup target add wasm32-wasip2` and
`cargo install wasm-tools --version 1.258.0 --locked`.
Build Mimir first (`cargo build --locked --bin mimir`), then run these independent
package commands from the repository root:

```sh
CARGO_TARGET_DIR=target/plugin-stabilization/question/build cargo build --locked \
  --manifest-path plugins/question/Cargo.toml \
  --target wasm32-wasip2 --release
mkdir -p target/plugin-stabilization/question/package/dev.mimir.question
cp target/plugin-stabilization/question/build/wasm32-wasip2/release/mimir_question.wasm target/plugin-stabilization/question/package/dev.mimir.question/plugin.wasm
cp plugins/question/mimir-plugin.toml plugins/question/LICENSE \
  target/plugin-stabilization/question/package/dev.mimir.question/
wasm-tools validate target/plugin-stabilization/question/package/dev.mimir.question/plugin.wasm
```

Place `dev.mimir.question` in the normal global catalog at
`<agent-directory>/plugins/dev.mimir.question` and start a fresh TUI session.
The default agent directory is `~/.mimir/agent`; live tests use their existing
isolated agent directory. Do not rebuild Mimir after installation.

Question implements the SDK tool trait. This independent Cargo workspace uses
`mimir-plugin-sdk` and `serde_json`, without internal host Rust crates.
For live verification, ask the model to invoke the tool, select an option, then
use a custom answer and cancel in later turns. Check the model uses the chosen
answer, cancellation returns once, and the composer draft/focus survives.
The shared stabilization evidence records those TUI interactions and the
expected inactive mounts in other frontends; compilation alone does not prove
them.
