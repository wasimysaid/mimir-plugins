# Unsloth Runner

A personal Mimir plugin that launches the Unsloth helper scripts from
`~/code/scripts` as agent tools, so the coding agent can start GitHub Actions
staging CI, Kaggle/Colab notebook GPU runs, or any other checked-in helper
without you running the commands by hand.

## Tools

- **unsloth_run** — one tool with three routes:
  - `github`: `staging_ci.py` — `action`: `stage` | `cross-platform` | `runs` | `close` |
    `plan` | `load`. `stage` takes `pr` plus optional `staging`, `topic`, and `dry_run`;
    `cross-platform` takes `pr`, optional `staging`/`topic`, Playwright/dependency options,
    `dry_run`, and `oses` (runner labels, e.g. `["ubuntu-24.04-arm", "macos-26"]`).
    `runs`/`close` take `pr` and repeat the same `staging`/`topic` the stage run used;
    `plan` takes `prs` and optional `staging`; `load` is always read-only and only needs optional
    `staging`. All GitHub actions accept `repo` (e.g. `unslothai/unsloth_zoo`). Irrelevant
    provider-filled defaults are ignored rather than forwarded.
  - `notebook`: `notebook_cloud_run.py` — `backend` (`kaggle` default | `colab`), `gpu`,
    `notebooks`, `max_steps`, `grpo_max_steps`, timeouts, `outdir`, session flags, `env`,
    `dry_run`, `check_auth`, `list_gpus`. Empty strings and zero step caps/timeouts are treated as
    "not provided". Colab-only `session`/`reuse_session`/`keep_session` leave a billable VM alive
    until `colab stop -s <name>`; set them only when the user explicitly asks for persistence.
    Without them every Colab run tears its VM down; Kaggle ignores those fields and has no billing.

    Prepared notebooks discard author-saved outputs before execution, so old losses cannot be
    reported as fresh evidence. Treat `report.json` as authoritative: `TIMEOUT` and `NO_RESULT`
    are infrastructure outcomes, not notebook failures, and losses only come from the current run.
  - `script`: run any helper under the scripts root: `path` (relative, no `..`) + `args`.
  - `background` defaults to `true`: the call returns a job id immediately and the child keeps
    running through a retained plugin service. `background: false` runs in the tool call and
    streams output inline — prefer it for quick read-only calls (`runs`, `load`, `dry_run`,
    `check_auth`, `list_gpus`).
- **unsloth_job** — `{action: list | status | wait | cancel, id?, timeout?}` for background jobs.
  Status includes output tails, discovered GitHub/Kaggle links, and the notebook `report.json`
  when `outdir` was given. `wait` blocks up to `timeout` seconds (default 900, cap 3600);
  `cancel` stops a running child, or a queued job before its service launches it.

  Because `wait` blocks, finish and follow up a quick staging job before waiting on a long GPU job;
  use `status` for non-blocking checks.
- **/unsloth-jobs** — human shortcut for the job list.

## Completion and remote evidence contract

- `helper completed (exit 0)` means **only the local helper exited successfully**.
  Queued jobs, `wait` completion, staging dispatch and a successful `runs` query
  do not establish that remote CI passed.
- Every launch/status/wait result carries `remote_evidence` and `next_action` before
  output tails. `preflight_only` covers auth checks, GPU listing, planning/load and
  supported dry runs; `cleanup_only` covers GitHub close; `unverified` covers live
  work and arbitrary scripts. These are evidence boundaries, not backend states.
  The plugin does not automatically certify a remote pass or failure.
- After `stage`/`cross-platform`, use the returned `runs` request (same PR, source
  repo, staging repo and topic), then collect exact run IDs/URLs, tested revision,
  terminal conclusions and relevant logs/artifacts. During normal validation, do
  not close staging while runs are queued/in_progress or evidence is missing.
  Intentional abandonment for safety, budget, user cancellation or external
  blockers permits cleanup: record the reason and incomplete checks, preserve
  available evidence, cancel active remote work and explicitly verify remote
  cancellation. If verification is blocked, report that limitation and remaining
  active/billable resources; never claim success. Do not wait or spend indefinitely.
  A `runs` helper's
  exit code is not the remote conclusion. This is a tool contract, not a backend
  cleanup lock: the plugin has no authoritative remote-state query/ledger and
  cannot safely infer active runs from local child state.
