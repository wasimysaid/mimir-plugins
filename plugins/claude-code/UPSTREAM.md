Inspired by [pi-claude-bridge](https://github.com/elidickinson/pi-claude-bridge),
inspected at
[`4a7920ac4f4449b546307b3a53d4a4867f8b6cb5`](https://github.com/elidickinson/pi-claude-bridge/tree/4a7920ac4f4449b546307b3a53d4a4867f8b6cb5).
Sources inspected: README.md, `src/mcpServer.ts`, and the agent loop's tool
piping, especially the correlation of Claude Code MCP `tools/call` requests
with streamed `tool_use` ids through the call's `_meta` field.

This is an independent Rust + WebAssembly implementation against the Mimir
plugin SDK. It does not copy the upstream Node proxy, its pi-agent runtime,
session management, or file layout. The one documented technique adopted is
the tool-use-id correlation described above; everything else (the turn
engine, stream translation, protocol, and shim) is written for Mimir's
contracts. The upstream license is reproduced below for attribution.

Native-delegation comparison also inspected upstream `227f5eb` (2026-09-23):
its AskClaude separation from the inference provider, explicit model/thinking
selection, and native result/error handling. Here a host-owned CLI process runs
CC's own agent loop and retains CC's own session UUID; no pi scheduler, SDK npm
wrapper, or mirrored transcript is introduced. The inference shim now retains
results that arrive before the correlated MCP call, verified over real stdio/HTTP.


MIT License

Copyright (c) 2026 Eli Dickinson

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
