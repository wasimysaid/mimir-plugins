# Claude Code

One Rust/Wasm implementation with two independently installable surfaces:

- **`claude_code` tool** (`dev.mimir.claude-code-native`, session lifetime):
  Mimir delegates a task to a real Claude Code session. **CC runs its own tools**,
  edits files, runs commands, and returns its final report and session ID.
- **`claude-bridge` provider** (`dev.mimir.claude-code`, runtime lifetime):
  inference-only integration with `sonnet`, `opus`, `opus5.5`, `fable`, and `haiku`.
  Its existing `claude-code` Agent Runtime profile remains pinned to Sonnet;
  Mimir executes that profile's tools, not CC.

Install the native package for orchestration. Install the bridge as well only if
wanted. The two manifests share the same artifact; no separate scheduler,
session database, npm dependency, or Claude-specific host API is needed.

## Requirements

- Claude Code (`claude`) on `PATH`, logged in. CC handles authentication itself;
  the plugin does not read credentials. Native calls clear inherited API-key,
  third-party-provider, and effort selectors; CC's installed account still owns
  authentication and billing. Tested with CLI 2.1.281.
- Node.js (`node`) is needed only for the inference bridge's embedded MCP shim.
  The provider/profile register only when both executables probe successfully.
- Packaged Mimir SDK **0.14.0** and a compatible Mimir host. Use a host
  with graceful process cancellation (SIGTERM before forced group termination)
  so CC can clean up its own separately grouped Bash children.

## Native delegation

Ask Mimir to use **`claude_code`**, not `agent` with the inference-only
`claude-code` profile. Example tool arguments:

```json
{
  "prompt": "Implement the requested fix, run focused tests, and report the diff and results. Do not commit.",
  "model": "opus5.5",
  "reasoning_level": "medium",
  "working_directory": "/absolute/path/to/repo",
  "timeout_seconds": 600
}
```

- Models: `sonnet` (default, Sonnet 5), `opus` (Opus 5), `opus5.5`, `fable`
  (Fable 5.1), `haiku` (Haiku 4.5), or an exact `claude-*` model ID. Native
  delegation does not depend on Mimir's model catalog or the parent's provider.
- Effort: `off`, `minimal` (maps to `low`), `low`, `medium`, `high`, `xhigh`,
  `max`; omitted uses CC's default. Unsupported model/effort combinations are
  reported by CC, never silently replaced with another model.
- `mode: "full"` is the default: CC's native tools with `bypassPermissions`
  (permission skipping). Mimir does **not** approve each internal CC tool call.
  Optional `mode: "read"` exposes only Read/Grep/Glob.
- Provide a self-contained prompt; Mimir's conversation is not copied. CC uses
  its own system prompt and repo instructions. Ambient settings, MCP servers,
  skills, and auto-memory are disabled for predictable delegated tasks.
- The call waits for CC's report. CC persists its transcript in its usual store.
  Pass the returned `session_id` as `resume` with the same working directory to
  continue—even from a later Mimir session. Supply model/effort again when
  resuming; omitted model still means Sonnet. There is no mirrored plugin state.
- `timeout_seconds` and `max_turns` are optional positive integers; omission or
  `null` means **no plugin-imposed limit**. Explicit values are preserved without
  the former 1800-second/100-turn ceilings. Mimir's enclosing deadlines and
  cancellation still apply. A requested turn limit is an error, not completion;
  there is no automatic resume/retry loop. This replaces the old 300-second and
  30-turn defaults.
- CC background Bash remains disabled. Mimir owns the process resource and the
  raw callback awaits cleanup before returning. The host can nevertheless publish
  a cancelled guest-tool row before that callback drains; that row is not a
  cleanup receipt. Do not immediately reuse a writing scope. On Unix the host first gives
  CC a bounded SIGTERM grace period; detached-child cleanup depends on CC's
  signal handler, not process-tree containment. Cancellation/timeout does not
  undo edits or delete CC transcripts. Do not overlap writes in the same scope.
- The call renders like a native subagent: `◆ Claude Code running: <description>`,
  then `✓ Claude Code finished:`, `✗ … failed:` or `◷ … timed out:`. Ctrl+T adds
  the served model and effort (`Model: Opus 5.5 · high`) and Claude's current
  action (`Activity: Reading src/picker.rs`), or the first line of its report.
  `description` labels the row; without it the prompt's first line does. Thinking
  and token-level output are not displayed. The submitted prompt stays in the
  session's tool call input; Claude owns the full transcript.
