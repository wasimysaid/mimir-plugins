# Plugin capability cookbook

Mimir plugins compose host capabilities; they do not bring a second agent loop,
scheduler, renderer, or service registry. Keep every registration/resource in the
activation state for exactly as long as its effect should remain live.

## Current contract and toolchain

Rust is the supported authoring path. Build a Component for `wasm32-wasip2` with
the canonical packaged SDK using the [repository setup](../README.md#packaged-sdk-setup).
The SDK's [Cargo manifest](https://github.com/wasimysaid/mimir/blob/main/crates/mimir-plugin-sdk/Cargo.toml)
and [WIT contracts](https://github.com/wasimysaid/mimir/tree/main/crates/mimir-plugin-sdk/wit)
are the source of truth for toolchain dependencies and independently versioned
capabilities; inspect those files in your extracted package for its exact contract.

The component's actual imports/exports determine compatibility; the SDK crate
version is not a runtime gate. Native streams/futures, async callbacks, and owned
resources are required. This is not Pi/JavaScript compatibility.


Capability calls use the SDK's `CallContext` resource. Rebuild plugins when
contract generations change rather than mixing incompatible resource identities.
There are no compatibility adapters for breaking contracts.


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
| confined shell commands | the native `shell` with a `shell-launch` launcher |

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

## Confine shell commands

Keep the native `shell` tool and change how its runs start. Register an
`agent_interception` listener at `Point::ShellLaunch` and export `ShellLaunch`
with `export!(Plugin, shell_launch)`. For each run, return `None` to start the
command directly, a launcher program and its arguments to wrap it, or `Err` to
refuse it with a reason the model reads. Mimir appends the shell's own argv to the
launcher's and keeps owning the process: output, sessions, `inspect`,
`terminate`, timeouts and cleanup stay native. The launcher contract (stdin,
writable paths, lifetime) is in the SDK README.

Pair it with a `ToolPreExecution` interceptor when a run needs approval first, and
admit each launch by its tool call ID. [`plugins/studio-sandbox-terminal`](../plugins/studio-sandbox-terminal/README.md)
asks and admits in the interceptor and wraps every admitted run in an OS sandbox.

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
