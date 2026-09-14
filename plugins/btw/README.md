# BTW: bounded side questions

An ordinary public-SDK plugin, with no host command special case.

- `/btw <question>` performs independent, tool-free Model Runtime inference over a
  bounded snapshot of the current **committed, compacted model conversation**.
  It writes neither the question nor the answer to the main conversation.
- Bare `/btw` opens the latest retained answer. Left/Right browse earlier/later
  Q&A pairs; Esc closes the retained TUI view. Opening or browsing makes no model
  call. The answer body uses the host's existing view renderer and scrolling.
- Only the TUI registers this command. A question is limited to 8192 UTF-8 bytes;
  overlapping questions are rejected. Cancellation, provider/context errors,
  empty responses and output limits preserve the previous answer. A token-limit
  response is not presented as a complete answer.

The snapshot is deliberately **not the whole session**, displayed transcript,
root system prompt, or implicit provider continuation. The plugin developer
chooses message and byte bounds. Whole tool exchanges are trimmed atomically by
the host, so fewer than N messages may be returned. The answer shows the selected
message/byte counts, omitted/incomplete counts and revision. If the newest
exchange cannot fit, the command reports that limit rather than substituting
older context. Provider context-window errors remain errors; byte limits are not
token estimates. Explicit zero bounds request no historical context.

## Configuration

The ordinary plugin configuration object is strict (unknown fields rejected);
all fields are optional:

| Field | Default | Accepted value |
| --- | --- | --- |
| `model` | `null` | Model Runtime catalog ID string, or null |
| `max_messages` | `5` | Integer 0–4096 |
| `max_bytes` | `32768` | Integer 0–4194304, serialized native-message bytes |
| `max_tokens` | `2048` | Integer 1–32768 |
| `answer_bytes` | `16384` | Integer 1–65536, collected UTF-8 answer bytes |
| `history_entries` | `10` | Integer 1–32 |
| `history_bytes` | `131072` | Integer 1024–262144, entire JSON history value |

For example: `{"max_messages":5,"max_bytes":32768,"model":"your-model-id"}`.
With no model configured, the first available Model Runtime catalog entry is
used, **not necessarily the session's selected model**; set `model` to make this
explicit. No tools are advertised and no action execution is possible through
this inference call.

History lives only in the Plugin State **Memory** owner scope. It survives plugin
revision but disappears when the last live session owner closes. Detaching one
frontend is not necessarily closing the last owner. Saved-session reopen does
not recover these side answers. Registrations, input handler, view and inference
resources belong to the activation/callback; a revision recreates the view from
retained history. There is no owning Session Control `open` call to keep a closed
conversation alive. A failed state write preserves the prior retained answer.

## Build and verify

From the repository root (Rust `wasm32-wasip2`, `wasm-tools` required):

```sh
export CARGO_TARGET_DIR=target/reference-plugins
cargo test --locked --manifest-path plugins/btw/Cargo.toml
cargo build --locked --manifest-path plugins/btw/Cargo.toml --target wasm32-wasip2 --release
wasm-tools validate "$CARGO_TARGET_DIR/wasm32-wasip2/release/mimir_btw.wasm"
```

Package `plugin.wasm`, `mimir-plugin.toml` and `LICENSE` together, then install
that directory in the ordinary plugin catalog as `dev.mimir.btw`. The manifest
uses the default session lifetime. Executable imports declare the required
services; this crate depends only on the public SDK and ordinary serde crates.
Native tests exercise bounded serialized history, navigation, revision retention
and configuration. Component validation does not claim live model/TUI evidence;
the parent integration suite owns rendered PTY and host-lifecycle verification.
