# Plugin capability cookbook

Mimir plugins compose host capabilities; they do not bring a second agent loop,
scheduler, renderer, or service registry. Keep every registration/resource in the
activation state for exactly as long as its effect should remain live.

## Current contract and toolchain

Rust is the supported authoring path. Build a Component for `wasm32-wasip2` with
`mimir-plugin-sdk` 0.5.0 (`wit-bindgen` 0.61.1). The host uses Wasmtime/WASI/HTTP
48.0.1 and `wasip3` 0.8.0+wasi-0.3.0, while retaining the standard library's WASI
0.2 imports. The relevant independently versioned WIT contracts are:

- `mimir:plugin-core@2.0.0`, `mimir:tools@2.0.0`, and `mimir:tool-catalog@3.0.0`
- `mimir:agent@2.0.0`, `mimir:agents@2.0.0`, `mimir:model@2.0.0`, and
  `mimir:model-provider@2.0.0`
- `mimir:commands@2.0.0`, `mimir:host@2.0.0`, `mimir:mcp@2.0.0`,
  `mimir:observations@2.0.0`, `mimir:prompt@2.0.0`, `mimir:services@2.0.0`,
  `mimir:sessions@2.0.0`, and `mimir:tui@2.0.0`
- unchanged value/storage packages remain at 1.0: `mimir:input`, `mimir:json`,
  `mimir:presentation`, `mimir:state`, and `mimir:usage`

The component's actual imports/exports determine compatibility; the SDK crate
version is not a runtime gate. Native streams/futures, async callbacks, and owned
resources are required. This is not Pi/JavaScript compatibility.


The 2.0 capability lines use `mimir:plugin-core` 2.0's `CallContext` resource;
rebuild plugins rather than mixing it with 1.x resource identities. Tool Catalog
is 3.0 because its registration API borrows that context and carries Agent 2.0
callback resources. Tool Invocation 2.0 additionally exposes call-bound updates.
There are no compatibility adapters for these breaking lines.


| Need | Reuse |
| --- | --- |
| supported HTTP provider | callback-free `native-provider` |
| custom protocol or local CLI bridge | process-backed `provider-bridge` |
| deferred/live tools and remote work | `catalog` and `remote` |
| child work | Agent Profiles and the host Agent Runtime |
| recurring session work | Loop's retained service and Session Control receipts |
| context/private replay | Plugin State |
| observed status/UI | Session Observations and the TUI Broker |
| approval | the host's existing approval interaction |

## Providers

For an existing HTTP protocol, use a **runtime** plugin and retain
`provider_catalog::add_native`'s `Registration`. Declare the native API format,
endpoint, API-key environment variable, model capabilities, and necessary
per-model transport settings. Mimir owns the HTTP client, streaming parser,
normalization, and cancellation. The plugin owns discovery and calls
`replace_native_models` to publish a complete snapshot; rejected updates preserve
the working snapshot. No provider callback export is required.

See [`tools/plugin-live/native-provider`](../tools/plugin-live/native-provider/README.md).
It exercises the existing native transport, not a second guest HTTP adapter.

For a custom protocol or CLI bridge, call `provider_catalog::add`, retain its `Registration`,
and export `ModelProvider` with `export!(Plugin, provider)`. Return both the event
stream and terminal outcome; stream EOF is not success. The request's model ID is
provider-local, while callers select the qualified `provider/model` ID. Dropping
or closing the registration withdraws discovery and cancels/drains its admitted
calls; there is no fallback to another provider.


The main Agent and auxiliary inference paths resolve the qualified
`provider/model` through the same Model Provider Catalog. Interception may change
that qualified selection before admission; metadata, limits, usage attribution,
and execution are then pinned to the same effective provider generation.

See [`tools/plugin-live/provider-bridge`](../tools/plugin-live/provider-bridge/README.md)
for a credential-free process-backed two-request tool round trip. It proves the
normalized bridge contract, not compatibility with every vendor CLI.

## Lazy or remote tools

Publish an atomic batch with `tool_catalog::publish` and retain its
`Registration`. `replace` uses that registration's exact generations and leaves
the old batch live when replacement fails. Drop to begin withdrawal, or
`close(context).await` when deterministic cleanup is needed. Retain the resource
returned by `tool_catalog::suppress`; suppression is live and reversible too.

