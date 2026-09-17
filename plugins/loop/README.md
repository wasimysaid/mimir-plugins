# Loop: session-live repetition

One command repeats a prompt on an interval while the session stays live, and can
judge itself to a stop. It is an ordinary public-SDK plugin — a retained service
with a WASI P3 monotonic clock, Session Control admission, and bounded tool-free
inference — with no host scheduler or special-case command API.

## What you can do

- `/loop [interval] [prompt]` — start one loop (`/proactive` is an alias).
  Omitted interval waits `delay_seconds` (default 60) after each completion;
  explicit intervals run from `5s` through `24h` (`s`/`m`/`h`). The next due
  time is the later of submission plus interval and completion plus five
  seconds; missed ticks coalesce, there is no backlog.
- `/loop 5m --until deployment is healthy -- check the deploy` — after each
  successful iteration, one independent tool-free judge compares the condition
  against that exact iteration's output. `met` stops the loop by itself;
  `not_met` schedules the next iteration. Every `--until` submission includes
  the condition as an acceptance line, so the agent works toward it; judge
  verdicts never enter session history. With `verify_turn` enabled in
  configuration, one extra tool-backed verification turn runs first and the
  judge classifies its independently gathered output.
- `/loop 10m --forever inspect new CI failures` — no judging; repeats until
  `/loop stop`.
- `/loop` or `/loop 5m` with no prompt reads workspace-root `loop.md` once; if
  absent it uses a built-in bounded maintenance prompt. Prompts, explicit
  conditions, and `loop.md` are each limited to 8192 UTF-8 bytes.
- `/loop status` — condition, latest verdict/reason, completed count,
  consecutive iteration and judge failures, phase, and next due time.
- `/loop stop` — stops admission and cancels only the loop's own outstanding
  request (never `cancel_all`). Safe to repeat; required before starting a
  replacement, including after a saved-session reopen.

The command declares `availability = any`, so frontends offer and invoke it
while session work is active. Iterations still queue through ordinary
`FollowUp` admission and never cancel your active work. They become part of the
main conversation and can use normal session tools; the judge is separate,
tool-free, and does not enter session history.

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

- `delay_seconds` / `failure_delay_seconds` (5–86400): idle delay between
  iterations, and delay before resuming after provider/API failures.
- `max_failures` (1–100): consecutive provider failures to ride through before
  stopping; a successful iteration resets the streak.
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

Install with `mimir plugin install <dir>`; run `/plugins reload` while idle to
pick up installation or settings changes without touching running activations.

## Behavior and lifetime

- At most one loop per session. Judging correlates only with the loop's exact
  receipt and output; it never judges an unrelated latest message or goal
  result. Lost correlation stops conservatively rather than guessing.
- Cancellation or interruption of an iteration stops the loop immediately.
- The plugin has session lifetime: it cannot keep the conversation live by
  itself, and reopening a saved session does not restart a loop. `/loop stop`
  reconciles retained receipts after a revision before a restart.

## Build and verify

From the repository root (`wasm32-wasip2` and `wasm-tools` required):

```sh
export CARGO_TARGET_DIR=target/reference-plugins
cargo test --locked --manifest-path plugins/loop/Cargo.toml
cargo build --locked --manifest-path plugins/loop/Cargo.toml --target wasm32-wasip2 --release
wasm-tools validate "$CARGO_TARGET_DIR/wasm32-wasip2/release/mimir_loop.wasm"
```

Package `plugin.wasm`, `mimir-plugin.toml`, and `LICENSE` as `dev.mimir.loop`.