- Auth/list/dry-run results never substitute for requested live GPU work. Run the
  notebooks without those flags, with a fresh absolute `outdir`; inspect the full
  current-run `report.json`, backend identity, GPU execution, notebook verdicts
  and logs. Reports surfaced from an outdir are explicitly **unverified freshness**:
  a reused directory can contain an old/partial report and large output may omit
  the report preview. No losses or verdicts are inferred from helper exit alone.
- Cancelling a local helper (or a finished helper) does not confirm remote
  cancellation. Inspect and stop remote work separately where required; persistent
  Colab VMs may still bill. No scheduler or automatic backend cancellation is added.


## Install

```sh
mimir plugin install dist   # from this directory
mimir plugin list
```

## Configuration (optional, all keys optional)

```json
{"plugins": {"dev.mimir.unsloth": {"enabled": true, "config": {
  "scripts_root": "/home/ms02/code/scripts/scripts",
  "python": "python3",
  "max_jobs": 32
}}}}
```

No secrets live in configuration: `gh`, Kaggle, Colab and HF credentials are inherited from the
same host environment your manual commands use.

The plugin starts `config.python` directly; a hook matching only the `shell` tool
is **not** applied to plugin processes. To initialize host cache/storage paths,
`python` may name an executable wrapper, e.g.
`"python": "/home/mugi/.mimir/bin/unsloth-python"`. The wrapper should source the
host's storage environment script and then `exec python3 "$@"`, preserving every
helper argument and the exit status. Use an executable file with an appropriate
shebang, not a shell command string. Keep secrets out of the wrapper and plugin
configuration. Notebook `env` forwards helper `--env` options; it does not set the
local helper process environment. No wrapper or shell-hook change is shipped by
this plugin.

## Example agent calls

```json
{"route": "github", "action": "stage", "pr": 6807}
{"route": "github", "action": "cross-platform", "pr": 6870, "playwright": true, "dry_run": true}
{"route": "github", "action": "cross-platform", "pr": 6870,
 "oses": ["ubuntu-24.04-arm", "macos-26"], "dry_run": true}
{"route": "github", "action": "runs", "pr": 6807,
 "staging": "danielhanchen/unsloth-staging-2", "topic": "xplat", "background": false}
{"route": "github", "action": "plan", "prs": ["6807", "6870"]}
{"route": "notebook", "backend": "kaggle", "gpu": "T4x2",
 "notebooks": ["Llama3.1_(8B)-Alpaca.ipynb"], "max_steps": 5, "outdir": "/tmp/nbrun"}
{"route": "script", "path": "pr_ui_diff.py",
 "args": ["--pr", "9101", "--scene", "gguf_picker_rows", "--expect", "4 rows -> 18 rows", "--preflight"]}
```

Prefer `dry_run` for anything expensive or destructive; the helpers' own safety model
(owned staging repos, disposable branches, parsed notebook verdicts) stays authoritative.

## Limits

- Background jobs are session-scoped: after a Mimir restart or plugin reload the job table is
  empty and old child processes cannot be re-attached. Backend state remains queryable through
  `runs` (GitHub) or `kaggle kernels status`; job ids simply reset.
- The generic Actions Playwright smoke is `|| true` and proves nothing about a specific UI
  change; button-level evidence comes from the PR's own `pw_script` or a
  `pr_ui_scenes/` scene through the `script` route (`pr_ui_diff.py`).

## Build

```sh
cargo test
cargo build --locked --target wasm32-wasip2 --release
cp target/wasm32-wasip2/release/mimir_unsloth_runner.wasm dist/plugin.wasm
wasm-tools validate dist/plugin.wasm
mimir plugin check dist
```