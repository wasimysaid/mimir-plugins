# Claude Code

A Mimir plugin that turns the installed Claude Code CLI into a model provider
and a native subagent. It contributes:

- the `claude-bridge` provider, with `sonnet`, `opus`, `fable`, and `haiku`
  models running on the CLI's normal subscription login; and
- the `claude-code` subagent profile, bound to `claude-bridge/sonnet`, so both
  the main agent and the user can delegate coding work through Mimir's Agent
  Runtime.

Mimir stays authoritative over tools, permissions, history, compaction, and
lifecycle. Claude supplies inference only: each model turn spawns one `claude`
process in stream-json mode, and Claude's tool calls are executed by Mimir
under Mimir's own policy. Claude never edits the workspace itself.

## Requirements

- The Claude Code CLI (`claude`) on `PATH`, logged in with your Claude
  subscription. The bridge uses the CLI's existing login; it never reads
  credentials and never switches to API-key billing.
- Node.js (`node`) on `PATH`. The bridge embeds its own shim script, so no npm
  install is needed.

The provider and profile register only when both executables probe
successfully at activation. If either is missing the plugin is inert and the
`claude-code` profile is unavailable, so the profile never outlives its
backing provider.

## Build and install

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

## Selecting the models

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

- `cargo test` covers the protocol both ways: stream-event translation,
  history/stdin record conversion, tool-name stripping, shim control lines,
  usage and stop-reason mapping, and the model catalog.
- Live end-to-end checks ran against Mimir with the installed Claude Code CLI
  on a subscription login: delegation through the `claude-code` profile,
  multiple tool calls executed by Mimir, file changes, validation runs,
  steering, cancellation, continuation, and usage reporting. Reproduce them
  with `mimir run` in a disposable repository.
