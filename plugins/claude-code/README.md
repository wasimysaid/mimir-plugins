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
- Current packaged Mimir SDK **0.6.2** and a compatible Mimir host. Use a host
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
- Timeout defaults to 300 seconds (maximum 1800); `max_turns` defaults to 30
  (maximum 100). CC background Bash is disabled. Mimir owns the process resource,
  and the plugin awaits cleanup before returning. On Unix the host first gives
  CC a bounded SIGTERM grace period; detached-child cleanup depends on CC's
  signal handler, not process-tree containment. Cancellation/timeout does not
  undo edits or delete CC transcripts. Do not overlap writes in the same scope.
- Results include CC's `modelUsage` as `model_usage`, not just the requested
  model label. Errors, turn limits, and permission denials are surfaced as failed
  tool results; inspect partial work before retrying.

## Build and install

First complete the [packaged SDK setup](../../README.md#packaged-sdk-setup)
with SDK 0.6.2. If the repository's local Cargo override still points at an older
SDK, pass `--config 'patch.crates-io.mimir-plugin-sdk.path="/absolute/extracted/mimir-plugin-sdk-0.6.2"'`
to the Cargo commands below rather than changing other plugins' SDK selection.

From the repository root:

```sh
rustup target add wasm32-wasip2
cargo test --locked --manifest-path plugins/claude-code/Cargo.toml
cargo build --locked --manifest-path plugins/claude-code/Cargo.toml \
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
mimir plugin install plugins/claude-code/target/native-package
# Optional: also retain the inference provider and its pinned subagent profile.
mimir plugin install plugins/claude-code/target/package
```

The plugin contributes the `claude-code` subagent profile to Mimir's Agent
Runtime during activation, so installing the package is all it takes: the
profile appears as a launchable subagent (bound to `claude-bridge/sonnet`)
whenever the plugin is enabled and its requirements resolve. The profile
contribution requires a Mimir host that serves the Agent Runtime to
runtime-scoped plugins; on older hosts the plugin reports a missing
`mimir.agent-runtime` service and stays inactive.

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
history, so no conversation state is hidden in the plugin. Usage reported to
Mimir comes from Claude's own token accounting.

The tool-use-id correlation between MCP `tools/call` requests and streamed
`tool_use` blocks follows the approach documented by
[pi-claude-bridge](UPSTREAM.md).

## Verification

```sh
cargo test --locked --manifest-path plugins/claude-code/Cargo.toml
node --test plugins/claude-code/tests/shim.test.cjs
# Explicit live subscription usage; output path must not exist:
python3 plugins/claude-code/tests/live_native.py /absolute/mimir \
  /absolute/mimir_claude_code.wasm "$PWD/target/claude-live/new-run" \
  --sdk /absolute/extracted/mimir-plugin-sdk-0.6.2 --live-orchestrator
```

Unit tests cover native argument validation, model/effort mapping, result failures,
usage, history conversion, and stream translation. The Node regression exercises
real shim stdio/HTTP for early tool results, retries, and ID correlation.
The live script installs the package in isolated Mimir storage and runs real CC
work in an owned clone of this repository, including edits/tests, continuation,
Opus 5.5/medium, Sonnet/low, Fable/high, full-to-read resume, validation, and timeout
while a real Bash command is running. `--live-orchestrator` additionally tests a
real Sonnet Mimir parent delegating to native Opus. The script copies the
Claude login into a private test HOME and removes that copied credential on exit.
Transcripts, binary hashes, tool results, and the native-work diff remain under
the specified `target/` directory. Normal tests never make live requests.