- The model gets **Claude's actual final report**, not synthesized `Changed` or
  `Verified` categories, and one status line: outcome, turns, served models, cost
  and `session_id` (`Completed · 3 turns · claude-sonnet-5 · $0.42 · session_id
  …`). A failure leads with its reason and keeps Claude's last message. CLI
  stderr (for example an unrecognized model) is appended, bounded to its last 4 KiB.
  A successful worker exit is not independent Mimir verification; inspect partial
  work after turn limits, timeouts or errors before deliberately resuming.
- `read` works in Mimir Plan; `full` requires Build and is rejected before CC
  starts when called in Plan. Native execution owns this admission check,
  including when another plugin invokes the tool.

## Streaming verification

Native execution uses Claude's `stream-json` protocol. There is no fallback
single-JSON executor, second scheduler or alternate transcript store. Stderr is
drained even when its retained diagnostic tail fills; stdout is parsed record by
record rather than imposing a total-output budget. The CLI's compaction/model
warning is preserved as a diagnostic, not reclassified as a model-resolution
failure or hidden by a fallback.

```sh
python3 plugins/claude-code/tests/stream_native.py /absolute/mimir \
  /absolute/native-plugin.wasm plugins/claude-code/target/new-stream-run --tui
```

This is offline: isolated storage/HOME, a controlled parent provider and an
explicit streaming executable fixture. It checks the subagent row while running
and finished in normal and narrow terminals, exact responses, Plan admission,
explicit limits and cleanup. The separate `live_native.py --streaming` suite
makes explicitly live requests.

## Build and install

First complete the [packaged SDK setup](../../README.md#packaged-sdk-setup)
with SDK 0.14.0. Keep other plugins' SDK selection unchanged: the commands below
pass a scoped override to the extracted package. Compatibility is determined by
the component's actual WIT imports/exports, not the SDK release number; check
both packages against your host before installing.

From the repository root:

```sh
SDK_PACKAGE=/absolute/extracted/mimir-plugin-sdk-0.14.0
SDK_CONFIG="patch.crates-io.mimir-plugin-sdk.path=\"$SDK_PACKAGE\""
rustup target add wasm32-wasip2
cargo test --locked --config "$SDK_CONFIG" --manifest-path plugins/claude-code/Cargo.toml
cargo build --locked --config "$SDK_CONFIG" --manifest-path plugins/claude-code/Cargo.toml \
  --target wasm32-wasip2 --release
mkdir -p plugins/claude-code/target/package
cp plugins/claude-code/target/wasm32-wasip2/release/mimir_claude_code.wasm \
  plugins/claude-code/target/package/plugin.wasm
cp plugins/claude-code/mimir-plugin.toml plugins/claude-code/LICENSE \
  plugins/claude-code/UPSTREAM.md plugins/claude-code/target/package/
wasm-tools validate plugins/claude-code/target/package/plugin.wasm
# Native delegation package (same Wasm, session-scoped manifest):
mkdir -p plugins/claude-code/target/native-package
cp plugins/claude-code/target/package/plugin.wasm plugins/claude-code/LICENSE \
  plugins/claude-code/UPSTREAM.md plugins/claude-code/target/native-package/
cp plugins/claude-code/native/mimir-plugin.toml \
  plugins/claude-code/target/native-package/mimir-plugin.toml
mimir plugin check plugins/claude-code/target/native-package
mimir plugin check plugins/claude-code/target/package
# Install only into the intended Mimir storage:
mimir plugin install plugins/claude-code/target/native-package
# Optional: also retain the inference provider and its pinned subagent profile.
mimir plugin install plugins/claude-code/target/package
```

The plugin contributes the `claude-code` subagent profile to Mimir's Agent
Runtime during activation, so installing the package is all it takes: the
profile appears as a launchable subagent (bound to `claude-bridge/sonnet`)
whenever the plugin is enabled and its requirements resolve. The profile
contribution requires a Mimir host that serves the Agent Runtime to
runtime-scoped plugins. That service is optional: if absent, the
bridge remains available and emits a diagnostic that its profile was not
contributed. The native tool remains independent of the bridge and profile.

`mimir plugin check plugins/claude-code/target/package` reports contract
problems without activating the plugin. Remove it with
`mimir plugin remove dev.mimir.claude-code`.

## Selecting inference-bridge models

The `claude-code` profile binds itself to `claude-bridge/sonnet`; delegation
needs no further configuration (the profile is contributed during plugin
activation). To run the main agent on the bridge as well, select
the provider in global `settings.json`:

```json
{ "defaultProvider": "claude-bridge", "defaultModel": "sonnet" }
```

Any bridge model can also be chosen per session through Mimir's model picker.
Context and output limits were measured from the installed CLI's `modelUsage`
on a subscription login, so Mimir's context meter and compaction thresholds
track the real windows.

## How the bridge works

A fresh model turn converts Mimir's authoritative history (including any
compaction Mimir performed) into `stream-json` user records and starts:

