# Mimir plugin SDK

Build Rust plugins as WebAssembly components with ordinary Cargo dependencies.
The SDK owns the shared WIT contract, generates the bindings, and exports only
the callback domains your plugin selects. Mimir loads the resulting component;
plugin authors do not need to build the host.

The packaged `wit/` directory contains independently versioned capability
contracts and a composed authoring world. Pass the whole directory, including
its dependencies, to WIT tooling or generators. The Rust SDK release number is
not a host compatibility requirement.


For short provider, live-tool, composer, service, observation, state, and replay
recipes, see the [capability cookbook](https://github.com/wasimysaid/mimir-plugins/blob/main/docs/plugin-capabilities.md).

The [template](https://github.com/wasimysaid/mimir/tree/main/crates/mimir-plugin-sdk/template) is a command plugin with state owned by its activation.
`Plugin::activate` constructs that state. Selected handler traits borrow it for
each call. Use `Cell`, `RefCell`, or an async mutex as appropriate; release mutable
borrows before awaiting independent work.

```rust,ignore
mimir_plugin_sdk::export!(MyPlugin, commands, tools, observations);
```

This requires `Plugin`, `Commands`, `Tools`, and `Observations`. Other callback
selections are `lazy_skills`, `turn_input`, `model_request`,
`model_response_stream`, `tool_pre_execution`, `tool_post_execution`,
`turn_stopping`, `services`, `provider`, `completions`, and `tui`. The host
receives only the selected exports and imports reachable from your code. All
handlers share one activation instance.

`CallContext` is the authority for the current callback: its identity, deadline,
cancellation state, and diagnostics. Pass it explicitly when starting model,
MCP, process, or subagent work and when opening tool snapshots or continuations.
Do not retain a borrowed call context after its callback completes.
The SDK stops each callback future when `context.cancelled().await` completes.
Raw callback implementations must honor that signal themselves. A callback that
does not return after cancellation causes its activation to retire.

For work that outlives a command, implement `Services`, select `services` in
`export!`, and call `raw::plugin_services::start_service(name, input)`. Retain its
`Service` resource in your plugin state. The host invokes `run_service` with an
independent context; services created during activation start after publication.
`wait().await` observes completion, `stop().await` stops the service, and dropping
the resource stops it too. Cancelling a wait leaves the retained service running.
Retirement stops all services owned by that activation.

`raw` exposes the complete typed host contract. `exports` and `export_raw!` allow
manual implementations of the generated callback traits. `json::schema::<T>()`
derives a tool input schema with Schemars; `json::from_wire::<T>()` decodes that
input with Serde. `json::to_wire` and `json::encode` preserve integer precision.
The SDK re-exports Serde, Schemars, `wit_bindgen`, `wit_stream`, and `wit_future`.
Generated data records and enums implement Serde with snake-case names, so a
plugin can send typed session snapshots or events over its own transport without
maintaining duplicate DTOs. Resources, streams, futures, and flags are not data
records and do not implement these serialization traits.
`raw::tool_catalog::publish` and `suppress` return activation-owned resources
that work during activation or an admitted callback/service. Retain each handle;
dropping it starts cleanup, while `close(context).await` waits for cleanup.
Other plugins' contributions remain owned by them.

Model inference, MCP operations, and processes return native streams and
completion futures. Read or discard the streams, then await completion to detect
errors. Read process stdout and stderr concurrently while the child is running.
Dropping a process, inference, MCP operation, or subagent resource stops its work.
Cancelling a subagent `wait` leaves a retained run alive; `cancel` stops it.

## Activation lifetime

Plugins default to `lifetime = "session"` in `mimir-plugin.toml`. Each conversation
owns its activation, and trusted project settings may configure it.
Use `lifetime = "runtime"` for a process service such as a local UI. Runtime
activations survive switching conversations and stop when Mimir exits. Runtime
activations have Plugin Runtime, Host System, Plugin State, Human Commands,
Session Control, Tool Invocation, and Provider Catalog. Session-bound services
are available in session activations. `/plugins reload` explicitly reconciles
the runtime root and the invoking session root at an idle controller boundary;
it does not rebuild unrelated open sessions.

A runtime command appears in every session. Its `context.snapshot()?.session_id`
is the actual invoking session identity; a runtime activation or background
service has no implicit session. A command can capture `session_control::current`
for non-owning background access, or explicitly `open` a session to keep it alive.
Never retain the borrowed call context. Host System's working directory remains
the owner's startup directory.

`StateScope::Memory` is ephemeral state owned by the session or process, isolated
by plugin ID. It survives plugin revisions until that owner closes. Project and
global scopes persist across process exits. Ordinary Rust fields remain the
simplest choice for state that belongs to one activation.

## Contributions and tool invocation

Retain the `Registration` returned by `human_commands::add` in your activation.
Dropping it stops new calls; accepted calls finish. `registration.close(context)`
awaits that cleanup, and cancelling the wait leaves cleanup running. A command
can drop its own registration, but cannot await its own closure. `replace`
returns a separate registration; dropping it restores a retained predecessor.

Human commands are not model turns. Return `Handled` when a command already
updated its own view and needs no transcript output, `Display` for a textual
response, or `Submit` with the shared `raw::input::Input` and explicit delivery
mode to request model work. The shared session controller owns submission and
completion; frontends do not reinterpret a string as a realtime interruption.
Long asynchronous commands do not block TUI input or parent streaming. Command
results remain bound to the accepting session and registration generation.


Every descriptor declares `Availability::IdleOnly` or `Availability::Any`.
`IdleOnly` rejects invocation while the target session has active work. `Any`
admits the command callback during activity, which is useful for control commands
that stop or steer owned work. Availability is only host admission policy: it is
not a permission grant and does not change delivery semantics, registration
ownership, or callback/resource lifetime.

Prompt sections and skills follow the same ownership rule. `add_section` and
`add_skill` return resources; `update` changes their contents through the same
handle, and Drop withdraws them.

Keep reusable instructions and tool definitions stable to preserve prompt-cache
reuse. Put changing state in request-local sections or tool results. Model-request
interception can intentionally rewrite earlier context, but changes to that
prefix can reduce cache reuse.


Agent Interception uses each guest listener's callback ID with its plugin ID and
typed point to preserve the listener's first `Normal` or `Prepend` slot across
reactivation. Keep callback IDs stable for the same semantic listener. Activation
generation remains separate and continues to pin admitted calls and retirement.

`tool_catalog` contributes tools. `tool_invocation::acquire(context, target).await?`
pins the tools of a conversation for the current callback. Pass `None` for the
callback's conversation, or `Some(&session)` for any session your plugin has
opened. Runtime services without an invoking conversation must pass a session.
Use `snapshot.list()` to discover tool definitions and `snapshot.invoke(name,
input).await?` to invoke an exact pinned generation. Snapshots expire when the
callback returns. A takeover can use `pinned_predecessor(context)` to invoke the
generation it replaced.

Tool calls use the target's mode, policy, interception, observations, and mutable
tool state. They work while the session is idle or streaming; tools that do not
need a model also work without a configured provider.


### Provider contributions

Use a runtime plugin and retain its Provider Catalog registration. For an
HTTP API supported by Mimir, prefer `provider_catalog::add_native`: declare the
native API format, endpoint, API-key environment variable, and models. Omit
`cache_hints` to use that API format's cache defaults, or provide it to customize
or explicitly disable automatic cache hints. The host
uses its existing OpenAI Chat Completions, OpenAI Responses, Anthropic Messages,
or Google Generative AI adapter; no `ModelProvider` export or guest HTTP/SSE
implementation is needed. Discovery stays in the plugin; publish updated model
metadata and transport settings with `replace_native_models`. See the
[native HTTP example](https://github.com/wasimysaid/mimir-plugins/blob/main/tools/plugin-live/native-provider/README.md).

For a CLI bridge or a different protocol, use `provider_catalog::add` and export
`ModelProvider` with `export!(Plugin, provider)`. The callback receives the
provider-local model ID and authoritative invocation context; return both its
event stream and terminal outcome. Update this path with `replace_models`.
See the [process bridge](https://github.com/wasimysaid/mimir-plugins/blob/main/tools/plugin-live/provider-bridge/README.md).

Both paths use the same owned catalog and qualified `provider/model` selection.
Main Agent and auxiliary requests both resolve and execute through that catalog;
post-interception selection, metadata, limits, usage, and provider generation stay
coherent.
Rejected replacements leave the last working snapshot intact. Dropping or closing
the registration withdraws it without falling back to another provider. API-key
environment references are resolved in the host; this does not add OAuth/login
integration or expose credentials through the model catalog.


A tool callback can publish transient updates through `tool_updates::progress`,
`tool_updates::stdout`, and `tool_updates::stderr`. The borrowed `CallContext`
binds every update to the host-assigned invocation; plugins never supply an ID.
Progress text is limited to 16 KiB and each output chunk to 64 KiB. Updates stop
when the callback is cancelled or ends and never replace its final `ToolResult`.

### Tool presentation

`tool_catalog::Descriptor.presentation` is a typed, owner-authored record:

```rust,ignore
use mimir_plugin_sdk::raw::presentation::{
    ToolDisplayKind, ToolPresentation, ToolPreviewPolicy, ToolResultState,
};

let presentation = ToolPresentation {
    title: "Check project".into(),
    display_kind: ToolDisplayKind::Generic,
    summary: None,
    locations: vec![],
    result_state: ToolResultState::Normal,
    preview: ToolPreviewPolicy::Compact,
    subagent: None,
};
```

A result's `presentation` is an optional `ToolPresentationOverride`. Each absent
field inherits the resolved start value; explicit `Generic`, `Full`, and empty
locations are real replacements, not fallback sentinels. Use a final title such
as “Checked project”, a short useful summary, and explicit source locations
(one-based lines). Do not put raw arguments or an output body in the title.

The host resolves presentation after interception from the admitted tool owner
and effective input, then saves start/final semantics with a host invocation ID.
TUI and ACP replay use those records even after the plugin is removed. Taking
over `read_file`, for example, does not impose native read headings on a plugin.
These display fields are not model-facing tool definitions or permissions.

`ToolResult.display_content` carries typed public text, images, audio, embedded
text/blob resources or links; `model_content` remains separate. The host bounds
rich content and ACP redacts public text/raw previews. Keep secrets out of titles,
resource URIs and other display data. Preview policy reduces successful chatter,
not important error diagnostics. Actual renderer support varies by client.

The typed WIT records replace opaque presentation JSON and completion-label maps.
Rebuild guests against this SDK; no legacy presentation codec is retained.


## Sessions

`raw::session_control` separates access from ownership:

- `current(context)` accesses the exact live session associated with the call,
  without keeping it alive. It never restores from disk or retargets after a
  session is closed and reopened. No associated session returns `None`; an
  opening or retiring session is an error. Do not wait for session publication
  from inside activation.
- `create` and `open` return owning attachments. Retain one when the plugin
  deliberately owns the conversation. Opening a saved session restores its
  messages/configuration but does not restart interrupted work.

Both constructors expose the same Session methods. A retained ambient handle,
subscription, or implicit tool snapshot is not another owning attachment.

Use `catalog()` for provider/model/reasoning choices and `list` for saved
conversations. Sessions expose `snapshot`, `context_snapshot`, `subscribe`,
`prompt`, `configure`, `decide_plan`, `steer`, `answer`, `cancel_request`, and
`cancel_all`. Subscribe before taking a snapshot; on `resync`, read another
snapshot. Request identities/statuses recover terminal state after missed events.

`prompt` returns the accepted request identity before model execution finishes.
Snapshots include visible messages, the latest saved plan and its lifecycle, and pending questions. Provider/model are absent when no model is configured. Such sessions can still run native tools; select a model with `configure` before requesting model work. Configuration reports provider and bare model id separately, while Model Runtime infers through qualified `provider/model` catalog ids: join them when picking an inference model outside `configure`.

`decide_plan(context, plan_id, PlanDecision::Implement)` accepts the current saved
plan and returns its request ID. `SaveAndStop` preserves it for later and starts
no model work. Both select Build mode and require an idle session. Implementation
and completion status follow the actual run, including after reopening. Switching
modes by itself never accepts a plan.

`Delivery::Start` rejects an occupied session; `Delivery::FollowUp` queues behind
its current work. `steer` adds guidance to the active run. Configuration changes
apply to the next prompt. Use the host-assigned user-request ID when answering a
question; an expired answer cannot consume a newer question.

`cancel_request` targets one exact request ID, leaving other queued/active work
alone. Its boolean acknowledges a matched cancellation, not terminal completion;
observe the matching completion/status. `cancel_all` is intentionally broader.
Accepted prompts belong to the session, not the initiating callback. Dropping a
service or callback does not retract an already accepted prompt. A recurring
plugin stops future submissions and explicitly cancels its known outstanding ID;
it must not retry automatically if acceptance succeeded but its receipt was lost.

Dropping a subscription closes only that subscription. Dropping the last session
attachment starts cancellation and cleanup while retaining the saved transcript.
Plugin retirement waits for session cleanup that it starts. Other frontend or
plugin attachments keep their conversation alive. Use `agent_runtime` for scoped
delegation within a conversation and `session_control` for owning conversations.

### Choose context explicitly

`context_snapshot` returns a bounded selection from the active branch's compacted
model conversation, not the whole visible transcript. The plugin supplies both
`max_messages` (for example, 5) and `max_bytes`; zero requests no messages. Host
limits are 4096 messages and 4 MiB. Selection happens before messages are cloned
and returned to the plugin. Internal storage may still read the persisted branch.

Both limits are strict. Tool-calling assistants and their results form an
indivisible group; an exchange crossing the requested boundary is omitted rather
than expanding past the requested count. Incomplete/malformed exchanges and
orphaned results are excluded. Selection stops at the first older group that does
not fit, rather than filling with less recent content. The result reports its
source revision, omitted/incomplete message counts, and bytes. Bytes mean the sum
of individually JSON-encoded native message sizes—not token count or WIT wire
size. Reading context never appends messages, compresses the live history, or
consumes pending agent guidance.

Messages use the same `agent_types` as inference and observations. Context is not
the main agent's execution contract: the plugin supplies independent instructions
and decides what to send to the model. `model::user_message`, `model::text_request`,
and `model::collect_text` remove constructor/stream boilerplate without another
inference runtime. Text requests enable no tools or inherited provider
continuation. Collection enforces a caller-supplied output byte limit and drains
completion, preserving usage and the distinction between EndTurn and MaxTokens.

The [BTW](https://github.com/wasimysaid/mimir-plugins/blob/main/plugins/btw/README.md) and
[Loop](https://github.com/wasimysaid/mimir-plugins/blob/main/plugins/loop/README.md)
packages demonstrate these primitives. Side answers live in private plugin state
and existing views, not model history. Repetition uses a retained service, WASI
clock, and the existing prompt queue—there is no separate scheduler. Long work
belongs in services, not ordered observation callbacks.

### Transient MCP servers

After either `create` or `open`, call `session.attach_mcp(context, servers).await?`.
It returns an independent `McpAttachment`: retain it while the tools are needed.
The grant also retains the session. `grant.close().await?` removes only its servers
and waits for cleanup; repeated closes return the same result. Drop starts the
same cleanup, and plugin retirement waits for it. Cancelling a close wait does
not cancel cleanup. Close before releasing your last `Session` when deterministic
shutdown is needed.


A snapshot's `skills` are the effective catalog for that exact session and
workspace. Each descriptor contains `name`, `description`, optional `path`, and
`bundled`; listing descriptors does not load lazy bodies. To activate a skill,
include a `SkillSelection` in `Input.skills` with the same effective `name` and
optional `path`, its `visible_text`, and an optional half-open UTF-8 byte
`text_range`. Typed selections use the request's pinned catalog; plain `$name`
text does not activate anything, and stale identities are reported by the normal
agent skill-resolution path.

`McpServer { name, transport }` supports `McpTransport::Stdio(McpStdio { command,
args, env })`, `Http(McpRemote { url, headers })`, and `Sse(McpRemote { url, headers })`.
Environment and header fields are `(String, String)` pairs. Stdio commands must
be existing absolute executable paths; remote URLs must be HTTP(S) without
userinfo. The existing session MCP validation limits apply (16 declarations per
call, 128 arguments/fields, 16 KiB per field).

All connections initialize before any declaration is published. Duplicate names,
configured-server names, and names owned by other grants conflict even for
identical declarations. Failure preserves the previous capabilities. Closing one
grant does not reconnect other owners or reload settings. Tools refresh at the
next prompt boundary; release can cancel an in-flight MCP request. Declarations
and credentials are transient: never saved to settings/transcripts or returned
in session snapshots. Attachment diagnostics omit URLs, headers and peer errors.

```rust,ignore
use mimir_plugin_sdk::raw::session_control::{McpRemote, McpServer, McpTransport};
let grant = session.attach_mcp(context, vec![McpServer {
    name: "client_tools".into(),
    transport: McpTransport::Http(McpRemote {
        url: endpoint,
        headers: vec![("Authorization".into(), authorization)],
    }),
}]).await?;
// Store grant with your connection's owned session state.
grant.close().await?;
```


The [remote example](https://github.com/wasimysaid/mimir-plugins/tree/main/tools/plugin-live/remote)
uses these resources with ordinary Cargo dependencies and native WASI P3 sockets
to implement a small localhost web UI.

Use WASI 0.3 through `wasip3 = "0.8"` for asynchronous filesystem, HTTP, sockets,
and clocks. Guest stdout and stderr are attributed diagnostics; guest stdin does
not consume frontend input. The SDK initializes Rust's working directory to the
activation workspace, so ordinary crate filesystem operations accept relative paths.

WASI filesystem paths and native host paths are distinct on Windows. Relative
`std::fs` operations work in the activation workspace on every platform. For an
absolute path received from a session, command argument, or native environment
variable, use `raw::host_paths::to_guest(&path)` before accessing it with Rust or
WASI. Use `raw::host_paths::to_host(&path)` before passing an absolute guest path
back to a session or subprocess API. Both conversions work for new files too;
neither canonicalizes symlinks or requires the target to exist.

On Unix the paths are identical. On Windows, accessible drive roots appear as
`/C:/`, `/D:/`, etc.; an activation on a UNC workspace also mounts that share at
`/UNC/server/share/`. Native Windows verbatim paths are accepted. Conversion fails
for an unmounted root. Environment values and subprocess arguments remain native;
the host does not silently rewrite strings inside plugin configuration.

## Compatibility

Mimir checks the component's actual imported interfaces and exported callbacks,
including their transitive value and resource types. It does not compare your
plugin version or SDK version with the host version. Each capability has its
own WIT package version; only lifecycle activation is mandatory, and unused
callback domains are not required.

Within a supported capability major, Wasmtime resolves compatible interface
names and checks the actual function/resource signatures before initialization.
An unrelated TUI change does not require rebuilding a commands-only plugin.
A changed shared type that your component actually consumes can require a
rebuild: dependency isolation is not a promise that every API change is safe.
`mimir plugin check <directory>` explains missing or incompatible contracts
without activating the plugin. Service availability still depends on the
activation's frontend and lifetime.


Current authoring contract lines are:

- 2.0: `mimir:plugin-core`, `mimir:agent`, `mimir:agents`,
  `mimir:host`, `mimir:mcp`, `mimir:model`, `mimir:model-provider`,
  `mimir:observations`, `mimir:prompt`, `mimir:services`, `mimir:sessions`,
  `mimir:tools`;
- 3.0: `mimir:commands`, `mimir:tool-catalog`, and `mimir:tui`;
- unchanged 1.0 packages: `mimir:input`, `mimir:json`, `mimir:presentation`,
  `mimir:state`, and `mimir:usage`.

Plugin Core 2.0 removes guest-requested revision and defines the `CallContext`
resource used by callback/capability signatures. Those dependent packages take
an honest major because Component Model resource identity is nominal. Commands
3.0 requires an explicit invocation availability policy on every descriptor;
its handler and registration resources move to that exact contract generation.
TUI 3.0 records the resulting nominal registration change in composer shortcuts
instead of mutating the 2.0 composer ABI. Tool Catalog 3.0 borrows the context and carries
Agent 2.0 callback resources. Tool Invocation 2.0 adds call-bound transient
progress/output reporting. Rebuild current plugins; no compatibility adapters
are retained.

For host maintainers:

- Keep compatible additions in the existing capability line. Never mutate a
  released signature in place; record/variant changes, including added optional
  fields, are not assumed ABI-compatible.
- Version a breaking capability or behavioral change deliberately. Structural
  checks cannot establish cancellation, ownership, ordering or other semantics;
  retain behavioral regressions alongside WIT SemVer checks.
- Test old compiled guests without rebuilding them. Current-fixture regeneration
  is not proof of compatibility with independently maintained plugins.
- Keep common invocation authority small and dependency declarations derived
  from the artifact. Do not add a second manifest-level dependency solver.

This follows the Context/effect/coeffect model in
[the paper](https://arxiv.org/pdf/2608.25512v1), particularly §6.6's distinction
between nominal dependency keys and structural compatibility. It does not
replace owned resource cleanup or reactive service availability.

SDK 0.5 introduces the separated contracts. Components using the former global
ABI need one rebuild; the old global contract is removed, not adapted. This
does not change stored session formats or ACP wire versions.

## Interactive terminal UI

Implement `Tui` and export it with `mimir_plugin_sdk::export!(YourPlugin, commands, tui)`.
`raw::tui_broker` supplies typed surfaces and controls; Mimir owns their layout,
editing, navigation, scrolling, and rendering. Commands and services can create
surfaces after activation, then refresh them atomically through retained handles.

A view chooses `ViewExtent::Content` (the chat area) or `ViewExtent::Terminal`.
Native questions and review decisions temporarily take priority. Escape closes
an overlay before its view, restoring the native view and composer draft.
`Scene.header` and `Scene.footer` stay pinned around its scrollable `blocks`.
Tabs, text fields, selectable lists, actions, and progress are ordinary blocks;
the plugin publishes the selected tab's body without a nested layout language.

Give controls and list items stable IDs. Input arrives as
`InputEvent::Control(ControlEvent::{Change, Selection, Submit, Activate})` through
the registered handler. Publish changed application values with `refresh`; the
host retains cursor, focus, and scroll for matching IDs. Refresh keeps the same
surface handles. Use `present(handle)` to show a view or reopen an overlay. To focus a specific
control, pass `FocusTarget::Control(id)` to `focus`; `FocusTarget::Handler`
addresses a raw callback. Callback declarations
control whether their controls are enabled and focusable. Raw input remains
available for callback lines and surface interactions.

`Surface::Replacement` replaces an entire native region: header, composer status,
footer, work status, or subagents. `Surface::Hidden(HostRegion::Header)`, for
example, removes the header without supplying a scene. `Block::AlignedRow` keeps
left and right content separated. The first live plugin in contribution order
wins each region; dropping its handle reveals the next replacement or native UI.

Keep long operations in an existing retained service and refresh progress from
that service. Closing a view does not stop the service; offer an explicit cancel
action when appropriate. The [catalog example](https://github.com/wasimysaid/mimir-plugins/tree/main/tools/plugin-live/catalog)
shows search, settings, bar replacement, and a cancellable WASI P3 HTTP download.

### Native composer actions

`raw::composer::snapshot` returns bounded text/cursor state with a session and
revision token. Apply edits with that exact token; stale or structured-content
conflicts are rejected and edits never submit. Shortcuts bind to a retained
Human Command registration. Completion providers return bounded candidates
whose edits carry the request's token; export them with `completions`. Native
commands, modal input, and the existing suggestion UI keep priority. See the
[composer example](https://github.com/wasimysaid/mimir-plugins/blob/main/tools/plugin-live/composer/README.md).


TUI contracts evolve independently of unrelated plugin capabilities.

## Build and install

The current Rust distribution supplies standard-library support for
`wasm32-wasip2`. P3 bindings on this target produce a component directly. Mimir
links WASI 0.3 and the standard library's WASI 0.2 imports.

```sh
rustup target add wasm32-wasip2
cargo build --target wasm32-wasip2 --release
mkdir -p dist
cp mimir-plugin.toml dist/
cp target/wasm32-wasip2/release/mimir_counter.wasm dist/plugin.wasm
mimir plugin install dist
```

The installer preflights the component before replacing an installed package.
Updates preserve configuration and enablement; reinstalling a local directory
is the development update loop. Installation alone does not mutate running
activations. Run `/plugins reload` while idle to rescan and reconcile the runtime
root and invoking session root. Preparation failure preserves the old mount;
after successful retirement, replacement activation failure remains visible as
the new failed outcome rather than rolling back. Unchanged mounts and unrelated
sessions remain live. Installed plugins are enabled by default.
Use ordinary Mimir settings to disable one or supply its configuration:

```json
{"plugins":{"example.counter":{"enabled":false}}}
```

Start a session and call `/counter`. Keep package assets alongside
`mimir-plugin.toml`; build output and source need not be installed. Change the
example's package ID, crate name, and artifact filename for your plugin.

### Install and maintain a package

```sh
mimir plugin check ./dist
mimir plugin install ./dist
mimir plugin list
mimir plugin remove example.counter
```

Checking and listing do not activate guests or require model credentials.
Removal leaves private plugin state and user settings alone. Installing again
is the explicit update operation; startup does not fetch packages or updates.

To distribute a release, archive the package directory's contents as `.tgz`.
Users can install its HTTPS release URL, optionally verifying a supplied SHA-256:

```sh
mimir plugin install https://example.org/releases/counter.tgz --sha256 <digest>
```

npm is another **transport for the same prebuilt package**, not a JavaScript
plugin runtime. Put a normal `package.json` alongside the manifest and artifact:

```json
{
  "name": "@example/mimir-counter",
  "version": "0.1.0",
  "files": ["mimir-plugin.toml", "plugin.wasm", "LICENSE"],
  "license": "MIT"
}
```

Use the same version in `package.json` and `mimir-plugin.toml`. Build before
publishing; include your license and any required ordinary assets. `npm pack`
lets the author inspect the archive before using the normal npm publishing
workflow. Mimir does not run package scripts, resolve npm dependencies, or build
source. Users do not need Node or npm:

```sh
mimir plugin install npm:@example/mimir-counter@0.1.0
```

An omitted npm version resolves `latest` once; exact versions remain explicit.
Version ranges are not supported. The installed source information is useful
for inspection, not a second dependency manifest or a publisher trust system.
Pi's `.ts`/`.js` extensions cannot be installed as Mimir components unchanged.


The template uses the SDK's release version, not a checkout-relative dependency.
For unreleased SDK development, explicitly override that dependency with the
SDK checkout or an extracted `cargo package` archive. The package includes its
WIT dependencies and binding generator; building a plugin never requires
building Mimir itself.

### Other repositories and languages

Plugins can live in independent repositories. Distribute the compiled component
and its manifest, not a checkout that the installer must build. npm and release
archives are distribution channels, not language runtimes or ABI definitions.

Rust is the supported authoring path. Another language may generate bindings
from the same WIT, but its toolchain must support the exact Component Model
features used here: async callbacks, owned/borrowed resources, and native
streams/futures. Compiling ordinary Wasm is not enough. Mimir does not load
arbitrary Pi/JavaScript packages or add a separate runtime for each language.
A language should be advertised as supported only after a real component passes
activation, callback, cancellation and teardown tests against this contract.
