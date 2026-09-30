# Focused live Service probes

These are test fixtures, not a sixth product plugin. Compile **exactly one** of
`model`, `child`, or `mcp` into a Component. Each exposes one `service_probe({})`
tool using `mimir-plugin-sdk`, with no dependency on host implementation crates.
Separate test agent homes keep their identical tool names from colliding.

- `model`: discovers `gpt-5.6-luna`, directly calls Model Runtime with explicit
  high reasoning, consumes the real stream through terminal completion, and
  verifies `19 + 23 = 42` and nonzero input/output usage.
- `child`: uses Agent Runtime to start the host-owned `explore` profile on
  `chatgpt/gpt-5.6-luna` / high, then observes and collects real child tool work.
- `mcp`: discovers the configured `proof-filesystem` MCP server, lists tools,
  and calls its actual `read_text_file` operation through the MCP Service.

Each fixture implements the SDK's plugin and tool traits and uses the typed
Service bindings. Child requests do not recursively enter a model-request
callback. Structured tool results use the SDK's JSON conversion helpers.

## Reproduce

First complete the [packaged SDK setup](../../../README.md#packaged-sdk-setup).

Prerequisites: built `target/debug/mimir`, Rust's `wasm32-wasip2` target,
`wasm-tools`, Node/npm, and an existing normal ChatGPT provider login. Build the
host before the guests. From the repository root, for each selected `probe`:

```sh
probe=model # then child, then mcp
export CARGO_TARGET_DIR=target/plugin-stabilization/service-probes/build
cargo build --locked --manifest-path tools/plugin-live/services/Cargo.toml \
  --target wasm32-wasip2 --release --features "$probe"
mkdir -p "target/plugin-stabilization/service-probes/$probe-home/plugins/dev.mimir.probe.$probe"
cp "$CARGO_TARGET_DIR/wasm32-wasip2/release/mimir_live_service_probe.wasm" "target/plugin-stabilization/service-probes/$probe-home/plugins/dev.mimir.probe.$probe/plugin.wasm"
```

Beside each Component put `mimir-plugin.toml` with `manifest_version = 1`,
`id = "dev.mimir.probe.model"` (substitute the selected probe),
`version = "0.0.0"`, and `artifact = "plugin.wasm"`.
Each isolated agent home's `settings.json` is:

```json
{
  "defaultProvider": "chatgpt",
  "defaultModel": "gpt-5.6-luna",
  "model": { "thinkingEffort": "high" },
  "classifier": { "provider": "chatgpt", "model": "gpt-5.6-luna", "thinkingEffort": "high" },
  "summaryModel": { "provider": "chatgpt", "model": "gpt-5.6-luna", "thinkingEffort": "high" },
  "plugins": {}
}
```

Use a symlink from each test home's `auth.json` to the existing login-managed
authentication file; do not copy or print credentials. Create an isolated
project under `target/plugin-stabilization/service-probes/project` containing
`PROOF.txt` with `service-proof-314159` and a final newline.

For the MCP case only, install the pinned official server:

```sh
npm install --prefix target/plugin-stabilization/service-probes/mcp-server \
  --ignore-scripts --no-audit --no-fund @modelcontextprotocol/server-filesystem@2026.8.31
```

Configure `mcp-home/mcp.json` with `mcpServers.proof-filesystem.command = "node"`
and `args` containing two absolute paths: the installed package's
`dist/index.js`, then the isolated project directory. If shared
`~/.config/mcp/mcp.json` defines other servers, null their names in this isolated
file so the proof does not start unrelated servers. The official server
resolves the guest's relative `PROOF.txt` against its session working directory.

From the isolated project directory, set `MIMIR_CODING_AGENT_DIR` to the selected
absolute test home and `MIMIR_DISABLE_MODELS_FETCH=1`, then run the absolute host
binary with `run --approve --output jsonl --trace-dir <absolute-proof-trace-dir>
--run-timeout-seconds 180` and this prompt:

> Call service_probe exactly once with an empty object and report its returned
> evidence. This is the installed focused Service fixture; do not substitute
> another tool.

Capture stdout and stderr separately. Require one successful `service_probe`
tool result, successful terminal completion, and effective
`model_request_start` metadata `gpt-5.6-luna` / `high`. For the child case,
also inspect source-attributed trace events with non-null `parent_agent_id`:
its actual `read_file` result must contain the proof marker, and its model
request must carry the same model/high metadata. `collect().output` can be the
child's completion summary, so it is not sufficient evidence of file contents.

For Model Runtime, require the separate `plugin_model_request_start` trace record:
it captures the effective model and reasoning after host request lowering, with
plugin/Activation/operation identity, before the actual provider call. It records
no prompt content or credentials. This direct inference is not an agent-loop
TurnEvent; the outer request's metadata alone does not prove its configuration.
These probes do not claim live MCP subscriptions/resources/prompts, child
continuation/steering/cancellation, or frontend parity. Existing focused
deterministic lifecycle tests cover the separate ownership/error contracts.
