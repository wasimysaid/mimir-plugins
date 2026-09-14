# Loop: session-live repetition

An ordinary public-SDK plugin composing a retained service, WASI P3 monotonic
clock and the existing Session Control queue. There is no host scheduler or
special-case command API.

## Commands

- `/loop [interval] [prompt]` starts one loop; `/proactive` is an alias.
- `/loop 5m check if the deploy finished` submits the first iteration immediately,
  then repeats at most once per five-minute period, after its prior receipt has
  completed. Busy user work can delay the queued iteration.
- `/loop check the current task` omits the interval: after each completed
  iteration the plugin waits `delay_seconds` (default 60). This is safe
  completion-paced scheduling, not an unbounded model-controlled hot loop.
- `/loop` or `/loop 5m` reads workspace-root `loop.md` once at start. If absent,
  it uses the built-in bounded maintenance prompt. An unreadable, empty, non-UTF-8
  or oversized file is an explicit error, not a silent fallback.
- `/loop status` reports running/stopped state, completed count, outstanding
  receipt and current phase/error.
- `/loop stop` stops future admission, waits for any admission already in flight,
  and uses the **fresh command context** to cancel only the loop's known receipt.
  It never calls `cancel_all` and leaves unrelated requests unchanged. Repeat
  stop is safe. Stop before starting a replacement loop.

Intervals are whole numbers with `s`, `m` or `h`, from 5s through 24h. The first
numeric-leading token is reserved for an interval; malformed or unitless values
are rejected. Prefix numeric-leading prose with a word. Prompts and `loop.md`
are limited to 8192 UTF-8 bytes. Exact bare `stop` and `status` are controls; to
schedule those words as a prompt, include an interval.

There is **at most one accepted loop request**, including queued work. All
iterations use the existing FollowUp admission path, not a separate agent or
side inference. The plugin subscribes before admission and waits for its exact
receipt's completion, ignoring other completions. A Resync consults request
status: queued/running waits, completed advances, failed/cancelled/interrupted
stops. A missing receipt stops conservatively instead of risking a duplicate.
Errors and closed streams stop repetition and appear in status/diagnostics.

Missed ticks coalesce; there is no tick backlog. With an explicit interval, next
due time is the later of submission time plus interval and completion time plus
five seconds. With no interval, it is completion time plus `delay_seconds`.
Iteration prompts are normal session input, so unlike BTW they **do** become
part of the main conversation and can execute the session's normal tools.

## Choosing a loop or a goal

Use a loop to revisit changing external state, for example:

```text
/loop 5m check whether the deployment finished and report its status
/loop 10m inspect new PR review comments and failing CI; report actionable changes
```

Use `/goal` for work with a verifiable finish, such as making a specified test
suite pass. A timer is not a completion condition. This reference plugin does
not interpret an answer saying "done" as a stop signal or add another goal
judge: successful iterations repeat; use `/loop stop` to stop explicitly.
Failures and lifetime changes stop as described here. Choose longer intervals
for quiet systems.
Neither repeated admission nor a goal grants additional tool authority.

In an attached ACP client, committed iteration output arrives live through the
normal session renderer, including while no user prompt is pending. Silent
resume skips old history but does not mute future ticks. See
[ACP output ownership](https://github.com/wasimysaid/mimir/blob/main/docs/acp.md#concurrent-commands-and-output-ownership).

The use-case distinction follows the public
[goal examples](https://code.claude.com/docs/en/goal) and
[scheduled-prompt examples](https://code.claude.com/docs/en/scheduled-tasks).
Mimir intentionally does not copy their cron service, persistent schedules,
model-selected delays, or provider-specific lifecycle rules.

## Configuration and lifetime

The strict ordinary plugin configuration object has one optional field:

```json
{"delay_seconds":60}
```

`delay_seconds` is an integer from 5 to 86400, used only when the command omits
its interval. Unknown fields are rejected. The default maintenance text is in
`src/policy.rs`; it asks for one bounded safe maintenance/verification step and
an honest no-work report when appropriate.

The manifest uses the default **session** lifetime. A retained service owns the
clock wait/event stream; the Session Control handle comes from non-owning
`current`, never `open`. It cannot keep the conversation live by itself. The
last live session owner closing stops work; detaching just one frontend does
not necessarily close that last owner. This is **session-live repetition, not
durable daemon scheduling**: saved-session reopen and plugin revision do not
restart a loop automatically.

An accepted receipt is recorded in bounded owner-memory state before the next
await. If a plugin revision interrupts a loop, its normal session-owned accepted
request may still finish, but no further iterations are scheduled. `/loop stop`
reconciles that retained receipt before a new loop can start. Last-owner close
also discards this memory. No prompt/schedule is persisted for automatic resume.
The admission/stop mutex prevents cancelling the service before a racing accepted
receipt can be recorded. A stop revalidates its exact run after acquiring the
mutex, so a delayed duplicate stop cannot touch a replacement loop. Cleanup
retires the stopped run even when the service reports an earlier failure; that
error remains visible to the caller but does not prevent restart. No RefCell
borrow crosses an await.

## Build and verify

From the repository root (Rust `wasm32-wasip2`, `wasm-tools` required):

```sh
export CARGO_TARGET_DIR=target/reference-plugins
cargo test --locked --manifest-path plugins/loop/Cargo.toml
cargo build --locked --manifest-path plugins/loop/Cargo.toml --target wasm32-wasip2 --release
wasm-tools validate "$CARGO_TARGET_DIR/wasm32-wasip2/release/mimir_loop.wasm"
```

Package `plugin.wasm`, `mimir-plugin.toml` and `LICENSE` together and install
the directory in the ordinary plugin catalog as `dev.mimir.loop`. Only the public
SDK and ordinary Cargo dependencies are used. Native deterministic policy tests
cover interval parsing/defaults, exact completion, no overlap, coalescing,
completion pacing and stop racing acceptance. Native regressions also execute
the production async stop handshake for stop/stop/restart ordering, failed
service cleanup and retry after failed cancellation. They do not substitute for the
parent host suite's live admission, Resync, last-owner close and PTY checks.
