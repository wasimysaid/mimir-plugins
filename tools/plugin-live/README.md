# Live plugin checks

Test tooling only; Mimir runs its production Wasm carrier. Build and install
plugins against an extracted packaged SDK, then exercise the relevant workflows
in the [scenario list](scenarios.json), [native HTTP provider](native-provider/README.md),
[provider bridge](provider-bridge/README.md),
[composer example](composer/README.md), [remote example](remote/README.md), and
[interactive catalog](catalog/README.md). Verify actual model requests, tool
results, interaction, and owner-scoped cleanup. The [capability cookbook](../../docs/plugin-capabilities.md)
connects these fixtures to the public contracts. The [stabilization ledger](../../docs/plugin-stabilization.md)
records earlier pre-SDK verification; its versions and pass counts are historical.

For **credential-free ACP cross-client checks**, use the separate
[scripted-provider evidence workflow](acp-evidence.md) and
[ACP integration guide](https://github.com/wasimysaid/mimir/blob/main/docs/acp.md). The live-provider requirements below
do not apply to that isolated local fixture.

Use an isolated `MIMIR_CODING_AGENT_DIR` and a temporary real-world checkout
(or the small Cargo fixture below for a deliberate diagnostic error). Its
`settings.json` must select `defaultProvider: "chatgpt"`,
`defaultModel: "gpt-5.6-luna"`, and `model.thinkingEffort: "high"`; select that
same provider/model/effort for configured classifier and summaryModel roles.
Use existing login-managed credentials without printing or committing them.
The directory override does not relocate normal session transcripts or global
skills. Verify effective model/effort in runtime events and frontend controls.


The process-backed provider fixture is credential-free and proves only its local
protocol. Keep its installed proof separate from live ChatGPT evidence. For the
composition run, install Loop, BTW, Sidebar, and a harmless unrelated plugin in
the same isolated home; follow `composition` in `scenarios.json` and record
service cancellation, saved-snapshot replay, and owner isolation after removal.

For the lens scenario, begin with this deliberately broken `src/main.rs` and
a minimal Cargo package manifest containing its own `[workspace]`:

```rust
fn greeting(count: u32) -> String { format!("hello {count}") }
fn main() {
    let count: u32 = "wrong";
    println!("message: {}", greeting(count));
}
```

## Real TUI

Install the pinned Node dependencies with `npm ci --prefix tools/plugin-live`.
Install rust-analyzer, rust-src, rustfmt and Clippy through rustup. Launch from
the repository root with an absolute isolated agent-directory override:

```sh
MIMIR_CODING_AGENT_DIR=/absolute/isolated-agent MIMIR_AGENT_TRACE=1 \
  node tools/plugin-live/terminal.mjs target/debug/mimir \
  /absolute/synthetic-project target/plugin-stabilization/pass-1-tui 9230
```

This serves a local xterm terminal at `http://127.0.0.1:9230`; it starts one
real PTY and writes private `.ansi` and `.events.jsonl` evidence. Use a new
capture prefix for each launch. The three buttons resize the real PTY. Browser
keyboard and pointer events go through terminal encoding and Mimir's input
router; no callback answers are injected. Inspect screenshots, not only the
terminal's accessible buffer. Preserve an unsent composer draft while answering
a modal. Ctrl+U clears the composer; Ctrl+K is Mimir's command menu, **not**
delete-to-end.

```sh
playwright-cli -s=plugin-tui open http://127.0.0.1:9230 --browser=firefox
playwright-cli -s=plugin-tui resize 1350 950
playwright-cli -s=plugin-tui screenshot --filename=target/plugin-stabilization/tui.png
```

Use Mimir's `/quit` command first, then stop the owned terminal server and close its
named browser. Do not kill unrelated browsers or processes. Captures may contain
conversation content; keep them ignored and review before sharing.

## ACP Inspector

The inspected working revision is `newioapp/acp-inspector` commit
`57b993e5d7fff873a04841be1eebd1591eea86b6`. Clone beneath ignored `target/`, run
`npm ci` and `npm run build`. If npm blocks native install scripts, approve
`electron` and `esbuild` explicitly and rebuild those packages. Start Electron
with `--remote-debugging-port=9223` and an isolated `--user-data-dir`.

Attach `playwright-cli -s=plugin-inspector attach --cdp=http://localhost:9223`.
Use Inspector's Command field to launch `/usr/bin/env
MIMIR_CODING_AGENT_DIR=/absolute/isolated-agent MIMIR_DISABLE_MODELS_FETCH=1
/absolute/mimir acp --approve`, with the synthetic working directory. Connect,
create a session, exchange dependent prompts, inspect actual protocol/tool
messages, cancel active work, and open a fresh session. Use the visible UI, not
an invented questionnaire protocol. Question is ordinarily inactive without
the TUI Service. Disconnect the owned agent when finished.

Inspector launches agents with its selected environment, not automatically with
Electron's environment. A login-shell selection can omit an injected
`EXA_API_KEY`. While disconnected, sync the `environment` source and reload.
The Environment tab displays values in plaintext; do not capture it. This
source-verified equivalent uses Inspector's existing configuration API without
returning credentials or injecting protocol traffic:

```js
async page => {
  await page.evaluate(async () => {
    const env = await window.api.getShellEnv("environment");
    if (!env.EXA_API_KEY) throw new Error("missing launch credential");
    await window.api.updateEnvVars(env);
    return { synced: true, exaKeyPresent: true };
  });
  await page.reload();
}
```

Headless `mimir run` accepts one CLI prompt. A retained SDK service such as
`/remote` can keep that process alive and submit additional turns through Session
Control. Separate invocations share durable plugin memory; model/tool iterations
within one run are not multiple human turns. Use JSONL plus a trace directory and
a positive run timeout for bounded probes. Never substitute native tools after a
failed guest and count the result as a passing plugin workflow.
