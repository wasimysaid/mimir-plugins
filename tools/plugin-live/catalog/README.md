# Interactive catalog SDK example

Before building, complete the [packaged SDK setup](../../../README.md#packaged-sdk-setup).
This TUI consumer now pins SDK **0.6.2** (`mimir:tui@5.0.0`); rebuild its Wasm
component for the matching host. If local Cargo configuration still patches SDK
0.6.0, pass `--config "patch.crates-io.mimir-plugin-sdk.path=\"$SDK_PACKAGE\""`
to the build below, with `SDK_PACKAGE` pointing to the extracted 0.6.2 package.

An ordinary session plugin demonstrating typed tabs, search fields, selectable
lists, actions, progress, pinned headers/footers, and whole-region replacement.
The small catalog contains real project documentation, not a bundled model manager.

```sh
cargo build --locked --manifest-path tools/plugin-live/catalog/Cargo.toml --target wasm32-wasip2 --release
mkdir -p tools/plugin-live/catalog/dist
cp tools/plugin-live/catalog/mimir-plugin.toml tools/plugin-live/catalog/dist/
cp tools/plugin-live/catalog/target/wasm32-wasip2/release/mimir_catalog_example.wasm tools/plugin-live/catalog/dist/plugin.wasm
mimir plugin install tools/plugin-live/catalog/dist
```

`/catalog` opens in the chat area; `/catalog terminal` covers the terminal. Tab
moves between controls, arrows select tabs/items, and Enter activates actions.
Search accepts paste and Unicode. Settings changes the download URL and output
file, and cycles each native region through Native, Replaced, and Hidden. Use
`/catalog content` to see region changes around the view, or Escape to return to
chat. `/catalog close` closes the view and restores all native regions.

Downloads use WASI P3 HTTP streams in a retained SDK service. The default output
is `catalog-download.txt` in the working directory and replaces that file. Progress
refreshes at most ten times per second plus the initial/final updates; idle views
have no timer. Cancel stops the service and leaves the partial file. Closing the
view leaves a download running; progress updates never reactivate it. Reopening
shows the current outcome. Plugin removal/session close stops retained work.

For reliable cancellation and close/reopen checks, set Download URL to a slow
local HTTP endpoint that streams a small file. The downloader accepts direct HTTP
or HTTPS URLs and reports redirects/errors in the view. This exercises real I/O
without adding artificial pauses or a special host download API.
