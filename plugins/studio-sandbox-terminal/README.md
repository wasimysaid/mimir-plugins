# Studio sandbox terminal

This optional headless Mimir plugin gives each Studio Coding conversation a foreground `shell` tool in its checkout and can ask before native file edits. Studio owns its terminal policy and launches its commands. Mimir owns the approval question, streams stdout and stderr, and cancels the process on Stop.

| Studio permission | Terminal behavior |
| --- | --- |
| Ask for approval (`ask`) | Ask for each command, then execute inside the OS sandbox. |
| Approve for me (`auto`, default) | Ask when Studio classifies the command as risky. Execute inside the OS sandbox. |
| Run automatically (`off`) | Execute without asking. Require the OS sandbox. |
| Full access (`full`) | Execute without asking and outside the OS sandbox. |

The terminal runs in Mimir Build mode. In Plan mode use the read-only project tools. Choosing Full access does not change the session from Plan to Build.

With Ask before edits (`"edits":"ask"`), every `edit_file` and `write_file` call waits for the user's approval. The approval details carry the tool's input, so a frontend can show the edit as a diff. If the user denies it, the model's tool result reads "Tool execution was not approved: Ask before edits is on, so the user decides on each file edit." The default, `"edits":"allow"`, passes every edit through unchanged.

`{"allow_edits_until_goal_ends":true}` lets edits through without asking while the session's current goal stays active. It needs an active goal. The plugin reads the goal phase whenever an edit arrives or the permissions are read, and ends the grant once that goal is paused, blocked, complete, cleared or replaced. Choosing an `edits` setting, or sending `false`, also ends it. Commands keep their terminal mode throughout.

The permissions belong to the live session activation. Closing and reopening that activation resets the terminal mode to `auto` and edits to `allow`. A browser refresh attached to the same live session preserves them. The human command `/permissions` reads the permissions with an empty argument and changes them with a JSON argument such as `{"terminal":"ask"}` or `{"edits":"ask"}`, including during a run. A change applies to the next tool call: a command admitted under the previous mode must be submitted again. The command displays the effective permissions as JSON, for example `{"allow_edits_until_goal_ends":false,"edits":"allow","terminal":"auto"}`.

Install the plugin in the agent directory for a local, single-owner Studio. Headless Mimir sessions that share the directory also load it. Without Studio's trusted helper, the replacement refuses shell calls and omits its permissions command. The TUI and other plugins keep their own policies.

Studio supplies the absolute helper filename in `UNSLOTH_CODING_SANDBOX_RUNNER` and the interpreter in `UNSLOTH_CODING_SANDBOX_PYTHON`. The plugin invokes `python -I HELPER MODE check|run` with the command on stdin as JSON. An `auto check` returns exit code 0 to run, 10 to ask, or another code to deny. A check produces no tool output. Each execution runs in the conversation checkout for up to 120 seconds and retains up to 32 KiB per output stream.

## Build and install

Use the [packaged SDK setup](../../README.md#packaged-sdk-setup) for SDK 0.16.0, then run these commands from the repository root. Set `MIMIR_CODING_AGENT_DIR` to Studio's agent directory before installing.

```sh
cargo build --locked --target wasm32-wasip2 --release --manifest-path plugins/studio-sandbox-terminal/Cargo.toml
mkdir -p target/studio-sandbox-terminal-package
cp plugins/studio-sandbox-terminal/mimir-plugin.toml target/studio-sandbox-terminal-package/
cp plugins/studio-sandbox-terminal/target/wasm32-wasip2/release/mimir_studio_sandbox_terminal.wasm target/studio-sandbox-terminal-package/plugin.wasm
mimir plugin install target/studio-sandbox-terminal-package
```

Reopen the Coding conversation to attach its new tool catalog.
