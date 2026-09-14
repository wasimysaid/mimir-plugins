Inspired by [pi-lens](https://github.com/apmantza/pi-lens), pinned at
[`66927544fa1a325bc2afc6f86dda6ba3d9cfe9be`](https://github.com/apmantza/pi-lens/tree/66927544fa1a325bc2afc6f86dda6ba3d9cfe9be).
Inspected README.md, index.ts (actual tool registrations and tool_result hook),
tools/lsp-diagnostics.ts and tools/lsp-navigation.ts. The implemented subset is
Rust, TypeScript/JavaScript and Python diagnostics, definition navigation,
formatting/checking, and post-edit feedback. No multi-language registry, structural rules, guards, telemetry,
dependency map, autofix framework, or Pi execution machinery is included.

Protocol references: [LSP 3.17](https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/)
and rust-analyzer's [server status extension](https://rust-analyzer.github.io/book/contributing/lsp-extensions.html#server-status).
The host supplies WASI 0.3 filesystem and monotonic-clock imports, alongside
the Rust standard library's WASI 0.2 imports.

The expansion uses real [TypeScript language server](https://github.com/typescript-language-server/typescript-language-server)
and its documented [tsserver request command](https://github.com/typescript-language-server/typescript-language-server/blob/master/src/commands/tsserverRequests.ts),
plus [Pyright's LSP implementation](https://github.com/microsoft/pyright/blob/main/packages/pyright-internal/src/languageServerBase.ts).
The tested external versions and independent dependency roles are in README.md.

This is an independent implementation; upstream licensing is retained below
for attribution.

MIT License

Copyright (c) 2026 Apostolos Mantzaris and pi-lens contributors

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
