# Loop: session-live recurring turns

One command schedules a prompt as recurring turns in the live session — each
run is a normal new turn in the same conversation, not a provider-request
retry. It is an ordinary public-SDK plugin: a retained service with a WASI P3
monotonic clock, Session Control admission, a published `loop_control` tool
for the model, and bounded tool-free inference for its judge. No host
scheduler, no special-case command API.

## What you can do

- `/loop [interval] [prompt]` — start one loop (`/proactive` is an alias).
  Intervals accept natural forms: `45m`, `45 minutes`, `every 2 hours`, or a
  trailing clause like `check CI every 30m`. Valid values run `5s` through
  `24h` (short or long unit names for seconds, minutes, hours, and days);
  anything unparseable stays part of the prompt.
- Scheduled turns never interrupt work: they queue through ordinary
  `FollowUp` admission, and missed ticks coalesce instead of stacking a
  backlog — the next due time is the later of submission plus interval and
  completion plus five seconds.
- With no interval the loop is self-paced: after each turn settles it waits
  `delay_seconds` (default 60) and runs again. A loop turn can choose its own
  next delay with `loop_control`, so a self-paced loop can wait longer while
  things are quiet or come back sooner when its work is nearly done.
- The loop can stop itself. Any scheduled turn may call `loop_control` with
  `stop` — the built-in maintenance prompt does exactly that once nothing
  needs attention — and the loop stops after that turn settles. A
  self-stopped (or judge-satisfied, or cancelled) run retires immediately, so
  a new loop can start without `/loop stop`; `/loop status` reports why it
  stopped.
- `/loop 5m --until deployment is healthy -- check the deploy` — after each
  successful iteration, one independent tool-free judge compares the
  condition against that exact iteration's output. `met` stops the loop by
  itself; `not_met` schedules the next iteration. Every `--until` submission
  includes the condition as an acceptance line, so the agent works toward it;
  judge verdicts never enter session history. With `verify_turn` enabled in
  configuration, one extra tool-backed verification turn runs first and the
  judge classifies its independently gathered output.
- Ordinary loops repeat until stopped — by you, by `loop_control`, or by the
  judge. The removed `--forever` flag now returns a clear error instead of
  selecting a mode.
- `/loop` or `/loop 5m` with no prompt reads workspace-root `loop.md` once;
  if absent it uses a built-in maintenance prompt that continues unfinished
  conversation work first, then bounded verification or cleanup — never new
  initiatives. Prompts, explicit conditions, and `loop.md` are each limited
  to 8192 UTF-8 bytes.
- `/loop status` — condition, latest verdict/reason, completed count, pace
  (fixed interval or self-paced), consecutive iteration and judge failures,
  phase, and next due time.
- `/loop stop` — stops admission and cancels only the loop's own outstanding
  request (never `cancel_all`). Safe to repeat; required before starting a
  replacement while a loop is still running, including after a
  saved-session reopen.

The command declares `availability = any`, so frontends offer and invoke it
while session work is active. Iterations become part of the main conversation
and can use normal session tools; the judge is separate, tool-free, and does
not enter session history. Transient provider stream failures are retried
transparently by the host at the request layer — `/loop` only observes the
resulting conversation state on its next scheduled turn.

## The loop_control tool

The plugin publishes one read-only, session-scoped tool the model can call
during its own loop turns:

- `{"stop": true}` — stop the loop once the current turn settles.
- `{"delay_minutes": 30}` — self-paced loops only: run the next turn in about
  30 minutes instead of the configured fallback. Fixed-interval loops ignore
  it and say so.

Effects settle with the calling turn, so a stop request never cuts a turn
short and never fights the `/loop stop` handshake. One call per turn is
enough; the tool reports no-ops instead of duplicating effects.

## What you can configure

Settings live under `plugins` in `~/.mimir/agent/settings.json` (global) or
`<project>/.mimir/settings.json` (project deep-merges over global):

```json
{"plugins": {"dev.mimir.loop": {
  "enabled": true,
  "config": {
    "delay_seconds": 60,
    "failure_delay_seconds": 30,
    "max_failures": 3,
    "max_judge_failures": 3,
    "judge_model": null,
    "judge_reasoning": null,
    "verify_turn": false
  }
}}}
```

- `delay_seconds` (5–86400): fallback delay between self-paced turns when no
  interval was given and the loop turn did not pick its own.
- `failure_delay_seconds` (5–86400): delay before resuming after provider/API
  failures.
- `max_failures` (1–100): consecutive provider failures to ride through
  before stopping; a successful iteration resets the streak. Verification
  failures share this budget.
- `max_judge_failures` (1–100): consecutive judge errors (unavailable model,
  malformed verdict, oversized output) before stopping with a diagnostic.
- `judge_model`: optional Model Runtime catalog id (`provider/model`);
  defaults to the live session's provider and model joined into that
  qualified form.
- `judge_reasoning`: optional Model Runtime reasoning level for the judge
  (`off`, `minimal`, `low`, `medium`, `high`, `x-high`, `max`); defaults to
  `off` so bare-word verdicts stay reliable on thinking models.
- `verify_turn` (default `false`): after each successful iteration, submit one
  extra tool-backed FollowUp turn that independently verifies the acceptance
  criterion with the session's tools; the judge then classifies that turn's
  output instead of the iteration's. Verification failures share the
  `max_failures` budget and cancellation stops the loop.
- The object is strict: unknown fields and out-of-range values are rejected.
  `enabled: false` disables the plugin in either scope.

Install with `mimir plugin install <dir>`; run `/plugins reload` while idle
to pick up installation or settings changes without touching running
activations.

## Behavior and lifetime

- At most one loop per session. Judging correlates only with the loop's exact
  receipt and output; it never judges an unrelated latest message or goal
  result. Lost correlation stops conservatively rather than guessing.
- Cancellation or interruption of an iteration stops the loop immediately.
- The plugin has session lifetime: it cannot keep the conversation live by
  itself, and reopening a saved session does not restart a loop. `/loop stop`
  reconciles retained receipts after a revision before a restart.

## Build and verify

First complete the [packaged SDK setup](../../README.md#packaged-sdk-setup).

From the repository root (`wasm32-wasip2` and `wasm-tools` required):

```sh
export CARGO_TARGET_DIR=target/reference-plugins
cargo test --locked --manifest-path plugins/loop/Cargo.toml
cargo build --locked --manifest-path plugins/loop/Cargo.toml --target wasm32-wasip2 --release
wasm-tools validate "$CARGO_TARGET_DIR/wasm32-wasip2/release/mimir_loop.wasm"
```

Package `plugin.wasm`, `mimir-plugin.toml`, and `LICENSE` as `dev.mimir.loop`.
This is version 0.4.0: `--forever` was removed (ordinary loops repeat until
stopped), natural interval forms were added, the default maintenance prompt
can stop the loop itself, and `delay_seconds` became the self-paced fallback.
