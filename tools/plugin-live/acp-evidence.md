# Credential-free ACP evidence

This is **test tooling**, not a renderer. `acp-evidence.py` runs the real Mimir
binary behind a stdio recorder. Only the loopback OpenAI-compatible provider is
scripted; tools execute normally. Python 3.11+ and a built Mimir are required;
no credentials, Python packages or external client installation are needed.

## Prepare and run

Use a fresh directory for each source/binary pair:

```sh
cargo build --locked -p mimir-cli --bin mimir
python3 tools/plugin-live/test_acp_evidence.py
python3 tools/plugin-live/acp-evidence.py prepare \
  --root target/acp-evidence/cleanup-stdio --binary target/debug/mimir \
  --label cleanup-stdio --port 19280
python3 tools/plugin-live/acp-evidence.py serve --root target/acp-evidence/cleanup-stdio
# In another terminal, with the provider running:
python3 tools/plugin-live/acp-evidence.py check --root target/acp-evidence/cleanup-stdio --replay
```

Stop the owned provider after checking. Do not broadly kill processes or clean
`target/`; keep the run's evidence.

Prepare creates isolated HOME/settings/workspace and records binary SHA-256,
Git revision, a hashed inventory of tracked **and untracked** source files
(including deletions and executable bits), runner/manifest hashes, and intended
client pins. A changed binary is rejected: prepare again after rebuilding.
Git revision alone does not identify a dirty build. Use immutable binary copies
for before/after comparisons. Metadata is a source snapshot, not a build attestation.

`check` uses real stdio requests with 30-second response deadlines. The default
scenarios check native read/write/diff/shell cards, oversized output, tool failure,
provider retry, actual model selection (`model` → `offline-b`), and cancellation
with a dependent recovery turn. Provider-request barriers prove held work is
active; cancellation tests do not rely on arbitrary sleeps. Held provider work
has a 120-second safety deadline.

The harness also requires nonempty standard message IDs, checks pushed durable
session metadata against `session/list`, and, with `--replay`, verifies saved
message text/IDs, tool identity, a fresh post-load invocation and silent resume.
Repeated identical text is not a message identity. Missing metadata fields are
not treated as explicit null updates.

`check.json` reports only the scenarios actually run. The manifest's
`remaining_matrix` is a broader checklist, not an assertion of coverage.
Old screenshots or binary hashes do not verify a rebuilt binary.

## Rust process and lifecycle coverage

```sh
cargo fmt --all -- --check
cargo test --locked -p mimir-tools
cargo test --locked -p mimir-cli --bin mimir
cargo test --locked -p mimir-cli --test acp_cli
cargo test --locked --workspace
```

The existing `AcpProcess`, loopback `ProviderServer`, fake terminal clients and
retirement/projection gates cover behaviors outside the small Python scenario set:

- Faithful public text, readable multiline shell output and side-answer completion
  and replay without duplicate chat or replacement of a pending plan.
- Shell native fallback and standard client-terminal attachments without duplicated
  stdout; retained launch ownership, operation drain, eviction and release ordering.
- One canonical subagent launch card through progress, completion and idle output;
  successful retrieval/steering coalesces, rejected controls keep diagnostics.
- Unchanged 1-based locations, selectable configuration values, actual provider
  request choices and actionable setup messages without private diagnostics.
- Explicit close retiring shared work despite another owner, final delivery drain,
  retryable cleanup, ordinary detach and durable reopen.
- Capability-negotiated root-only `elicitation/create` forms: text, choices, notes,
  none-of-the-above, exact accepted answers, rejected/malformed responses,
  cancellation and stale replies, and no re-elicitation on replay.
- Stable durable message identities and metadata/list agreement without invented
  prompt lifecycles, historical replay on resume or private reasoning.

The Python fixture's trace scrubber remains evidence-specific. Production ACP
public presentation is not a DLP layer: deliberately displayed output and accepted
ordinary form answers are shared with the client and may be persisted. Never
provision live secrets in this fixture or request access/payment credentials
through ACP forms. Authentication belongs on the host running Mimir.

## Optional rich and rendered evidence

For the existing SDK catalog Wasm and local rich MCP fixture, prepare with
`--rich-tools`, then run:

```sh
python3 tools/plugin-live/acp-evidence.py check \
  --root target/acp-evidence/RUN --replay \
  --scenarios native,large,failure,retry,model,compression,plugin,mcp,proposal
```

This requires the built SDK catalog fixture. Compression uses completed-turn
seeds and provider barriers. Proposal assertions require one readable outline,
one embedded proposal document and the pending execution checklist, not a second
proposal renderer.

External clients are optional and must be verified separately against the exact
binary. Intended pins are in [acp-scenarios.json](acp-scenarios.json); record actual
checkout revisions and dirty state. Stage disposable clients only below ignored
`target/`, never by modifying a user's existing checkout. The existing
`acp-native-scene.js` and `acp-workflow-scene.js` can be run through `playwright-cli`
against an attached client. They wait for real answers and inspect cards; they do
not inject protocol events or renderer data. Capture both 1440×1000 and 720×900,
including expanded diff/raw output, and correlate originals with protocol traces.
Never visit or capture plaintext environment/authentication views.

Inspector's `auth.terminal` capability is not execution-terminal support.
OpenHands needs both its frontend and Agent Server; configure the absolute
`mimir acp` command on the **Agent Server host/container**, not in a browser's
environment. Its `model` discovery is verified by the next actual provider
request, not merely a selector label. Service environment changes require restart.

Client layout, collapse behavior, icons, category prefixes, row labels and rich
resource rendering are not controlled by ACP fields. Wire terminal fixtures do
not certify terminal rendering. A correctly supplied diff or proposal can still
be rendered poorly by a client. Report interoperability failures and unexecuted
rendered flows separately; do not change Mimir based on client-name detection or
weaken wire assertions to accommodate them.

Generated traces and screenshots stay ignored. Review selected evidence before
sharing. Close only the named browser/client and owned provider/backend processes;
retain artifacts and do not delete original client clones or user sessions.
