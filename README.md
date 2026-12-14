# Mimir plugin examples and live tooling

Example Mimir WebAssembly plugins and the live verification tooling that exercises
them. This repository is a snapshot of the plugin packages that previously lived
in the Mimir harness repository; it has no shared history with it.

## Layout

| Path | Contents |
| --- | --- |
| `plugins/` | Independently built plugins, each a locked Cargo workspace with its own `[workspace]`, `mimir-plugin.toml`, `README.md`, `LICENSE` and `Cargo.lock`. |
| `tools/plugin-live/` | Live verification tooling and credential-free ACP evidence scripts, plus six guest crates (`catalog`, `composer`, `native-provider`, `provider-bridge`, `remote`, `services`). |
| `target/` (ignored) | Extracted canonical SDK packages and local build/verification artifacts. |
| `docs/` | Plugin authoring contracts: `plugin-capabilities.md` (capability cookbook) and `plugin-stabilization.md` (historical stabilization ledger). |

## Packaged SDK setup

The only editable SDK source is in the [Mimir repository](https://github.com/wasimysaid/mimir/tree/main/crates/mimir-plugin-sdk).
These examples declare an exact SDK version. For unpublished development, use
Cargo's explicit package override to an **extracted `.crate` artifact**, not a
vendored SDK or host implementation dependencies. No crates.io publication is
required. One SDK version can carry different WIT contracts, so package from the
Mimir commit a plugin's README names. Treat the extraction as read-only; make SDK changes in Mimir and package
again.

From this repository's root, package a matching Mimir checkout (Rust, Python 3.11+
and `tar` required):

```sh
MIMIR=/absolute/path/to/mimir
SDK_VERSION=$(python3 -c 'import sys,tomllib; print(tomllib.load(open(sys.argv[1], "rb"))["package"]["version"])' "$MIMIR/crates/mimir-plugin-sdk/Cargo.toml")
cargo package --locked --allow-dirty --manifest-path "$MIMIR/Cargo.toml" \
  -p mimir-plugin-sdk --target-dir "$PWD/target/sdk-package"
SDK_CRATE="$PWD/target/sdk-package/package/mimir-plugin-sdk-$SDK_VERSION.crate"
mkdir -p target/sdk
tar -xzf "$SDK_CRATE" -C target/sdk
SDK_PACKAGE="$PWD/target/sdk/mimir-plugin-sdk-$SDK_VERSION"
```

Alternatively, obtain the same canonical `.crate` artifact from its producer,
extract it, and set `SDK_PACKAGE` to that absolute directory. Its version must
match the dependency in the example's `Cargo.toml`. To share the selection across
these independent workspaces, create the ignored repository-local Cargo config:

```sh
mkdir -p .cargo
# Merge this table instead if you already have local Cargo settings.
printf '[patch.crates-io]\nmimir-plugin-sdk = { path = "%s" }\n' "$SDK_PACKAGE" > .cargo/config.toml
rustup target add wasm32-wasip2
```

Run Cargo from this repository or any of its subdirectories so it discovers that
config. CI or a one-off build can instead pass
`--config "patch.crates-io.mimir-plugin-sdk.path=\"$SDK_PACKAGE\""` directly to Cargo;
there is no implicit sibling-checkout fallback. The checked-in lockfiles work
with this extracted path override. Keep `--locked`: a dependency/SDK version
change requires deliberately updating and reviewing the affected lockfiles.
Registry dependencies must be fetched before using `--offline`.

## Independent workspaces

Every package under `plugins/` and `tools/plugin-live/` declares its own
`[workspace]` table. They are **not** members of a shared workspace. After the
SDK setup above, build and validate a component from the repository root:

```sh
cargo build --locked --manifest-path plugins/loop/Cargo.toml \
  --target wasm32-wasip2 --release
wasm-tools validate plugins/loop/target/wasm32-wasip2/release/mimir_loop.wasm
```

Or run the package README's build commands from its directory. If you set
`CARGO_TARGET_DIR`, validate the corresponding artifact there instead. Install
`wasm-tools` with `cargo install wasm-tools --locked` if needed. Build/install
instructions for a new plugin live in the canonical SDK's
[template](https://github.com/wasimysaid/mimir/tree/main/crates/mimir-plugin-sdk/template).

## Harness

The Mimir coding harness itself lives at
<https://github.com/wasimysaid/mimir>. Its SDK documentation
(`crates/mimir-plugin-sdk/README.md`) links back into this repository for the
worked examples.
