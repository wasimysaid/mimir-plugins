Inspired by [pi-memory](https://github.com/jayzeng/pi-memory), inspected at
[`39e6b998a2279c8fad4a2c6c64e26828c1d6023e`](https://github.com/jayzeng/pi-memory/tree/39e6b998a2279c8fad4a2c6c64e26828c1d6023e).
Sources inspected: README.md and index.ts, especially memory_write, memory_read,
and the bounded memory prompt snapshot.

This is an independent Rust implementation of explicit durable Markdown memory
and bounded prompt inclusion. It does not copy the Node runtime, qmd search,
daily logs, scratchpad, recovery records, or automatic summarization. The upstream
license is reproduced below for attribution.

MIT License

Copyright (c) 2026 Jay Zeng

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
