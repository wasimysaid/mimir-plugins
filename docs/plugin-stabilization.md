# Plugin stabilization evidence

## Rust SDK and Session Control — September 6, 2026

The SDK package was extracted outside the workspace and used to build nine
plugins: Counter, Memory, Web, Lens, Question, Sidebar, Permission, Ponytail, and
the Remote UI example. These independent Cargo builds use the public SDK and
ordinary dependencies, without host implementation crates. The runtime uses
Wasmtime 48 and WASI 0.3; the Rust standard library still imports WASI 0.2.

Live runs used `chatgpt/gpt-5.6-luna` with high reasoning, checked in effective
request logs, in temporary checkouts of `sharkdp/hexyl` and
`sindresorhus/p-limit`. Evidence included actual calls, saved transcripts, ACP
protocol messages, PTY input, and visually inspected browser screenshots.
The final eight traces contain 73 effective Luna/high requests and 65 tool
results; the two error results are the deliberate permission denial and shell
cancellation.

| Workflow | Observed result |
|---|---|
| Headless host with SDK Remote UI | Dependent turns, live steering, Exa search, HTTP fetch, and Web → Memory save succeeded. |
| Native TUI | Concurrent Lens diagnostics/definition succeeded; durable memory crossed sessions; Question custom/cancel results and composer draft survived resizing. Ponytail commands changed only their session guidance. |
| Permission + Question | Denial prevented the read; a later approved read succeeded; approving a Question call then selecting its answer completed once. |
| ACP Inspector | Goal verified hexyl stdin with an executable check, then accepted a related follow-up. Cancelling an active shell command reaped its processes. |
| Shared native session | The web UI submitted a question to the existing TUI conversation and answered it; both attachments showed completion. |
| Runtime lifetime | Counter state advanced across two conversations in different folders; stopping Remote released its sessions while the native TUI stayed usable. |
| Saved plan | Save and stop, compression, process exit, reopening, implementation, and a queued review preserved conversation and plan state. Reopening stayed idle; implementation made the intended one-line README change. |
| Direct SDK services | Model Runtime streamed real inference; Agent Runtime ran a child with a recorded file read; MCP Runtime called the official filesystem server. |

Live testing exposed two guest failures: missing wit-bindgen inter-task wakeups
trapped concurrent async mutex users, and awaiting HTTP transmission before
draining the response could stall a request. The SDK now enables the upstream
wakeup feature, Web drains the response first, and the carrier retains its first
failure cause. Both failures were retested successfully. Disconnected native
sessions also retain the configured reasoning level until a model is selected.

The workspace suite passed 2,635 tests (four ignored). Strict workspace and
native/Wasm guest lint passed, as did 25 guest build/test/validation variants.
Focused regressions cover callback contention, cancellation durability, branch
configuration restoration, pending settings composition, and completion delivery
to newly attached frontends. Idle samples over 15 seconds measured 0% of one CPU
core for ACP/headless and 0.13% for TUI; cold component compilation uses CPU and
is not an idle measurement.
After shutdown, no owned host, language-server, or shell processes remained.

