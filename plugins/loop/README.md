# Loop: session-live repetition

An ordinary public-SDK plugin composing a retained service, WASI P3 monotonic
clock, bounded tool-free inference, and the existing Session Control queue.
There is no host scheduler or special-case command API.

## Commands and completion

- `/loop [interval] [prompt]` starts one loop and judges the prompt's requested
  condition after every successful iteration. `/proactive` is an alias.
- `/loop 5m --until deployment is healthy -- check the deploy` uses the explicit
  condition verbatim while submitting `check the deploy` as normal session work.
- `/loop 10m --forever inspect new CI failures` disables self-stop and repeats
  until `/loop stop`.
- An omitted interval waits `delay_seconds` (default 60) after completion. With an
  explicit interval, the next due time is the later of submission plus interval
  and completion plus five seconds. Missed ticks coalesce; there is no backlog.
- `/loop` or `/loop 5m` reads workspace-root `loop.md` once. If absent it uses the
  built-in bounded maintenance prompt. Empty, unreadable, non-UTF-8, or oversized
  files are errors.
- `/loop status` reports the condition, latest verdict/reason, completed count,
  consecutive iteration and judge failures, receipt, phase, and next due time.
- `/loop stop` stops admission, waits for racing admission to settle, and uses the
  fresh command context to cancel only the loop's known receipt. It never calls
  `cancel_all`; repeated stop is safe. Use it to retire a stopped run before
  starting a replacement.

Intervals are whole numbers with `s`, `m`, or `h`, from 5s through 24h. Prompts,
explicit conditions, and `loop.md` are each limited to 8192 UTF-8 bytes. Exact
bare `stop` and `status` are controls.

The command declares `availability = any`, so frontends may offer and invoke it
while session work is active. Starting an iteration still uses ordinary
`FollowUp` admission and never cancels active user work.

## Correlation, judging, and failures

There is at most one accepted loop request. The plugin subscribes before
admission and waits for that exact receipt. Root `run-complete` observations and
receipt completions are ordered by Session Control: the host drains observations
before publishing `Completed`. The plugin consumes the latest root output only
at its matching receipt completion and clears candidates on unrelated
completions. It never judges a blindly selected latest assistant message or an
unrelated goal result. If Resync loses a terminal receipt/output boundary, it
stops rather than judging unrelated output or submitting a duplicate.

After a successful iteration, unless `--forever` was selected, one independent
bounded inference receives only the condition and that exact iteration output.
It has no tools and must return exactly `met` or `not_met`. `met` stops admission;
`not_met` schedules the next iteration. An unavailable model, malformed verdict,
oversized output, or inference error safely continues until
`max_judge_failures` consecutive judge failures, then stops with a diagnostic.
`judge_model` optionally selects the judge as a Model Runtime catalog id
(`provider/model`); otherwise the live session provider and model are joined
into that qualified form.

Provider/API failures surfaced after host retries resume after
`failure_delay_seconds`, up to `max_failures` consecutive failures. A successful
iteration resets that streak. Cancellation or interruption stops immediately.
Closed event streams and lost correlation stop conservatively. Stopped state and
errors remain visible through `/loop status` and diagnostics.

Iteration prompts are ordinary session input, become part of the main
conversation, and can use normal session tools. The completion judge is separate,
tool-free, and does not enter session history or grant authority.

## Configuration and lifetime

The strict configuration object accepts:

```json
{
  "delay_seconds": 60,
  "failure_delay_seconds": 30,
  "max_failures": 3,
  "max_judge_failures": 3,
  "judge_model": null
}
```

Delays are 5–86400 seconds. Failure budgets are 1–100. Unknown fields are
rejected.

The manifest uses the default **session** lifetime. A retained service owns the
clock wait/event stream; Session Control comes from non-owning `current`, never
`open`. It cannot keep the conversation live by itself. Saved-session reopen and
plugin revision do not restart a loop.

An accepted receipt is saved in owner-memory before the next await. `/loop stop`
reconciles retained receipts after revision. The admission/stop mutex prevents a
racing stop from missing acceptance and revalidates the exact run before touching
state, so a delayed duplicate stop cannot affect a replacement. No `RefCell`
borrow crosses an await.

## Build and verify

From the repository root (`wasm32-wasip2` and `wasm-tools` required):

```sh
export CARGO_TARGET_DIR=target/reference-plugins
cargo test --locked --manifest-path plugins/loop/Cargo.toml
cargo build --locked --manifest-path plugins/loop/Cargo.toml --target wasm32-wasip2 --release
wasm-tools validate "$CARGO_TARGET_DIR/wasm32-wasip2/release/mimir_loop.wasm"
```

Package `plugin.wasm`, `mimir-plugin.toml`, and `LICENSE` as `dev.mimir.loop`.
Native tests cover parsing, no-overlap, pacing, bounded failure resume, judge
budgets, strict verdicts, and stop/stop/restart lifecycle ordering.
