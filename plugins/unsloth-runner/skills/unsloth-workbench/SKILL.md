---
name: unsloth-workbench
description: Coordinate Unsloth investigations, fixes, live Studio validation, PR delivery and fork-mirror review convergence using durable tasks and isolated resources.
---

# Unsloth workbench

Create one `unsloth_task` per independent objective, with explicit references, requested checks, stopping point and the user's publication authorization. Investigations can run shell commands, launch applications and write reproductions. Opening/updating PRs is authorized when the user requests it; do not ask again for the same action. Investigation alone does not authorize publication. Do not merge, close unrelated PRs, or delete review history without a request.

Start tasks and work independently while their owned conversations run. Inspect results and integrate evidence before reporting a batch complete. The task board is `/unsloth`; `unsloth_task list/inspect` works without the board. A worker already assigned a task must not recursively create workbench tasks for that objective.

Task specs accept optional `provider`, `model` and `reasoning` host catalog IDs.
An explicit provider requires an explicit model; omitted choices inherit the
coordinator's configuration. Validate the selected reasoning level for that model.
Resume preserves the worker's saved configuration. Workers are blocked from
creating, starting or resuming workbench tasks, but may use ordinary Mimir
subagents when delegation is appropriate. The coordinator owns batch phase gates.

## Inside a task

1. Inspect the task. Use `unsloth-pr-review` for development/review, `pr-repro-ci` for execution and CI, and `pr-ui-evidence` plus `playwright-cli` when UI evidence matters. Run the suite's pre-execution safety check before executing contributor code. Check current capabilities; stale statements about unavailable review apps are not authoritative.
2. Pin full commit SHAs through `unsloth_task pin`. For “still needed on main,” fetch the current upstream base and compare it with the change applied to that same base. For the PR's original behavior, compare its recorded base and head. For a new fix, compare unchanged baseline and fixed revision. Record conflicts; do not silently substitute an old head. Use the task's isolated worktree and one mutating owner.
3. Choose a targeted assertion for every requested check. Static review, mocks, generic smoke, screenshots alone and a successful helper exit cannot certify a requested live workload. Missing dependencies are bounded setup work within the authorized resources, not proof of failure or success.
4. Use `unsloth_environment reserve` before starting services or GPU work, then `launch` with an argv array. Each environment owns its port, Studio home, caches and browser profile. B200s support multiple reservations using estimated peak VRAM plus headroom; request exclusive access only for comparative performance measurements. Queue/retry when capacity is occupied. Do not bypass reservations with ad hoc GPU launches. Use the returned environment variables for browser sessions and model processes; never close another session's browser or application.
5. Existing `unsloth_run` accepts `task_id` for CI/notebook association. Collect exact remote run IDs and terminal results; cancelling a helper does not cancel remote compute. Keep long logs and raw media beneath the task's evidence root. Use `unsloth_task evidence` for each check, including full revisions, environment, command/run, assertion outcome and artifact paths. Inspect screenshots yourself; preserve raw captures alongside edited media.
6. For fixes, address the responsible boundary, run focused regressions and relevant checks, and pin the resulting revision again. Keep PR prose and necessary code comments short. Earlier evidence remains historical when the head changes; revalidate affected claims before publishing.

For Studio dependencies, inspect and use the checkout's `./install.sh --local`
before improvising individual package installs. Launch setup through the owned
environment so `UNSLOTH_STUDIO_HOME` and writable caches stay task-scoped; set
`UNSLOTH_SKIP_AUTOSTART=1` and launch Studio separately through the environment
tool. Reuse a compatible existing virtual environment when appropriate. Missing
packages mean setup is incomplete, not that the requested behavior failed.
Preserve the dependency versions required by the tested revision, and do not use
a no-Torch setup to claim GPU validation.

## Delivering PRs

For “fix and open a PR,” use a fresh upstream base, commit only intended files, push a topic branch to the user's fork, and open a ready upstream PR after required validation passes. Use a draft and disclose gaps when requested validation is incomplete. For existing PRs, resolve the head repository/branch from GitHub metadata; never guess a push target, discard dirty changes, or overwrite a concurrently changed head.

Before each remote mutation, record an `unsloth_task publication` receipt with a unique operation key, action, exact target and revision, leaving `url` null. Query remote state before retrying an interrupted operation; reuse matching results. After the operation, update the same receipt with its URL. Use action `open_pr` for delivery, and `converged` only after an actual terminal review result at the recorded head. A receipt documents an authorized operation; it does not grant extra permission.

When convergence is requested, mirror onto the user's fork and request Codex review there. Reproduce genuine findings, fix and push the authorized original branch, synchronize the mirror and retrigger. Use `unsloth_task review_round` before each round; stop at the task's bound (default three). Check current app access before triggering. Follow existing review helpers for exact-head and convergence checks; do not silently replace Codex review with your own. An exhausted bound or external blocker remains incomplete, with the next action recorded.

## Completion and recovery

At a coordinator-owned phase barrier, use `unsloth_task checkpoint` with a concise
`summary` and explicit `next_action`, then return the handoff and end the turn.
The checkpoint records the pinned revisions and current attempt. The task becomes
`waiting` only after the turn and owned local cleanup succeed; it is not completed.
The coordinator inspects the checkpoint and evidence, verifies the batch barrier,
then resumes the same saved conversation with `message` containing the next phase instructions. This message is delivered with the resumed turn, before the worker starts; do not resume and then race a separate steer call. Old checkpoints do not excuse
missing handoffs on later attempts. No periodic model calls are needed while waiting.

Stop owned environments through `unsloth_environment stop`; use task cleanup for all remaining owned local resources. Keep evidence, worktrees and unfinished changes. Explicitly reconcile remote CI/notebook cleanup before finishing. Record any remaining remote resource in the summary.

Call `unsloth_task finish` with the result and limitations. Completion requires every requested check at the current revisions and any required delivery receipt. It is valid to report a defect in an investigation; do not claim a fix succeeded with failing acceptance checks. Pause for essential missing authorization or information, not for previously authorized steps.

After interruption, resume the recorded task. Recheck GitHub heads, publication intents, process identity and resource ownership. A stale heartbeat is not proof that a process stopped; never reclaim a live task or kill a process by an unverified PID.

## Exact tool call shapes

Use the tool schemas and their canonical examples. A schema rejection does not mean
an action is unavailable. Correct the named field; never replace a failed evidence
or checkpoint call with a local JSON file and claim that the task state changed.

- `pin`: `{action:"pin", id, revision, base_revision, comparison:"new_fix"}`; use full SHAs and pin the worktree HEAD. There is no `role` field.
- `evidence`: `{action:"evidence", id, evidence:{check,status,kind,revision,base_revision,environment,command_or_run,observation,artifacts}}`. Keep evidence fields nested. Use absolute paths to nonempty files inside the returned task `evidence_root`.
- `finish`: `{action:"finish", id, summary}`. Include limitations in `summary`, not extra fields. Only finish after all required evidence and delivery gates pass.
- `resume`: `{action:"resume", id, message:"Next phase instructions"}`. Omit message only when continuing the existing phase unchanged. `steer` requires a running owner.
- There is no task `wait` or environment `list`. Use task `list`/`inspect` and environment `inspect` with the task ID. Poll sparingly.
- Environment `reserve` with no `port` reserves no port; supply an explicit available port for a server. Do not assume an automatically assigned port is reserved.
