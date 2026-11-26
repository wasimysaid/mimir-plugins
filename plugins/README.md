# Independent Wasm plugins

Each directory has its own locked Cargo workspace, SDK dependency, manifest,
license and build/install instructions. Build the production host first, then
build and install packages without rebuilding it.

Packages: [claude-code](claude-code/README.md), [Loop](loop/README.md),
[/btw](btw/README.md), [Model configuration](model-config/README.md), and [Git workspaces](git-workspace/README.md).
The Unsloth Workbench plugins live in their own repository,
[unsloth-workbench](https://github.com/wasimysaid/unsloth-workbench).

The [Rust SDK](https://github.com/wasimysaid/mimir/blob/main/crates/mimir-plugin-sdk/README.md)
supplies the shared WIT bindings, callback exports, and JSON conversion. Its
template is the starting point for a new plugin. Before building these examples,
follow the [packaged SDK setup](../README.md#packaged-sdk-setup); all examples
consume that same extracted package through an explicit local Cargo override.
The SDK version is not a runtime compatibility gate: imported capability contracts
and callback types are checked independently. See
[compatibility](https://github.com/wasimysaid/mimir/blob/main/crates/mimir-plugin-sdk/README.md#compatibility).


The concise [capability cookbook](../docs/plugin-capabilities.md) maps providers,
live tools, composer actions, profiles, services, observations, state, and
replay to maintained SDK-only examples. These packages compose through host
services; none introduces another scheduler, provider loop, or renderer.

## Temporary composer views

[/btw](btw/README.md) asks an independent side question using the main session's
bounded context and selected model, without appending to its history. It uses the
general `ViewExtent::Composer` surface: compact loading, a scrollable answer in
the same location, and Escape restoration with awaited inference cancellation.
Command argument metadata supplies the native composer's gray `[question]` hint.

## Composable session commands

[Loop](loop/README.md) provides `/loop [interval] [prompt]`, explicit
`--until` and `--forever` modes, `/proactive`, and `/loop stop|status`. A retained
service, WASI monotonic clocks and ordinary receipt-based Session Control
admission compose repetition; there is no host scheduler. It permits one
accepted iteration at a time, correlates each exact receipt with its root output,
and uses one bounded tool-free verdict to self-stop. API failures retry with a
bounded backoff budget; cancellation stops immediately. The command remains
available during active work, and explicit stop cancels only its own receipt.
Omitted intervals use a safe completion-paced delay; omitted prompts use
workspace `loop.md` or plugin maintenance guidance.

Loop uses non-owning `current`, not an owning `open`. Last-owner close stops
session-live work and discards memory; detaching one frontend need not close
the last owner. Saved-session reopen does not restart repetition. See each
package for exact configuration, revision behavior and build commands. Include
its `LICENSE` alongside `mimir-plugin.toml` and `plugin.wasm` when packaging.

## Tool titles and UI ownership

Plugin slash commands use short names such as `/remote` in completion and input.
The host retains the plugin namespace internally; fully qualified commands such
as `/com.example.plugin:remote` also work. Native commands and aliases keep priority.
If plugins share a short name, completion shows their qualified names and typing
the ambiguous short name asks you to choose one. This applies to TUI, ACP and
headless command routing without changing the plugin interface.

Tool Catalog descriptors declare typed presentation, separate from model-visible
names, schemas and permissions. Supply a short human start title and an honest
semantic kind; per-result typed overrides can refine title, kind, summary and
locations. Absent override fields inherit the admitted invocation's values.
A plugin taking over a native name still owns its presentation—ACP and TUI do
not reconstruct headings from that name or arbitrary arguments.

See [the SDK presentation example](https://github.com/wasimysaid/mimir/blob/main/crates/mimir-plugin-sdk/README.md#tool-presentation).
Public rich content is typed and distinct from model content. Keep useful
diagnostics visible and summaries short.

Panels can opt into `fill-height` to share the remaining wide side-column height;
content stays top-aligned and compact scenes remain content-sized. Changes to
this contract affect plugins using the TUI capability, not unrelated commands.

The host owns overlay borders, the `╱` header, padding, theme and responsive
placement. Scene bounds describe content; chrome is added outside it, and input
hit regions use that same content area. Plugins supply semantic blocks, emphasis,
spacers and wide/narrow/tiny scenes, not terminal frames. Compact dialogs drop
decorative header space before sacrificing useful content. Inspection panels
become compact below the transcript on narrow terminals and hide on tiny ones.
Inline permission UI is the existing host approval interaction triggered by a
pre-execution `ask`, not a new permission framework or an arbitrary widget slot.
