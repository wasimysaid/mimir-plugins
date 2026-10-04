# /btw — independent side conversations

`/btw question` answers in the composer area, leaving the main transcript visible.
The inset panel has a top separator, host-rendered Markdown, a thinking indicator,
and breathing room around the content and bottom controls. There is no follow-up
field below the answer. Escape closes the view and cancels/awaits in-flight work.

Later `/btw question` commands reuse the same side memory and cache identity.
Bare `/btw` reopens the latest answer, or opens a question field if none exists.

Threads are ephemeral: the latest one survives closing its view, not plugin
reload or process restart. Side questions, answers and summaries never enter
main-session history. The plugin works while the main agent is busy and never
executes or advertises tools.

## Context and caching

Following [narumiruna/pi-btw](https://github.com/narumiruna/pi-extensions/tree/main/packages/pi-btw):

- Seed once with the newest **40,000 Unicode characters** of user/assistant
  reference text. Text and tool-call descriptions are reference material; images,
  thinking blocks and standalone tool-result messages are excluded.
- Use a small independent system prompt, not the main agent's private instructions
  or tool definitions. In Mimir the source is the committed, compaction-aware
  active context; the host snapshot has a safety ceiling of 4,096 messages / 4 MiB
  before text extraction. Missing/truncated context is disclosed.
- Pin the selected model and reasoning level when creating the thread.
- Reuse one **independent side-session/cache ID** and append successful side
  exchanges across follow-ups. Main context does not silently refresh mid-thread.
  Supported endpoint prefix/local-cache hints are enabled through the host's
  provider policy; disabled or unsupported hints remain disabled.
- Failed, cancelled or token-truncated exchanges are not retained as complete
  answers. To retry, close the view and submit the question with `/btw` again.

This does **not** reuse the main request's cached prefix. The first side call may
need a fresh prefill. Later side turns preserve their own request prefix, making
provider caching possible without sharing main continuation state. Provider cache
hits and billing savings are not guaranteed. Only text answers are retained;
provider reasoning/signature blocks are not replayed.

### Earlier compaction

Unlike the reference's unbounded successful side-turn list, this plugin summarizes
earlier context before the next request exceeds **80 KiB**, or an earlier
model-window-derived threshold (1.5 bytes per context token), whichever is smaller.
This is a byte-based heuristic, not exact token counting.

The summary uses the same model with low reasoning (off stays off), a separate
summary routing ID, and no tools. It preserves the last **two complete side
exchanges** verbatim. A summary replaces older context only after successful,
nonempty, sufficiently reducing completion. Failure or cancellation retains the
previous thread; it never silently drops older exchanges. If the question and
protected recent turns cannot fit, the plugin reports that without dropping them.

Answers and summaries request up to 2,048 output tokens, reduced for small model
windows, with a 128-KiB collection safety ceiling. Summaries cost an extra model
call only at the threshold and can lose detail; the view explicitly marks when
older context was summarized.

## Build and install

Requires a Mimir host and packaged SDK supporting `ViewExtent::Composer`
and Markdown scene blocks (`mimir:tui@8.0.0`). No new side-inference SDK interface is required.

```sh
MIMIR=/absolute/path/to/mimir
cargo package --locked --no-verify --allow-dirty --manifest-path "$MIMIR/Cargo.toml" \
  -p mimir-plugin-sdk --target-dir "$PWD/target/btw-sdk-package"
mkdir -p target/btw-sdk
tar -xzf target/btw-sdk-package/package/mimir-plugin-sdk-0.14.0.crate -C target/btw-sdk
SDK_PACKAGE="$PWD/target/btw-sdk/mimir-plugin-sdk-0.14.0"
cargo test --locked --manifest-path plugins/btw/Cargo.toml \
  --config "patch.crates-io.mimir-plugin-sdk.path=\"$SDK_PACKAGE\""
cargo build --locked --manifest-path plugins/btw/Cargo.toml --target wasm32-wasip2 --release \
  --config "patch.crates-io.mimir-plugin-sdk.path=\"$SDK_PACKAGE\""
wasm-tools validate plugins/btw/target/wasm32-wasip2/release/mimir_btw.wasm
cp plugins/btw/target/wasm32-wasip2/release/mimir_btw.wasm plugins/btw/plugin.wasm
mimir plugin install plugins/btw
```

## Verification

Unit tests cover fixed context, Unicode-safe truncation, independent routing,
append-only follow-ups, tool-free requests and transactional compaction. The real
PTY acceptance uses a loopback provider without live credentials and isolates HOME
and session storage below its output directory:

```sh
python plugins/btw/tests/installed_btw.py \
  /absolute/path/to/mimir/target/release/mimir \
  "$PWD/plugins/btw/target/wasm32-wasip2/release/mimir_btw.wasm" \
  "$PWD/target/btw/acceptance-01"
```

Requires `pyte` and `Pillow`; the output directory must be new. Evidence includes
terminal cells, PNGs, PTY bytes, provider requests and artifact hashes. The flow
checks hints, follow-up/resume caching identity, fixed main snapshots, compaction,
main-history isolation, busy-main operation, cancellation and tiny-terminal
scrolling. These checks measure behavior, not live-provider cache hit rates.

The host owns rendering, scrolling, focus and awaited inference cleanup. The
plugin owns only the thread policy, scene and activation-owned answer service;
there is no second agent loop, tool executor or provider client.
