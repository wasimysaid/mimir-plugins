# /btw — temporary contextual side questions

`/btw what did we just change?` replaces the composer with a compact question and
“Answering…” indicator, then displays a scrollable answer in the same place
(PgUp/PgDn or mouse wheel). The
main transcript stays visible above it. Escape closes the view and restores the
native composer; while answering it also cancels and awaits the side service.
`/btw` alone opens a small question field. The native composer shows a gray
`[question]` hint from the command's argument metadata before submission.

The plugin works while the main agent is busy. It uses the main session's current
model and reasoning level and reads its **committed, compacted active-branch
context**, including completed tool exchanges. It never calls `prompt` or writes
side questions/answers into main history. It does not inspect files, execute
tools, or create a second agent. Each invocation is an independent question;
answers are ephemeral, not persisted side threads.

Context is bounded to 512 messages / 512 KiB, trimmed at whole tool exchanges by
the host. If earlier messages or incomplete exchanges are excluded, both the
view and model receive a notice. In-progress uncommitted output and the main
agent's private runtime instructions are not part of that snapshot. Answers are
bounded to 4096 output tokens / 128 KiB; token-limited answers are marked rather
than presented as complete. Provider errors stay in the side view.

## Build and install

Requires a Mimir host and packaged SDK with `ViewExtent::Composer`
(`mimir:tui@5.0.0`). Build from this repository's root against the canonical
SDK packaged from a matching Mimir checkout, not the older vendored SDK or a
published crate lacking Composer views:

```sh
MIMIR=/absolute/path/to/mimir
cargo package --locked --allow-dirty --manifest-path "$MIMIR/Cargo.toml" \
  -p mimir-plugin-sdk --target-dir "$PWD/target/btw-sdk-package"
mkdir -p target/btw-sdk
tar -xzf target/btw-sdk-package/package/mimir-plugin-sdk-0.6.2.crate -C target/btw-sdk
SDK_PACKAGE="$PWD/target/btw-sdk/mimir-plugin-sdk-0.6.2"
cargo test --locked --manifest-path plugins/btw/Cargo.toml \
  --config "patch.crates-io.mimir-plugin-sdk.path=\"$SDK_PACKAGE\""
cargo build --locked --manifest-path plugins/btw/Cargo.toml --target wasm32-wasip2 --release \
  --config "patch.crates-io.mimir-plugin-sdk.path=\"$SDK_PACKAGE\""
wasm-tools validate plugins/btw/target/wasm32-wasip2/release/mimir_btw.wasm
cp plugins/btw/target/wasm32-wasip2/release/mimir_btw.wasm plugins/btw/plugin.wasm
mimir plugin install plugins/btw
```

The manifest is TUI-only. Installation/reload uses the host's usual plugin
lifecycle; no provider credentials or alternate inference runtime are bundled.

## Verification

`cargo test` checks request construction, inherited context/model, no tool or
provider continuation, bounded-context notices, and invalid input. For the real
installed TUI flow, use Python with `pyte` and `Pillow` installed:

```sh
python plugins/btw/tests/installed_btw.py \
  /absolute/path/to/mimir/target/release/mimir \
  "$PWD/plugins/btw/target/wasm32-wasip2/release/mimir_btw.wasm" \
  "$PWD/target/btw/acceptance-01"
```

The output directory must be new. The test isolates HOME and session storage,
uses a loopback provider with no live credentials, and retains terminal-cell
JSON, PNGs, PTY bytes, provider requests, and artifact hashes. It verifies gray
hints, main-context inheritance and history isolation, loading/result layout,
Escape cancellation, bare-question editing, 80×10 long-question scrolling, and
side inference while the main task remains active.

## Design reference

Pi's [`pi-btw`](https://github.com/dbachelder/pi-btw) and
[`xz-pi-btw`](https://github.com/Xuzan9396/xz-pi/tree/main/xz-pi-btw) illustrate the
main-context / separate-side-history boundary. This implementation intentionally
keeps the screenshot's one-question interaction instead of importing their
sub-session schedulers, persistent threads, tools, or overlay layout code.

Mimir owns placement, scrolling, focus, Escape, and draft restoration through the
general `ViewExtent::Composer` API. The plugin contributes an immutable scene and
uses an activation-owned service with its own call context for inference. It
retains no borrowed command context across background work. Dismissal invalidates
the current request before awaiting cancellation, so a late result cannot reopen
the view.
