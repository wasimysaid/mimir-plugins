#!/usr/bin/python3
"""Explicit OFFLINE Claude CLI fixture emitting the real stream-json event shape.

Installed acceptance copies this into its private PATH. No model or login is used.
A file gate keeps the callback running so TUI assertions cannot mistake a final
result for live activity. Every invocation saves exact stdin, argv and PID.
"""
import json
import os
from pathlib import Path
import signal
import sys
import time

SESSION = "01234567-89ab-cdef-0123-456789abcdef"
FINAL = "The sentinel logic is sound. I inspected src/sentinel.py; no edits were needed."
ACTIVITY = "Inspecting sentinel logic"


def main():
    if "--version" in sys.argv:
        print("offline-stream-fixture 1.0")
        return
    root = Path(os.environ["NATIVE_FIXTURE_ROOT"])
    root.mkdir(parents=True, exist_ok=True)
    prompt = sys.stdin.read()
    argv = sys.argv[1:]
    (root / "invocation.json").write_text(json.dumps({
        "argv": argv, "prompt": prompt, "pid": os.getpid(),
        "effort": os.environ.get("CLAUDE_CODE_EFFORT_LEVEL"),
    }, indent=2))

    def stop(*_):
        # Cleanup completion is observable, and deliberately not synchronous.
        time.sleep(.2)
        (root / "cleaned").write_text("SIGTERM recovery finished")
        sys.exit(0)

    signal.signal(signal.SIGTERM, stop)
    if (root / "hang").exists():
        while True:
            time.sleep(.1)

    def emit(value):
        print(json.dumps(value, ensure_ascii=False), flush=True)

    model = argv[argv.index("--model") + 1]
    emit({"type": "system", "subtype": "init", "session_id": SESSION,
          "cwd": os.getcwd(), "model": model, "tools": ["Read", "Grep", "Glob"]})
    emit({"type": "stream_event", "session_id": SESSION, "event": {
        "type": "content_block_start", "index": 0,
        "content_block": {"type": "thinking", "thinking": ""}}})
    emit({"type": "stream_event", "session_id": SESSION, "event": {
        "type": "content_block_delta", "index": 0,
        "delta": {"type": "thinking_delta", "thinking": "PRIVATE_THINKING_NOT_FOR_DISPLAY"}}})
    emit({"type": "stream_event", "session_id": SESSION, "event": {
        "type": "content_block_stop", "index": 0}})
    emit({"type": "stream_event", "session_id": SESSION, "event": {
        "type": "content_block_start", "index": 1,
        "content_block": {"type": "text", "text": ""}}})
    for text in ("Inspecting ", "sentinel logic"):
        emit({"type": "stream_event", "session_id": SESSION, "event": {
            "type": "content_block_delta", "index": 1,
            "delta": {"type": "text_delta", "text": text}}})
    emit({"type": "stream_event", "session_id": SESSION, "event": {
        "type": "content_block_stop", "index": 1}})
    emit({"type": "assistant", "session_id": SESSION, "message": {
        "role": "assistant", "model": model, "content": [
            {"type": "text", "text": ACTIVITY},
            {"type": "tool_use", "id": "read-sentinel", "name": "Read",
             "input": {"file_path": str(Path.cwd() / "src/sentinel.py")}}]}})
    (root / "activity-sent").write_text("live events emitted, no terminal result yet")
    deadline = time.monotonic() + 90
    while (root / "hold").exists() and not (root / "release").exists():
        if time.monotonic() > deadline:
            raise RuntimeError("offline fixture gate not released within 90 seconds")
        time.sleep(.05)
    emit({"type": "user", "session_id": SESSION, "message": {
        "role": "user", "content": [{"type": "tool_result", "tool_use_id": "read-sentinel",
            "content": "def sentinel(value):\n    return value == 42\n"}]}})
    if (root / "malformed").exists():
        print("NOT_VALID_STREAM_JSON", flush=True)
    elif not (root / "missing-result").exists():
        emit({"type": "assistant", "session_id": SESSION, "message": {
            "role": "assistant", "model": model, "content": [{"type": "text", "text": FINAL}]}})
        emit({"type": "result", "subtype": "success", "is_error": False,
              "result": FINAL, "session_id": SESSION, "permission_denials": [],
              "num_turns": 2, "usage": {"input_tokens": 10, "output_tokens": 30},
              "modelUsage": {model: {"inputTokens": 10, "outputTokens": 30}}})
    (root / "terminal-sent").write_text("fixture exited")


if __name__ == "__main__":
    main()