1. a Node shim that hosts a localhost HTTP MCP server;
2. the `claude` CLI pinned to hermetic flags: no session persistence, no
   setting sources, no built-in tools, and only the bridge's MCP server
   attached.

Claude's streamed assistant events (text, thinking, and `tool_use` blocks)
are translated into Mimir model events. Tool calls Claude dispatches arrive
at the shim's MCP server, which parks the call and reports it; the same
`tool_use` block streams to Mimir, which executes the tool under its own
policy. The next model request delivers Mimir's tool results, and the bridge
resolves the parked MCP calls so the same Claude process continues the turn.
Steering text is delivered to Claude at tool boundaries as user records.

The turn ends when Claude finishes its answer. A cancelled request retires
the turn and stops both processes; a new prompt rebuilds from Mimir's
history, so no conversation state is hidden in the plugin. Retirement callers
share and await the same cleanup of both owned processes, including a replacement
request racing the stream pump. Usage reported to Mimir comes from Claude's own
token accounting.

The tool-use-id correlation between MCP `tools/call` requests and streamed
`tool_use` blocks follows the approach documented by
[pi-claude-bridge](UPSTREAM.md).

## Verification

```sh
# Use SDK_PACKAGE and SDK_CONFIG from the build instructions above.
cargo fmt --manifest-path plugins/claude-code/Cargo.toml -- --check
cargo test --locked --config "$SDK_CONFIG" --manifest-path plugins/claude-code/Cargo.toml
cargo clippy --locked --config "$SDK_CONFIG" --manifest-path plugins/claude-code/Cargo.toml \
  --target wasm32-wasip2 --all-targets -- -D warnings
node --test plugins/claude-code/tests/shim.test.cjs
# Explicit live subscription usage; output path must not exist:
python3 plugins/claude-code/tests/live_native.py /absolute/mimir \
  /absolute/mimir_claude_code.wasm "$PWD/target/claude-live/new-run" \
  --sdk "$SDK_PACKAGE" --live-orchestrator
```

The native tool keeps its `Execute` permission; full mode rejects host Plan
before process startup. Native raw dispatch keeps its cleanup wait alive through
SDK cancellation. Offline checks and `plugin check` do not prove authenticated
inference or detached CC-child cleanup; run the opt-in live harness separately.

Unit tests cover native argument validation, model/effort mapping, the row's
activity and model, reports and their failures, history conversion, and stream
translation. The Node regression exercises
real shim stdio/HTTP for early tool results, retries, and ID correlation.
The live script installs the package in isolated Mimir storage and runs real CC
work in an owned clone of this repository, including edits/tests, continuation,
Opus 5.5/medium plus a minimal Opus 5.5/xhigh read, Sonnet/low, Fable/high,
full-to-read resume, validation, and timeout
while a real Bash command is running. `--live-orchestrator` additionally tests a
real Sonnet Mimir parent delegating exactly once to native Opus and receiving its
report. The script temporarily symlinks the existing Claude login into a private
test HOME; it never copies credentials into evidence and removes only its own
symlink on exit. Normal sessions, settings, and installations remain untouched.
Host subprocesses have bounded deadlines and graceful interruption/termination
cleanup. The suite separately reruns the Rust test CC added, checks full-to-read
resume restrictions, and verifies that a real Bash child is gone after both tool
timeout and host SIGINT. Transcripts, exact commands/deadlines, binary hashes,
served-model usage, tool results, and the native-work diff remain under the
specified new `target/` directory. Both plugin surfaces use one frozen Wasm
snapshot. For the bridge-only run, a stdio tap forwards the real Claude CLI's
unchanged output and records its assistant model/usage; Mimir's catalog label is
not treated as proof of the served model. Native calls exec the real CLI directly.
Normal tests never make live requests.
