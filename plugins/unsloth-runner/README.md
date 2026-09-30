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

First complete the [packaged SDK setup](../../README.md#packaged-sdk-setup).

Requires the canonical packaged SDK and Mimir 0.2.23 or later (`mimir:agent@3.0.0`).
Older plugin binaries using `mimir:agent@2.0.0` must be rebuilt.

```sh
cargo test
cargo build --locked --target wasm32-wasip2 --release
cp target/wasm32-wasip2/release/mimir_unsloth_runner.wasm dist/plugin.wasm
wasm-tools validate dist/plugin.wasm
mimir plugin check dist
```
## Workbench tasks

The runner also owns durable Unsloth development tasks. Its bundled
`unsloth-workbench` skill coordinates investigation, implementation, validation,
PR creation and bounded fork-mirror review. A task can stop after an investigation,
a local fix, an upstream PR, or review convergence. Investigations can execute
local code; publication follows the user's recorded request. No additional
approval is introduced for an already authorized push or PR creation.

The native task board is the companion **Unsloth Board** package in
`../unsloth-board`. Install both packages for `/unsloth`; the runner itself has no
TUI dependency and works in headless and ACP sessions. `/unsloth-tasks [id]`
provides a textual view without the companion.

### Tools

- `unsloth_task`: `create {spec}`, `start/resume/inspect/cancel/cleanup/archive {id}`,
  `list`, `steer {id,message}`, `pin {id,revision,base_revision,comparison}`,
  `evidence {id,evidence}`, `publication {id,receipt}`, `review_round {id}`,
  `checkpoint {id,summary,next_action}`, and `finish {id,summary}`. `comparison` is `current_main`, `original_pr`, or
  `new_fix`. Pins use full commit SHAs present in the worktree; the changed side
  must match its HEAD.
- `unsloth_environment`: `prepare {id,reference}`, `reserve {id,name,port?,gpu?,
  peak_mib?,exclusive?}`, `launch {id,name,argv,env?}`, `stop {id,name}`, and
  `inspect {id}`. Use an explicit argv array. The application's port flag must
  match the reservation; `PORT` is also supplied for programs that honor it.
- `unsloth_run` accepts optional `task_id` to associate existing helper jobs.
  Its pre-existing remote-evidence limits still apply.

Example intake (then call `start` with the returned ID):

```json
{
  "action": "create",
  "spec": {
    "objective": "Fix the reported Studio behavior, verify it live, and open a PR",
    "repository": "/home/mugi/unsloth",
    "github_repo": "unslothai/unsloth",
    "references": ["https://github.com/unslothai/unsloth/issues/123"],
    "stop_at": "pull_request",
    "publication": ["User requested a fork branch push and upstream PR creation"],
    "checks": [{"id":"live", "kind":"live_browser", "assertion":"Original scenario fails on baseline and passes with the fix"}],
    "skills": ["unsloth-pr-review", "pr-repro-ci", "pr-ui-evidence", "playwright-cli"]
  }
}
```

The task gets its own saved Mimir conversation and worktree. It inherits the
initiating provider/model/reasoning unless the spec overrides `provider`, `model`
or `reasoning`. A provider override requires an explicit model. Use installed host
catalog IDs; unavailable provider/model pairs and unsupported reasoning are rejected
before claiming a new task. Saved conversations keep their connected configuration
on resume, even if the coordinator has switched models.
Worker conversations cannot create, start or resume workbench tasks; enforcement is
at the tool boundary. Ordinary Mimir subagents remain available. This is a workflow
guard, not a sandbox against an agent executing arbitrary external commands.
Workers run through host Session Control and the normal Mimir agent loop, including
history, compression and provider cache handling. The plugin does not implement
a provider client, rewrite live task state into system prompts or start `/loop`.
Each worker has a separate conversation; cross-worker/provider cache hits are not
guaranteed. Tool-schema changes can cause a one-time prefix cache miss on upgrade.

Three conversations can run concurrently by default; excess tasks remain queued.
Required execution tools and explicitly selected skills are checked before the
worker starts. The task conversation may use normal Mimir subagents.

### State, evidence and recovery

Global Plugin State is the authoritative task/resource ledger. Revision-checked
batch writes coordinate different processes using the same agent directory.
Each task has its own state entry; resources and transaction revisions have a
separate entry. This does not coordinate different OS users or different agent
directories. Large reports, raw media and worktrees live in `workbench_root`.

Checks retain their type, assertion, revision/base, execution environment,
command/run and nonempty local artifact paths beneath the task root. Mocked,
static or old-revision results cannot certify live checks. Earlier evidence is
retained when a check is rerun on another revision. A reproduced defect can
complete an investigation, but not a successful-fix claim. Missing evidence or
required publication receipts produces `needs_attention`.

Publication receipts record intent before remote mutation and the reconciled
URL afterward. The agent uses `gh` and the existing review helpers to perform
remote operations and inspect results; a receipt itself never pushes code or
certifies GitHub state. Review rounds default to three. The coordinator must
inspect evidence before endorsing a result; the plugin validates provenance
fields and files, not the semantic truth of an arbitrary assertion.

Task services belong to the initiating session activation. Closing that owner,
reloading the plugin or exiting Mimir stops its live work; transcripts and
records persist. Explicit `resume` verifies process ownership and reconciles
resources before reopening the conversation. A live owner cannot be stolen.
Controls from another session are queued for its exact current owner. Inspect
status after cancellation: accepting a control is not proof of cleanup.

For phase barriers, `checkpoint` records a bounded summary, next action, pinned
revisions and execution attempt. The worker must then end its turn. Only after
successful turn completion and owned-resource cleanup does the task become
`waiting`; errors still produce `needs_attention`, and interrupted owners remain
interrupted. The board displays `waiting` and the handoff in its activity row.
The coordinator explicitly resumes the same conversation after verifying the
barrier. A previous attempt's checkpoint cannot mask an incomplete resumed turn.
Checkpointing does not satisfy final acceptance or publication requirements.
Waiting adds no keep-alive model requests. Saved conversation continuity preserves
the normal cache-reuse opportunity; provider cache expiry remains outside plugin control.

Owned processes use host-managed process groups with Linux PID/start-time/boot
identity receipts. Shutdown waits for workers and checks that the reserved port
is quiet. Ambiguous surviving groups keep their reservations and an error rather
than being killed by a PID guess. Credentials remain inherited, never placed in
ledger records or environment overrides. `archive` exports `task.json` and
removes only an inactive, resource-free task from the catalog; it preserves the
worktree, transcripts and artifacts. Host state quotas remain bounded; archive
completed tasks to free catalog space.

### B200 capacity and isolation

Several functional workloads can share a B200. Reservations use estimated peak
VRAM plus 10% workload headroom, leaving 4096 MiB device headroom by default.
Already observed task usage is accounted for without double-counting it; unused
reserved peak capacity still counts. GPU UUIDs are persisted, even when intake
uses an index. Actual free memory is checked at reservation and again at launch.
Insufficient capacity returns a retryable queue condition; the worker must wait
or do independent CPU work, not bypass reservations. Exclusive measurements
wait for all existing reservations and externally visible GPU processes, then
run the baseline and change sequentially.

Each environment gets its own Studio home, cache, temporary directory and
browser profile path/session name. The launcher supplies `CUDA_VISIBLE_DEVICES`
(and disables CUDA for CPU-only environments). Browser clients must use the
returned profile/session explicitly. Shared model weights can be reused read-only;
application state remains isolated. Reservations cannot prevent another OS user
or an unrelated program from allocating GPU memory or binding a port; launch
failures remain visible and require recovery.

Additional non-secret plugin configuration:

```json
{"plugins":{"dev.mimir.unsloth":{"config":{
  "workbench_root":"/home/mugi/.mimir/workbench",
  "max_tasks":3,
  "gpu_headroom_mib":4096,
  "gpu_workload_headroom_percent":10
}}}}
```

The native board never owns a second copy of workflow policy. Its actions call
these same tools, and its display refreshes from the task catalog. Closing the
board does not cancel tasks.

### Verification

```sh
cargo test --locked
cargo fmt -- --check
python3 -m unittest discover -s tests -p 'test_*.py' -v
cargo build --locked --target wasm32-wasip2 --release
wasm-tools validate target/wasm32-wasip2/release/mimir_unsloth_runner.wasm
```

`tests/installed_workbench.py MIMIR_BINARY PACKAGE_DIRECTORY [OUTPUT_ROOT] [complete|cancel|parallel|environment|routing|checkpoint]`
starts a credential-free local scripted provider and tests a real installed
plugin with an isolated home/agent directory. It exercises a separate task
conversation, execution, persistent evidence and completion, or cancellation.
This is host/plugin integration evidence, not live Studio/GPU or GitHub evidence.

Opt-in live checks (never part of default tests):

- `tests/live_studio.py STUDIO_PYTHON REPOSITORY OUTPUT_ROOT` starts the existing
  Studio backend with a private home, checks health/frontend, and verifies owned
  cleanup. Requires preinstalled dependencies; does not load a model.
- `tests/live_publication.py OWNER/REPOSITORY OUTPUT_ROOT` requires the
  authenticated user's fork. It creates one disposable draft PR, reconciles its
  exact head, closes it and deletes only its test branch. This tests GitHub
  publication primitives; it does not claim review-app convergence.

### Recovery and phase handoff

Resume accepts an optional `message` delivered with the first resumed worker turn,
before inference. Use it to release a phase barrier or correct a failed call; omit
it only to continue the same phase. Live `steer` remains for already-running work.
The tool descriptions provide canonical strict call examples. Evidence paths must
be absolute, nonempty files inside the returned task evidence root; failures name
the offending path and reason. Local JSON files do not replace tool evidence or
checkpoint records. There is no task `wait` or environment `list` action.