Tool callbacks may use Host System process/network APIs or acquire an exact
`tool_invocation` snapshot to call another plugin's tool through normal policy,
interception, observation, and result retention. Never resolve a predecessor by
name after admission. [`tools/plugin-live/catalog`](../tools/plugin-live/catalog/README.md)
demonstrates cancellable service-backed HTTP work.

During an admitted callback, use `mimir_plugin_sdk::tool_updates::{progress,
stdout, stderr}` with its borrowed `CallContext`. The host supplies invocation
identity, enforces cancellation/deadline and payload bounds, and forwards updates
through the same TUI, ACP, headless, and Session Observation path as native tools.
Updates are presentation-only; the callback's final `ToolResult` remains the
only authoritative model-visible result.

## Native composer

Composer access is TUI-scoped. Take `composer::snapshot`, then apply a
`TextEdit` carrying the same session/revision token. A stale edit or an edit
through structured content is rejected; editing never submits. Bind shortcuts
to an owned Human Command registration and register bounded completion callbacks
with `export!(Plugin, commands, completions)`. Mimir retains priority for native
commands, modal input, and its existing suggestion UI.

See [`tools/plugin-live/composer`](../tools/plugin-live/composer/README.md).
It deliberately does not replace the editor or install a global key listener.

For a temporary input-area interaction, contribute a `View` with
`ViewExtent::Composer`, then `present` it. The host suspends its editor without
rewriting the draft and restores it on dismissal or owner recovery. Refresh the
same scene for loading/result states; the host owns bounded growth and scrolling.
Use command `Argument::Optional("question")` metadata for the native gray
`[question]` hint, not a completion provider or an edit that inserts hint text.

[`plugins/btw`](../plugins/btw/README.md) combines this surface with a bounded
`session.context_snapshot` and independent Model Runtime inference. Side work
runs in a retained service with its own context; dismissal awaits `stop`, and
neither question nor answer is submitted into main history.

## Reload installed plugins

After installing, removing, enabling, disabling, or changing configuration, run
`/plugins reload` while the controller is idle. The host rescans and reconciles
the runtime root plus the invoking session root; unrelated sessions and unchanged
mounts stay live. It prepares changed packages before retiring predecessors, so a
compile/link/configuration failure leaves the old mount intact. Once retirement
succeeds, a replacement activation failure is reported as the new failed outcome;
the retired activation is not restored. A stuck retirement blocks replacement
and remains diagnosable.


## Compose a workflow from existing services

Use the narrow primitive for each job:

- contribute an Agent Profile, then let Agent Runtime own execution;
- keep long work in a retained `plugin_services::Service` and stop/drop it;
- use `session_control::current` for the invoking conversation, or retain an
  explicit `create`/`open` attachment when the plugin truly owns a session;
- consume immutable Session Observations for status/UI, not an interception bus;
- keep private replay state in Plugin State, and save an inert TUI snapshot when
  transcript replay is wanted;
- acquire Tool Catalog snapshots inside callbacks so admitted generations stay
  pinned even while live registrations change.

Guest Agent Interception callbacks keep their first ordering slot by stable
`(plugin ID, callback ID, point)` identity across retire/reactivate. Reuse a
callback ID only for that same semantic listener. `Normal` and `Prepend` retain
their existing meaning; changing placement deliberately changes topology. An
activation generation still owns admission, failure attribution, and retirement,
so an admitted old snapshot never switches to the reactivated callback.


The maintained examples are intentionally separate and composable:
[`Loop`](../plugins/loop/README.md) covers service cancellation, exact prompt
receipts, and memory reconciliation; [`claude-code`](../plugins/claude-code/README.md) covers
a CLI-backed provider and agent profile; [`remote`](../tools/plugin-live/remote/README.md) covers
owned sessions. Installing/removing one must not remove another owner's effects.
The executable installed-composition procedure is in
[`tools/plugin-live/scenarios.json`](../tools/plugin-live/scenarios.json).


## Evidence boundary

The scenario distinguishes package/build/validation evidence from behavior in an
installed host. Deterministic fixtures do not certify live vendor credentials,
Claude/Muse compatibility, or every frontend. Historical installed TUI/language
server evidence remains summarized in the
[stabilization ledger](plugin-stabilization.md); new run artifacts stay under
ignored `target/` and must be reported with failures or skipped steps.
