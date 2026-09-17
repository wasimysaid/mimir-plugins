# Automod: permission gate before tool execution

Every shell command and file operation is adjudicated before it runs:
deterministic rules first, a
context-aware model classifier for the gray zone, and three outcomes — allow,
deny, or ask the user. An ask renders through Mimir's inline approval prompt
(the same machinery as the ask-user tool), showing the proposed action, a
🛡️ Auto Mode reason phrased like upstream's confirm dialogs, and Approve/Deny
choices with keyboard navigation and Esc cancellation.

A Mimir-native rebuild of [pi-verdict](https://github.com/jesset/pi-verdict)
(MIT, © Jesset); its decision semantics carry over, the Pi integration does
not.

## Decision order

1. **Self-protection** — writes to the plugin's own gate (`settings.json`,
   plugin state) are denied in any spelling.
2. **Built-in deny floor** — irreversible shell patterns (`rm -rf /`,
   `curl … | sh`, sudo escalation) and sensitive dotfiles. Disable with
   `"builtinDenyFloor": false`.
3. **User deny rules** — regexes matched against the full command or each
   resolved path.
4. **Protected paths** (`denyPaths`) — ask. The declaration's plaintext is
   never shown to the model or the prompt: only the touched input (host
   preview) and a generic reason. In headless/ACP-less sessions, ask degrades
   to deny (upstream's non-interactive rule).
5. **User allow rules** — allow.
6. **Gray zone** — the classifier model reads a sanitized transcript (user
   messages plus tool-call lines, no tool results) and answers
   `<verdict>allow|deny|ask</verdict> …reason`. Two attempts (2048 then 4096
   tokens — thinking models charge reasoning to the budget); any parse or
   provider failure fails closed to deny with the attempts' diagnostics.

Tools outside the command/file domain — subagent delegation, web fetch,
ask-user, MCP tools — pass through ungated: the classifier only judges
concrete commands and file operations, and a launched subagent's own tool
calls are gated as they execute.

`/automode` shows status (mode, shadow-cache stats, protected-path count) and
toggles the gate: `/automode off` bypasses interception for the session;
`/automode on` restores it. The toggle is never persisted.

## Configuration

`settings.json` → `plugins."dev.mimir.automod".config`:

```json
{
  "allow": ["^cargo\\b", "^echo verdict-"],
  "deny": ["^terraform\\b"],
  "denyPaths": ["~/Documents/private", "/etc"],
  "builtinDenyFloor": true,
  "classifierModel": "zai/glm-5.3-flash:low",
  "debug": false
}
```

- `allow`, `deny` — regex lists; invalid regexes are skipped with a warning.
- `denyPaths` — omitted or `null` selects the starter list (`~/.ssh/`,
  `~/.profile`, `~/.gnupg`, `~/.mc`, `~/.zshrc`, `~/.bashrc`); `[]` opts out.
- `classifierModel` — `model` or `model:effort` (efforts: off, minimal, low,
  medium, high, xhigh, x-high, max). Resolved against the model catalog; an
  unknown model falls back to the session model with a one-time warning, and
  an explicit effort survives the fallback. Omitted: the session model at
  effort off.
- `debug` — emit an info diagnostic for every allow.

## Install

```sh
mimir plugin install ./plugins/automod/dist
```

Run `/plugins reload` while idle to pick up reinstalls or settings changes.

## Status visibility

The gate is visible through the activation diagnostic, `/automode` replies,
and per-verdict notifications. There is no persistent composer-status line:
contributing one requires importing the TUI-only `mimir:tui-broker` service,
and a plugin importing it stays inactive on frontends without it (headless),
which would silently disable the gate.