Reproduce with the [live tooling](../tools/plugin-live/README.md),
[service probes](../tools/plugin-live/services/README.md), and
[Remote example](../tools/plugin-live/remote/README.md). Private transcripts,
credentials, browser state, and screenshots remain outside committed fixtures.
Build and installation instructions are in the
[SDK documentation](https://github.com/wasimysaid/mimir/blob/main/crates/mimir-plugin-sdk/README.md).
External example builds first require the [packaged SDK setup](../README.md#packaged-sdk-setup).

## Historical pre-SDK verification

The hashes, versions, and pass counts below describe the earlier revision.

Status: complete under the user's final scope adjustment. All five MVPs have
live production-carrier evidence.
On September 5 the user explicitly stopped further repetitive matrix runs,
while requiring the exposed memory-deletion bug to be fixed. The original
three-complete-TUI-passes condition is therefore not claimed: there is one
complete frozen-host TUI pass, three ACP passes and three headless passes.
The final guest-only deletion correction passed focused live reverification.
The local user-supplied `PLUGIN_STABILIZATION_GOAL.md` is the acceptance scope.
Artifact paths below are relative to ignored `target/plugin-stabilization/`.

## Revisions and reproduction

Start `5a81e4a227b2feb65b439d3e809a89b1d335ad16`; local main
`b35ef6c1a0538996bac0cae189c134a77d742447`; merge-base
`9db94e1e37f8eea2167112cd7ab5ecf128086de1`. Work is on
`feature/plugin-runtime` in the primary worktree; `target/worktrees/issue-37`
remains detached at start. User deletions of `AGENTS.md` and
`.agents/skills/spawn-subagents/SKILL.md`, and the untracked task specification,
are outside task commits. Nothing was pushed.

Implementation checkpoints: `7dacd5a9`, `7596446f`, `847400d9`, `a9e9afbd`,
`69b8265f`; final source `44a769a8` changes only the memory guest. Host source
is `69b8265f0dbdd4ab8722036f562f173aa8d96ee0` (no subsequent host-code changes).
Frozen host SHA256:
`ebf7f02a48d5f74fabb98f0191222eccb27fa7658ed0c8e5e37f94910bdf95f4`.
Its build preceded all five locked builds and normal global-catalog installs
(`verified/host-before-install.sha256`, `verified/package-hashes.sha256`).
It remained unchanged through frontend runs and the later memory rebuild.

| Package | Component SHA256 |
|---|---|
| Ponytail | `0d97612821393e3da12da30e980bd10a1c76f623be4d0e52c4b64e98015073e6` |
| Memory, corrected delete | `309c1b64bdd881a6cd2b14b8955ebab2fce25fe866f67ded95c6a4c847806cde` |
| Web | `7aa8e983e339c9506a4f5cd2b800f6f96d5e7ea86607b3f6e2f94fe2ebcee000` |
| Question | `840ab7ccccb43b31d6c2374a2f956afa737ba45bae87b5aab6fd0a22e7457c47` |
| Lens | `5e70b76043672052efd78f0f41c0803106862555ddcf9f7610265c46832c2b47` |

Matrix runs used memory `ae0fbfa3f3121028b4b4896e1b362c1f68df0e7e0a0bbaa2855c05288d4f6309`;
the final correction is independently packaged in
`verified/memory-delete-fix-package/`. Public WIT SHA256:
`a65cd9a4ef4e25e02b38484de7a322ec118ed501a31952c44d577164bba36734`;
shared author-helper SHA256:
`e10b04dbb7b61a7cd39e26412cfe719de38051dd52a8654739b2b7faab1e65a9`.

Use the [package instructions](../plugins/README.md), single
[scenario manifest](../tools/plugin-live/scenarios.json), and
[PTY/ACP Inspector setup](../tools/plugin-live/README.md). Build the host first:

```sh
cargo build --locked --bin mimir
sha256sum target/debug/mimir
```

Then independently build each package with its documented locked Cargo command,
validate its component, and install it with `mimir plugin install` into the
isolated agent directory. Open fresh sessions without rebuilding Mimir; verify
its unchanged hash. The recorded runs used Rust/Cargo/rust-analyzer: `1.97.1`;
wasm-tools: `1.258.0`; public WASI bindings: `0.2.12`. No internal Mimir Rust
crate, plugin-name host branch, secondary loader or SDK is involved.

## Five packages and dependencies

Required Services derive from executable imports, not a second manifest list.
Missing required Services leave valid Mounts inactive. Membership in a stable
broker is not an Activation dependency on every member.

| Package / inspected upstream revision | Useful MVP and libraries | Required Services; external or cross-plugin dependency |
|---|---|---|
| [Ponytail](../plugins/ponytail/README.md), `974d940a1c5344210874150b98ff0d2c861fab6a` | Attributed guidance; session full/off/status. `wit-bindgen`. | Prompt Context, Human Commands, Plugin State. No external program or plugin. |
| [Memory](../plugins/memory/README.md), `39e6b998a2279c8fad4a2c6c64e26828c1d6023e` | Guest CAS document write/read/delete and bounded inclusion. `serde`, `serde_json`, bindings. | Plugin Runtime, Plugin State, Prompt Context, Agent Runtime interception, Tool Catalog. One globally durable Markdown value. |
| [Web](../plugins/web/README.md), `7ca5cdce4fdf33ddec3da4b1858215dcd0c0e382` | Search, readable fetch, save. `serde_json`, `url`, `scraper`, `html2text`, WASI/bindings. | Host System, Plugin Runtime, Tool Catalog. Exa is the sole search provider. Only save requires memory, through an operation-scoped exact-generation snapshot. |
| [Question](../plugins/question/README.md), `338b264c1ca4fd8828cc849b632f4f7ad88d2e78` | One described-choice/custom/cancel modal. `serde_json`, bindings. | Tool Catalog and TUI Broker. Ordinarily inactive in ACP/headless; no fake TUI or console default. |
| [Rust lens](../plugins/lens/README.md), `66927544fa1a325bc2afc6f86dda6ba3d9cfe9be` | Current diagnostics, definition, rustfmt, Clippy, post-edit feedback. `lsp-types`, `url`, `serde`, `serde_json`, WASI/bindings. | Host System, Plugin Runtime, Agent Runtime interception, Tool Catalog. One host-owned rust-analyzer per Activation; owned formatter/compiler processes. |

Upstream README and actual entrypoint/protocol sources were inspected at these
pins; licenses/attribution remain in the packages. Excluded: provider chains,
crawling/video/cookies, questionnaire builders, additional languages/AST
frameworks, Ponytail scheduling, vector memory/summarization, Pi compatibility,
HMR, marketplace, sandbox policy framework and speculative SDK.

Memory is one inspectable `MEMORY.md` value inside the Service's transactional
`state.json`; its README includes a decoder. It is not an invented standalone
file. Document limit: 32 KiB; automatic prompt inclusion: 4,096 Unicode characters
in one replaced owned section. Completed writes survive retirement and restart;
deletion is explicit. Web neither accesses private memory nor duplicates its
document operation.

## Live matrix

Actual Mimir sessions require `chatgpt/gpt-5.6-luna` / `high`.
`model_request_start` establishes effective lowered requests, not merely intended
settings. Direct inference additionally records `plugin_model_request_start`
with its own owner/Activation/operation and model/effort.

| Package | TUI observed coverage | ACP observed coverage | Headless observed coverage |
|---|---|---|---|
| Ponytail | PASS — 1 complete | PASS — 3 | PASS — 3 |
| Memory write/read/recall | PASS — 1 complete | PASS — 3 | PASS — 3 |
| Web search/fetch/save | PASS — 1 complete | PASS — 3 | PASS — 3 |
| Question | PASS — 1 complete | EXPECTED UNSUPPORTED — inactive | EXPECTED UNSUPPORTED — inactive |
| Rust lens | PASS — 1 complete | PASS — 3 | PASS — 3 |

These counts precede the final deletion-only guest correction; they are not
three passes of the final package set. Further repetitions were explicitly
curtailed by the user. Artifacts under `verified/`:

- TUI: one combined session, seven dependent human turns, 23 Luna/high requests,
  all 19 tool results successful. `tui-pass-1-summary.json`, trace, ANSI/input
  events and inspected PNGs show actual Exa search/fetch, later save, Rust error
  at `src/main.rs:3:22–29`, definition `1:4–12`, edit, clean post-edit/current
  diagnostics, formatting and Clippy exit 0. Coast, custom Copper Cove and
  cancelled preference each have one structured result; another dependent turn
  resumed. Modal/streaming captures cover 120×40, 80×24 and 40×12, wrapped labels,
  keyboard/pointer, draft/focus, theme, scrolling/selection and process cleanup.
  Session suffix `2c20c304-b243-4390-801d-7bea2fb470cb`; `/quit` exit 0,
  owned host 863240, RA 870512 and helper 870714 absent afterward. Passes 2/3
  each completed only memory/web turn 1 before safe closure; not full passes.
- ACP: real Inspector `57b993e5d7fff873a04841be1eebd1591eea86b6`;
  main session suffixes `ead7e45f-e49d-445e-a5ab-a92127b45b6a`,
  `9fdd5220-23e3-43ce-b902-64bf57579c88`, `9cf2b009-96b0-453c-8f9a-a533ae8d13d5`.
  Three dependent core turns each, commands, real Cancel/`stopReason: cancelled`,
  session close, fresh read-only recall without identity supplied, inactive
  question, and RA/shell cleanup. All 52 lowered requests were Luna/high;
  18 inspected screenshots plus protocol and six traces: `acp-pass-{1,2,3}-*`.
- Headless: three workflows, three fresh recalls, nine standalone commands,
  three SIGINTs and three deadlines: 21 invocations,
  `headless-{pass,recall,status,off,full,cancel,deadline}-{1,2,3}*`.
  All 57 model requests were Luna/high; terminal status and immediate/+1s descendant
  checks passed. SIGINT produced one cancelled terminal record, exit 1 with
  no OS signal, and no surviving owned RA/helper/shell/sleep. Question was
  absent from the actual catalog, with an ordinary missing-TUI warning.

Headless accepts one prompt/stdin, text/JSON/JSONL and timeout, plus existing
commands including `/goal`. It has no CLI flag to attach/resume a previous human
conversation. Model/tool iterations and separate command processes are not
multiple human turns. TUI/ACP require actual dependent human turns.

Actual cross-plugin trace: `verified/tui-pass-1.trace.jsonl`, model `source_save`
call `call_3GGXbzYtOPhUUFbSfMpNE8oi` → nested guest `memory_write`
`plugin-6057c0fd-e07b-4227-854a-28a08b1e866f` (14 ms, revision 7) → save (16 ms).
This is guest-to-guest dispatch, not two independent model calls. Controlled
receiver retirement/pinning tests below supplement it; they are not described as
live provider replacement. An actual four-package run without memory returned
``snapshot does not contain tool `memory_write` `` for save, then successfully
searched through the same web package/session (`verified/headless-no-memory*`).
No native substitute; exact retained Mount identity is not exposed by that
trace and is not claimed.

Final deletion regression: `verified/headless-delete-fixed*` records exactly
one `memory_write({"mode":"delete","content":""})`, then `memory_read({})`
reporting an empty document; three effective Luna/high requests, no errors,
exit 0, empty immediate/+1s process checks and unchanged host hash. Only the
isolated headless proof home's synthetic memory was deleted, not personal data.
The earlier `verified/headless-delete*` failure remains: seven rejected calls
and a misleading overall completed status do not constitute a passing deletion.

## Bugs, deletions and product decisions

| Observed problem / previous restriction | Replacement and retained guarantee | Evidence |
|---|---|---|
| Question waits for its own callback while holding the sole actor. | Broker-owned typed completion; one Store/instance; exactly-once choice/custom/cancel, Drop withdrawal, deadline/gate cancellation. | `tui/question.rs`, carrier tests, actual modal input. |
| Mandatory unrelated callbacks force inert author methods. | Nine optional single-operation typed exports, validated before activation; registration requires its precise handler. One metadata table; no JSON bus or compatibility world. | Public WIT/carrier/fixtures, five independent builds, review fixes. |
| 24 duplicated identity field-copy conversions. | Shared canonical `agent-types`; 864 handwritten conversion lines removed, typed operations retained. | Carrier diff and typed contract regressions. |
| 100-million fuel allowance traps real readable fetch after 109 ms. | Remove fuel machinery; keep epoch interruption, deadlines, ownership and cancel/drain. | Preserved `integration-web-memory.jsonl`; corrected guest fetch 124 ms; cancellation tests. |
| Env allowlist blocks credentials; process `env_clear` blocks installed RA environment. | Deterministic launch snapshot, inherited process env with explicit overrides, redacted Debug. No replacement policy framework. | Env/override tests and actual Exa/RA. No credential logging. |
| Stdin admission rejects useful large LSP frames. | Bounded 8-KiB admission chunks; preserve operation cancellation/drain and ownership. | 256-KiB WIT and 768-KiB native write tests; actual lens. |
| Subagent discovery consults ambient config despite explicit ConfigStore. | Canonical selected agent directory carried in SessionConfig. | Isolated-root test; five baseline plugin host failures resolved. |
| Informational recovery boundaries produce startup warning wall. | Keep debug information; genuine warnings/errors remain attributed. | Inspected startup and failure diagnostics. |
| Four guest encoders and repeated export mappings remain. | Tiny shared source helper using callers' generated WIT types; one export table, not an SDK. | All-kind/nested/full-width-number regression, strict guest Clippy, re-review. |
| Headless SIGINT bypasses cancellation and orphans subprocess work. | Keep the signal listener through setup/close; cancel admitted work, drain actual events, emit one terminal report, close the owned runtime. No synthetic success or child replay. | 46 focused headless tests, including real Unix SIGINT with open stdin; three actual cancel/deadline pairs and process checks. |
| Explicit memory deletion rejects an empty content field generated by the model. | Accept omitted or exactly empty content only with explicit delete; retain rejection of nonempty delete content and empty append/replace. | Five package tests, strict Clippy, independent build, actual delete/read-empty regression. No provider-normalization cause is asserted. |

The paper supplies ownership, mediation, observational recovery and ordered
quiescence—not a particular WIT world, fuel allowance or environment policy.
These are evidence-backed Mimir product decisions compatible with those
principles, not requirements attributed to the paper. File edits, durable
writes, emitted tokens and sent network requests are not undone by retirement.

Removed the unreferenced 12-file `prototypes/plugin-carrier-spike` (993 lines:
906 handwritten, 87 generated measurements) and 49,699-line generated
`callback_stub.wat`. Neither counts as handwritten production simplification;
the WAT was not hidden in a replacement binary. Applicable lifecycle/typed
coverage remains. Deleted sources are recoverable from start.

Independent final accounting uses physical added/removed lines including
comments/blanks, excluding complete `cfg(test)` items/statements and test paths
from production. The columns are added / removed / net; docs are measured
separately after consolidation. No percentage quota or generated total stands
in for runtime reduction.

| Category | Task start → final | Main merge-base → final |
|---|---:|---:|
| Handwritten host production Rust | 1,316 / 1,348 / −32 | 32,796 / 4,422 / +28,374 |
| Production WIT | 90 / 70 / +20 | 1,401 / 0 / +1,401 |
| Host test Rust | 1,276 / 140 / +1,136 | 20,053 / 1,803 / +18,250 |
| Five packages, non-test Rust | 1,608 / 0 / +1,608 | 1,608 / 0 / +1,608 |
| Package-local tests | 208 / 0 / +208 | 208 / 0 / +208 |
| Live Service helper Rust | 272 / 0 / +272 | 272 / 0 / +272 |
| Fixture Rust | 285 / 610 / −325 | 1,583 / 0 / +1,583 |
| Fixture-world WIT bodies | 0 / 5 / −5 | 20 / 0 / +20 |
| Handwritten fixture WAT | 0 / 0 / 0 | 285 / 0 / +285 |
| Generated callback WAT | 0 / 49,699 / −49,699 | 0 / 0 / 0 |
| Documentation, excluding prototype/user edits | 1,094 / 22 / +1,072 | 1,545 / 0 / +1,545 |

Handwritten host Rust plus production WIT is genuinely **−12** since task
start despite necessary cancellation/UX additions. Carrier production alone:
+485/−1,213 = −728, including the 864 removed conversion lines. The 35-line
shared author helper plus 24 tests is included in package figures, not extra.
Prototype deletion is separate: Rust 725, WIT 19, docs 38, other 211 = 993;
it has zero net diff against main. Ten changed fixture binaries decreased from
1,417,774 to 883,030 bytes; against main, 11 added components total 918,933 bytes.
Binary changes are not counted as architectural reduction. The final bounded
audit found no obsolete callback world, fuel path, runnable prototype,
compatibility shim, native package branch or plugin-scheduler promise.

## Service and lifecycle coverage

All ten starting #15 domains are accounted for; [focused live Service instructions](../tools/plugin-live/services/README.md)
reproduce the three extra probes. This is not every operation's external proof.

| Service | Focused contract coverage | Real operation |
|---|---|---|
| Host System | `host_system.rs`; carrier env/process/stdin/HTTP resources and cancel | Exa/fetch; RA/rustfmt/Clippy |
| Model Runtime | `model_runtime.rs`; typed inference/streams/drop; host replacement; lowered inference trace | `verified/headless-service-model*`, actual nested Luna/high inference returns 42 |
| Agent Runtime | `agent_runtime.rs`; child/interception, parent-child catalogs/observations, continuation | `verified/headless-service-child*`, host-owned explore reads real marker file |
| MCP Runtime | `mcp_runtime.rs`; typed operation families and cancellation | `verified/headless-service-mcp*`, actual filesystem server operation/exit |
| Plugin Runtime | Scope/init/operation identity/revision/deadline | Five package activations and unavailable diagnostics |
| Plugin State | `state.rs` namespaces/CAS/batches/durable/memory | Cross-process document readback and Ponytail state |
| Prompt Context | Registry, lazy typed context/cancel, installed-package ownership | Exact full/off contribution, bounded memory inclusion |
| Human Commands | Carrier poison/drain and common frontend routing | TUI, Inspector and separate headless commands |
| Tool Catalog | Canonical lineage/policy/pins, snapshots/predecessors, two-guest host test | Actual save → memory write |
| TUI Broker | Scene/input, same actor/trap/cancel, once/withdrawal | Choice/custom/cancel, continuing turn, UX captures |

`crates/mimir-runtime/src/tests.rs` covers missing/arriving providers,
equal-valued fresh-identity replacement, mount-order independence, foreign
survivors, dependent-first/reverse-Effect recovery, partial activation, sticky
errors/panics/carrier loss, admission closure, drain, caller abort, descendant
cleanup and honest retryable `StuckRetiring`. Selection tests cover
install/update, trusted project selection, global-disable ceiling and invalid
package versus unavailable Service.

`two_guest_catalog_calls_pin_receiver_generation_and_cancel_without_losing_sender`
uses separately mounted deterministic guests: pinned work does not retarget on
takeover; predecessor restoration preserves generation; loss during admitted
nested work returns error, preserves the sender and reports later absence;
teardown reaches zero instances.
`installed_packages_keep_ponytail_exactly_once_and_preserve_memory` uses the
actual five packages: full/full/status/off/off/status/full yields 1/1/1/0/0/0/1
guidance sections, preserves memory owner/generation/content and tears down to
zero instances (`verified/installed-packages-contract.log`, exact five installed
matrix packages). Process checks supplement resource assertions; exit alone
is not leak proof.

Limits: no arbitrary-graph, version-negotiation, malicious-isolation or finished
SDK claim. Exhaustive import mapping is not every WASI operation's live proof.
MCP live proof is one real tool operation; other families keep contract tests.
Remaining observed author friction is copying public WIT/helper, generated
binding setup and explicit package assembly—not reasons to add an SDK here.

Headless interruption during resource-owning session construction waits for
that existing construction to finish before closing; it does not introduce an
aggregate five-second setup bound. Existing provider/MCP/guest operation bounds
remain. Run cancellation drains events for five seconds, reports any drain or
cleanup error honestly, then uses existing host teardown.

One pre-existing native ACP blemish remains: cancelling retained `shell inspect`
can leave a “Still running” title with a Failed badge, even though final cleanup
has killed the process. Native inspection returns `status=running` with
`waitOutcome=cancelled`; the formatter prioritizes status. The ten relevant
shell/runner/ACP files are unchanged from task start. Actual cancelled response
and cleanup passed; this is disclosed, not represented as a plugin regression
or a still-running process (`verified/acp-pass-3-cancelled.png`).

## Gates and independent review

Final host `69b8265f`: `verified/final-fmt.log` and `final-clippy.log` passed
(321 existing CLI-test warnings, not a warning-free claim). All five locked
builds and strict guest Clippy passed. `verified/final-workspace-tests.log`:
agent497, plugin104, provider148, runtime25, tools216, memory141, hooks5,
types26, all17 ACP integration tests and TUI integration passed. CLI:
1,373 pass, three fail, three ignored; two help tests also fail. Overall workspace
exit is 101, not green. The later memory-only delta passed its own five tests,
fmt, strict Clippy and independent Wasm build/validation; host code did not change.

The workspace baseline had 11 failures (nine CLI, two help); six were resolved.
These five remaining failures also reproduced unchanged at baseline:

- `double_escape_after_persisted_tool_result_rewinds_the_entire_run`
- `render_app_startup_splash_has_exact_ordered_rows_and_clipping`
- `tiny_terminal_composer_clipping_matrix`
- `help_contract_exits_zero_with_exact_usage`
- `parse_error_exits_one_with_exact_diagnostic_and_usage`

Exact help snapshots omit the already-existing plugin-state purge command.
Earlier sandbox Git-fact failures involved its synthetic `/tmp/.git` mount;
unrestricted `TMPDIR=/var/tmp` runs avoid it without changing the unowned mount.
A stale Cargo artifact incident required scoped rebuildable-cache cleaning; the
exact fingerprint cause is unknown. Freshness/new test names were checked
(`cache-audit-artifacts.jsonl`, `cache-audit-test-list.txt`). Final host gates
preceded the explicit frozen binary build; no host rebuild occurred afterward.

Other retained failed attempts: blocked DuckDuckGo access led to the explicit
single-provider Exa choice, not automatic fallback; real fetch exposed the fuel
trap; RA exposed environment/stdin limitations; Inspector initially omitted the
launch key until its existing environment source was synced without logging
values. Old host `f2b79eda…` SIGINT orphaned native work (`final/headless-cancel-1*`);
later natural exit was not claimed as cleanup. A provisional successful fix run
had a concurrently rewritten host artifact and was excluded from frozen counts.
The live child probe initially submitted a non-repository-relative evidence path,
then corrected that native reporting error before completion.

### Standards

Independent `gpt-5.6-sol` / medium review found mandatory unused callbacks and
duplicated encoding/mapping. Fixed in `7596446f` and `847400d9`, re-reviewed
clean. Interrupt fixes at `a9e9afbd` and `69b8265f` were independently reviewed
clean. The memory deletion delta and corrected final evidence labels were reviewed clean.

### Spec

Independent `gpt-5.6-sol` / medium review found the same author-friction gap.
Fixed and re-reviewed clean at `847400d9`; both interrupt commits and the final
memory deletion delta were reviewed clean. Neither axis substitutes for live
evidence. The incomplete original repetition gate is explicitly identified above
and curtailed only by the user's latest instruction; final ledger review was clean.

Sources: [paper v1](https://arxiv.org/pdf/2608.25512), amended
[#15](https://github.com/wasimysaid/mimir/issues/15), `CONTEXT.md`, public WIT,
and supporting Cordis primer at `d347e703908d0406b7a7ef80e3a0e594d86b2215`.
The omnibus proof was not built:
[#39 closed as superseded/not planned](https://github.com/wasimysaid/mimir/issues/39#issuecomment-5546317219),
explicitly without claiming its tests passed.
