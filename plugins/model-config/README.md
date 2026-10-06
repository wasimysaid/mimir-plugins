# Model configuration

`/model-config` opens a native modal for existing native models. Search by provider,
model ID or display name. Settings edits catalog identity, context and output token
limits, image input, reasoning capability and tool use. Reasoning edits the native
toggle, per-effort mappings and supported request options.

This is a standalone session-lifetime TUI plugin. Mimir owns the renderer, focus,
scrolling, model validation, models.json persistence and native runtime refresh.
The plugin does not call providers or rewrite upstream model IDs.

## Controls

- Search starts focused. Type a substring and press Enter to open the first match.
  Alternatively, Tab to a model row and press Enter.
- The editor starts on the Settings tab. Left/Right on the section tabs switches
  between Settings and Reasoning. Tab/Shift+Tab traverses native fields and actions.
- Text fields contain explicit overrides. Blank settings fields inherit; their
  placeholder displays the effective value. Effort entries follow the full-map
  rules below. Home/End, Backspace/Delete and paste are native.
- Image, Reasoning, Tools and Toggle use Inherit/Yes/No tabs. Left/Right changes them.
- The footer is one native action tab strip. Left/Right selects Save, Cancel or
  Reset. Enter performs the selected action. Selecting a tab alone does not save.
- Ctrl+S or the Save action persists edits and closes the modal. An unchanged Save
  just closes it. Validation and host errors keep the form open.
- Esc or the Cancel action discards the draft without saving.
- Ctrl+R or the Reset action stages removal of editor-owned overrides.
  Save applies Reset. Cancel leaves the stored configuration unchanged.
- Ctrl+B returns to the model list and discards the current draft.

The footer actions remain available while the host scrolls the body on small
terminals. Wide, narrow and tiny scene variants trim decorative spacing and
read-only identity text before sacrificing editable fields.

## Reasoning mappings

Reasoning capability does not imply accepted effort controls. Each canonical
level, `off`, `minimal`, `low`, `medium`, `high`, `xhigh` and `max`, has its own field.

| Field value | Saved value |
| --- | --- |
| Blank or `inherit` | Remove this explicit mapping. |
| `disabled` | JSON null, explicitly unsupported. |
| `high` | Provider string `"high"`. |
| `number:2` | JSON number `2`, not a string. |
| `budget:8192` | `{"budgetTokens":8192}`. |
| `"disabled"` | The literal provider label `"disabled"`, not null. |

The host decides endpoint compatibility. For example, native token budgets require
an Anthropic or Google API encoding. Existing numeric and budget mappings retain
those types. String labels that collide with editor keywords can be JSON-quoted.

Options JSON edits the existing `reasoningOptions` array. For common endpoints,
use `[{"type":"effort","values":["low","medium","high"]}]`,
`[{"type":"toggle"}]` or
`[{"type":"budget_tokens","min":1024,"max":32768}]`.
Toggle modifies that same array and preserves its other entries and the effective
effort map. The host exposes the resolved effort/budget map separately from these
options. Explicit Options JSON replacement remains a whole-control edit. `[]` can
clear inherited controls; blank removes the local options override. A local
`thinkingLevelMap`, if present, still takes precedence over options.

The first effort edit, or a Toggle edit without a local map, snapshots the full
effective `thinkingLevelMap` into the local configuration. This preserves untouched
supported efforts and numeric/budget types because the host treats an explicit map
as a full replacement. Those snapshot values become explicit overrides, not live
metadata inheritance. Later edits patch only the changed entries and preserve
existing local siblings. Blank removes a local entry; an omitted level in a remaining
explicit map is unsupported, not inherited per level. Reset removes the entire
local map and options to restore inherited effort controls.

## Persistence

Touched fields are sent to `mimir:model-configuration@1.0.0`, with the initial map
snapshot described above when needed. Omitted fields stay unchanged. Null is a
literal value, not deletion. Removing a local override uses JSON pointers such as
`/limit/context` or `/thinkingLevelMap/high`.

With an existing local map, changing only context and a numeric effort sends
`{"limit":{"context":128000},"thinkingLevelMap":{"high":2}}` with no removals.
Without a local map, the patch also includes the untouched effective map entries.
Changing only output to Inherit sends `{}` with `remove = ["/limit/output"]`.
Image changes preserve the other input modalities. Reset owns `catalogModel`,
`limit.context`, `limit.output`, `input`, `reasoning`, `toolCall`,
`reasoningOptions` and `thinkingLevelMap`. It preserves `name`, `api`, `apiModel`,
headers, body parameters and unrelated provider settings.

## Build and install

Requires a host and SDK package exposing `mimir:model-configuration@1.0.0` and
`mimir:tui@8.0.0`. Use the exact SDK 0.14.0 package containing that interface.
An older 0.14.0 development artifact without it is insufficient.

From the external plugin repository root, follow the
[packaged SDK setup](../../README.md#packaged-sdk-setup) and set `SDK_PACKAGE` to
its extracted, read-only directory. Do not point Cargo at an SDK source checkout.

```sh
SDK_PACKAGE="$PWD/target/sdk/mimir-plugin-sdk-0.14.0"
rustup target add wasm32-wasip2
cargo test --locked --manifest-path plugins/model-config/Cargo.toml \
  --config "patch.crates-io.mimir-plugin-sdk.path=\"$SDK_PACKAGE\""
cargo build --locked --manifest-path plugins/model-config/Cargo.toml \
  --target wasm32-wasip2 --release \
  --config "patch.crates-io.mimir-plugin-sdk.path=\"$SDK_PACKAGE\""
wasm-tools validate plugins/model-config/target/wasm32-wasip2/release/mimir_model_config.wasm
cp plugins/model-config/target/wasm32-wasip2/release/mimir_model_config.wasm plugins/model-config/plugin.wasm
mimir plugin install plugins/model-config
```

Share `mimir-plugin.toml`, `plugin.wasm` and `LICENSE` together in one directory.
The recipient installs that directory with `mimir plugin install /path/to/model-config`
and opens `/model-config` in the TUI. No SDK or Rust toolchain is needed to install
the built plugin. If `CARGO_TARGET_DIR` is set, use its artifact path instead.

## Verification

Pure Rust tests cover sparse Save, unchanged Save, cancelled drafts, staged Reset,
reverted edits, image modality preservation, numeric/budget/null mappings, independent
reasoning capability, option/toggle composition and invalid input rejection.

```sh
cargo fmt --manifest-path plugins/model-config/Cargo.toml -- --check
cargo clippy --locked --manifest-path plugins/model-config/Cargo.toml --all-targets \
  --config "patch.crates-io.mimir-plugin-sdk.path=\"$SDK_PACKAGE\"" -- -W clippy::pedantic -D warnings
cargo clippy --locked --manifest-path plugins/model-config/Cargo.toml --target wasm32-wasip2 \
  --config "patch.crates-io.mimir-plugin-sdk.path=\"$SDK_PACKAGE\"" -- -W clippy::pedantic -D warnings
```

Installed acceptance should exercise Save, Cancel, Reset then Cancel, Reset then Save,
Reasoning edits, persistence across reopen and host validation errors at 100x30,
80x24 and 40x12. Capture actual terminal screens. Pure draft tests do not prove
installed rendering or runtime configuration propagation.
