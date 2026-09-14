# Ponytail for Mimir

A small Rust Wasm Component inspired by
[DietrichGebert/ponytail](https://github.com/DietrichGebert/ponytail/tree/974d940a1c5344210874150b98ff0d2c861fab6a).
Inspected upstream revision: `974d940a1c5344210874150b98ff0d2c861fab6a`
(`README.md`, `pi-extension/index.js`, `hooks/ponytail-instructions.js` and
`skills/ponytail/SKILL.md`). The guidance is an abbreviated adaptation; the
upstream MIT notice is in `LICENSE`.

The default is **full**. TUI and ACP human commands are:

- `/full`: enable minimal-code guidance.
- `/off`: withdraw only Ponytail's guidance.
- `/status`: report the current mode.

If another command claims one of these names, use its qualified form, for
example `/dev.mimir.ponytail:status`.

The selected mode lasts for the session, including dependency-driven
reactivation; a new session starts in full mode. One host-attributed stable
prompt section is retained while enabled. Repeating `full` does not append more
guidance. `off` withdraws that exact generation and leaves other plugins' prompt
sections intact. This measures prompt contribution, not promised model output
size. Headless runs receive the same default guidance; the CLI's single prompt
does not provide an interactive command session.

Required Services are Prompt and Context Registry, Human Command Registry, and
Plugin State. Executable imports declare them; there is no second manifest
dependency list. No TUI, network, external executable or other plugin is needed.
Upstream's other levels, aliases, adapter hooks, status decoration and persistent
global defaults are intentionally omitted.

## Build and install

Requires Rust with `wasm32-wasip2` and `wasm-tools` (tested with 1.258.0).
Install missing tools with `rustup target add wasm32-wasip2` and
`cargo install wasm-tools --version 1.258.0 --locked`.

Build Mimir first (`cargo build --locked --bin mimir`), then run these commands
from the repository root. The package is a separate Cargo workspace
with its own lockfile and a dependency on `mimir-plugin-sdk`. It links no
internal Mimir Rust crate.

```sh
CARGO_TARGET_DIR=target/plugin-stabilization/ponytail/build cargo build --locked \
  --manifest-path plugins/ponytail/Cargo.toml \
  --target wasm32-wasip2 --release
mkdir -p target/plugin-stabilization/ponytail/package/dev.mimir.ponytail
cp target/plugin-stabilization/ponytail/build/wasm32-wasip2/release/mimir_ponytail.wasm target/plugin-stabilization/ponytail/package/dev.mimir.ponytail/plugin.wasm
cp plugins/ponytail/mimir-plugin.toml plugins/ponytail/LICENSE \
  target/plugin-stabilization/ponytail/package/dev.mimir.ponytail/
wasm-tools validate target/plugin-stabilization/ponytail/package/dev.mimir.ponytail/plugin.wasm
```

Install the resulting `dev.mimir.ponytail` directory into Mimir's ordinary global
catalog at `<agent-directory>/plugins/dev.mimir.ponytail` and open a fresh
session. The default agent directory is `~/.mimir/agent`; isolated test sessions
should use their existing isolated agent directory. Manual package placement is
the current install path. Do not rebuild Mimir after installing the package.

For a quick composition check, run `status`, repeat `full`, then `off` between
dependent model turns with memory also installed. Inspect effective request
prompts: `Ponytail minimal-code guidance (full)` occurs once while enabled and
zero times after `off`; the memory section remains. Re-enable `full`, then
verify a fresh session also starts full. Live carrier/frontend verification is
recorded in the repository's shared stabilization evidence, not implied by a
successful build.
