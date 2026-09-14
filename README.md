# Mimir plugin examples and live tooling

Example Mimir WebAssembly plugins and the live verification tooling that exercises
them. This repository is a snapshot of the plugin packages that previously lived
in the Mimir harness repository; it has no shared history with it.

## Layout

| Path | Contents |
| --- | --- |
| `plugins/` | Ten independently built example plugins, each a locked Cargo workspace with its own `[workspace]`, `mimir-plugin.toml`, `README.md`, `LICENSE` and `Cargo.lock`. |
| `tools/plugin-live/` | Live verification tooling and credential-free ACP evidence scripts, plus six guest crates (`catalog`, `composer`, `native-provider`, `provider-bridge`, `remote`, `services`). |
| `crates/mimir-plugin-sdk/` | Vendored copy of the Mimir plugin SDK (`mimir-plugin-sdk` 0.5.0) and its `template/`. Vendored because the SDK is not published to crates.io. |
| `docs/` | Plugin authoring contracts: `plugin-capabilities.md` (capability cookbook) and `plugin-stabilization.md` (historical stabilization ledger). |

## Independent workspaces

Every package under `plugins/` and `tools/plugin-live/` declares its own
`[workspace]` table. They are **not** members of a shared workspace and must be
built from inside their own directory:

```sh
cd plugins/loop
cargo build --target wasm32-wasip2 --release
```

The vendored SDK is resolved through the relative path dependency
(`../../crates/mimir-plugin-sdk` from `plugins/*`, `../../../crates/mimir-plugin-sdk`
from `tools/plugin-live/*`), so this repository is self-contained: no path
escapes its root.

Guest builds require the `wasm32-wasip2` target:

```sh
rustup target add wasm32-wasip2
```

Validate built components with `wasm-tools validate <component>.wasm`.

## Harness

The Mimir coding harness itself lives at
<https://github.com/wasimysaid/mimir>. Its SDK documentation
(`crates/mimir-plugin-sdk/README.md`) links back into this repository for the
worked examples.
