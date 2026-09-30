# Remote UI SDK example

Before building, complete the [packaged SDK setup](../../../README.md#packaged-sdk-setup).

This is a small localhost web UI plugin, not a built-in Mimir server. It uses
ordinary Cargo dependencies (`serde`, `futures`, and `httparse`), WASI P3 sockets,
and the SDK's session resources. It creates and reopens conversations in selected
folders, changes model/reasoning/mode, streams events, queues follow-ups, steers
active work, answers questions, and cancels work. Saved plans offer the same
Implement and Save and stop decisions as the TUI. On narrow screens, Workspace
opens the folder, thread, and model controls without displacing the composer.

```sh
cargo build --locked --manifest-path tools/plugin-live/remote/Cargo.toml --target wasm32-wasip2 --release
mkdir -p tools/plugin-live/remote/dist
cp tools/plugin-live/remote/mimir-plugin.toml tools/plugin-live/remote/dist/
cp tools/plugin-live/remote/target/wasm32-wasip2/release/mimir_remote_example.wasm tools/plugin-live/remote/dist/plugin.wasm
mimir plugin install tools/plugin-live/remote/dist
```

Call `/remote` and open the printed localhost URL. Add `?cwd=/path/to/project`
to preselect a test folder. `/remote stop` stops the server and releases its
sessions. The server also stops when its plugin activation retires. Headless
runs remain alive while the service runs and stop cleanly on Ctrl+C.

The browser talks directly to the plugin over JSON and server-sent events. SDK
data records serialize with Serde; the example defines no duplicate session or
event types. Session resources retain conversation ownership across requests.
Dropping an event stream closes that subscription without cancelling a retained
session. Releasing the last session attachment stops its work and retains its
saved transcript.

The HTTP parser handles the browser's HTTP/1.1 requests with a content length.
This example intentionally has no web framework or external server process.

This example uses `lifetime = "runtime"`: the server and its owned session resources remain alive when the invoking frontend switches conversations. Commands receive the invoking session identity in their context; background services retain explicit session resources.
