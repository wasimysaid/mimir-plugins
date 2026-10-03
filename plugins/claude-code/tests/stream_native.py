"""Offline installed native-stream acceptance, including real gated TUI captures.

python3 tests/stream_native.py /absolute/mimir /absolute/plugin.wasm /project/target/new-run --tui
The only fake is an explicitly offline Claude CLI process; Mimir, tool
admission, stream parsing, presentation and terminals are real.
"""
import argparse
import hashlib
import http.server
import json
import os
from pathlib import Path
import shlex
import shutil
import signal
import subprocess
import threading
import time

from live_native import events_from, report_from, stop_process
from stream_fixture import FINAL, SESSION

HERE = Path(__file__).resolve().parent
PROMPT = ("Inspect sentinel logic.\nScope: src/sentinel.py only.\n"
          "Constraints: no edits or commands.\nAccept: report the actual source finding.")
LONG_PROMPT = PROMPT + "\n" + "".join(
    f"Context row {index:04}: scoped read-only instructions; do not edit. END_CONTEXT_{index:04}\n"
    for index in range(4000)
) + "LONG_HANDOFF_END_SENTINEL\n"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def await_condition(predicate, timeout=20):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = predicate()
        if result:
            return result
        time.sleep(.1)
    raise AssertionError(f"condition did not become true within {timeout}s")


class Provider:
    """One controlled parent turn, native call, then its exact model-facing result."""
    def __init__(self):
        self.requests, self.errors, self.result = [], [], None
        self.call, self.tool_name = {}, "claude_code"
        owner = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                try:
                    body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                    owner.requests.append(body)
                    if len(owner.requests) == 1:
                        names = [t["function"]["name"] for t in body.get("tools", [])]
                        assert owner.tool_name in names, names
                        delta = {"tool_calls": [{"index": 0, "id": "native-stream-call", "type": "function",
                            "function": {"name": owner.tool_name, "arguments": json.dumps(owner.call)}}]}
                        reason = "tool_calls"
                    else:
                        results = [m for m in body["messages"] if m["role"] == "tool"]
                        assert results, body
                        owner.result = results[-1]["content"]
                        delta, reason = {"content": "OFFLINE_PARENT_FINISHED"}, "stop"
                    payload = ("".join("data: " + json.dumps(item) + "\n\n" for item in (
                        {"choices": [{"index": 0, "delta": delta, "finish_reason": None}]},
                        {"choices": [{"index": 0, "delta": {}, "finish_reason": reason}]},
                    )) + "data: [DONE]\n\n").encode()
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Content-Length", str(len(payload)))
                    self.end_headers()
                    self.wfile.write(payload)
                except (BrokenPipeError, ConnectionResetError):
                    pass
                except Exception as error:
                    owner.errors.append(repr(error))
                    self.send_error(500, str(error))

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever)
        self.thread.start()

    def models(self):
        return {"providers": {"fixture": {"name": "Offline streaming parent", "auth": "none",
            "api": "openai-chat-completions", "baseUrl": f"http://127.0.0.1:{self.server.server_port}/v1",
            "models": {"offline": {"name": "Offline", "limit": {"context": 128000}, "input": ["text"]}}}}}

    def close(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)
        assert not self.thread.is_alive() and not self.errors, self.errors


class Case:
    def __init__(self, binary, wasm, root, call, mode="build"):
        self.binary, self.root, self.mode = binary, root, mode
        self.home, self.agent, self.project, self.bins, self.fixture = (root / name for name in
            ("home", "agent", "project", "bin", "fixture"))
        for directory in (self.home, self.agent, self.project, self.bins, self.fixture):
            directory.mkdir(parents=True)
        (self.project / "src").mkdir()
        (self.project / "src/sentinel.py").write_text("def sentinel(value):\n    return value == 42\n")
        shutil.copyfile(HERE / "stream_fixture.py", self.bins / "claude")
        (self.bins / "claude").chmod(0o755)
        native = self.agent / "plugins/dev.mimir.claude-code-native"
        native.mkdir(parents=True)
        shutil.copyfile(wasm, native / "plugin.wasm")
        shutil.copyfile(HERE.parent / "native/mimir-plugin.toml", native / "mimir-plugin.toml")
        self.provider = Provider()
        self.provider.call = call
        settings = {"defaultProvider": "fixture", "defaultModel": "offline", "defaultProjectTrust": "always"}
        (self.agent / "settings.json").write_text(json.dumps(settings, indent=2))
        (self.agent / "models.json").write_text(json.dumps(self.provider.models(), indent=2))
        self.env = {"PATH": str(self.bins) + ":" + os.environ["PATH"], "HOME": str(self.home),
            "LANG": "C.UTF-8", "TERM": "xterm-256color", "MIMIR_CODING_AGENT_DIR": str(self.agent),
            "MIMIR_MODELS_PATH": str(self.agent / "catalog.json"), "MIMIR_DISABLE_MODELS_FETCH": "1",
            "NATIVE_FIXTURE_ROOT": str(self.fixture)}
        self.proc = None

    def start(self):
        command = [str(self.binary), "run", "--no-approve", "--mode", self.mode, "--output", "jsonl",
                   "--run-timeout-seconds", "30", "Run the requested offline native stream check once."]
        (self.root / "command.json").write_text(json.dumps({"command": command, "timeout_seconds": 45}, indent=2))
        self.proc = subprocess.Popen(command, cwd=self.project, env=self.env, stdout=subprocess.PIPE,
                                     stderr=subprocess.PIPE, text=True, start_new_session=True)

    def finish(self, cancel=False):
        if cancel:
            await_condition(lambda: (self.fixture / "invocation.json").exists())
            self.proc.send_signal(signal.SIGINT)
        try:
            stdout, stderr = self.proc.communicate(timeout=45)
        finally:
            stop_process(self.proc)
        (self.root / "stdout.jsonl").write_text(stdout)
        (self.root / "stderr").write_text(stderr)
        (self.root / "requests.json").write_text(json.dumps(self.provider.requests, indent=2))
        events = events_from(stdout)
        endings = [e for e in events if e.get("event") == "tool_end" and e.get("name") == self.provider.tool_name]
        assert len(endings) == 1, (stdout, stderr)
        return {"exit": self.proc.returncode, "tool_end": endings[0], "result": self.provider.result,
                "events": events, "invocation": self.invocation()}

    def invocation(self):
        path = self.fixture / "invocation.json"
        return json.loads(path.read_text()) if path.exists() else None

    def public_result(self):
        messages = []
        for path in (self.agent / "sessions").rglob("*.jsonl"):
            if ".trace." in path.name:
                continue
            for line in path.read_text().splitlines():
                message = json.loads(line).get("payload", {})
                if message.get("role") == "toolResult" and message.get("toolName") == self.provider.tool_name:
                    messages.append(message)
        assert len(messages) == 1, messages
        return messages[0]

    def close(self):
        if self.proc is not None:
            stop_process(self.proc)
        self.provider.close()
        invocation = self.invocation()
        if invocation:
            assert not Path(f"/proc/{invocation['pid']}").exists(), f"owned fixture survived: {invocation}"
        assert not (self.home / ".claude/.credentials.json").exists(), "offline test accessed login"


def native_call(**changes):
    return dict({"prompt": PROMPT, "model": "sonnet", "mode": "read", "reasoning_level": "high",
                 "description": "Inspect sentinel logic"}, **changes)


def assert_protocol(invocation, turns=None):
    args = invocation["argv"]
    assert args[args.index("--output-format") + 1] == "stream-json", args
    assert "--verbose" in args and "--include-partial-messages" in args, args
    if turns is None:
        assert "--max-turns" not in args, args
    else:
        assert args[args.index("--max-turns") + 1] == str(turns), args


def headless(binary, wasm, root, report):
    specs = [("defaults", native_call(), "build", (), False),
             ("null-limits", native_call(max_turns=None, timeout_seconds=None), "build", (), False),
             ("explicit-wide-limits", native_call(max_turns=101, timeout_seconds=1801), "build", (), False),
             ("full-build", native_call(mode="full"), "build", (), False),
             ("read-plan", native_call(), "plan", (), False),
             ("resume", native_call(resume=SESSION), "build", (), False),
             ("long-handoff", native_call(prompt=LONG_PROMPT), "build", (), False),
             ("full-plan", native_call(mode="full"), "plan", (), True),
             ("zero-turns", native_call(max_turns=0), "build", (), True),
             ("zero-timeout", native_call(timeout_seconds=0), "build", (), True),
             ("negative-turns", native_call(max_turns=-1), "build", (), True),
             ("overflow-timeout", native_call(timeout_seconds=4294967296), "build", (), True),
             ("malformed-stream", native_call(), "build", ("malformed",), True),
             ("missing-terminal", native_call(), "build", ("missing-result",), True),
             ("timeout-cleanup", native_call(timeout_seconds=1), "build", ("hang",), True),
             ("sigint-cleanup", native_call(), "build", ("hang",), True)]
    for name, call, mode, flags, error in specs:
        case = Case(binary, wasm, root / name, call, mode)
        try:
            for flag in flags:
                (case.fixture / flag).touch()
            case.start()
            item = case.finish(cancel=name == "sigint-cleanup")
            report["cases"].append({"case": name, **item})
            (root / "report.json").write_text(json.dumps(report, indent=2))
            assert item["tool_end"]["is_error"] == error, item
            assert item["exit"] == (1 if name == "sigint-cleanup" else 0), item
            invocation = item["invocation"]
            if name in ("full-plan", "zero-turns", "zero-timeout", "negative-turns", "overflow-timeout"):
                assert invocation is None, f"invalid/admission-failed call spawned CC: {name}"
            else:
                assert invocation, item
                assert_protocol(invocation, turns=101 if "explicit" in name else None)
            if invocation and not error:
                assert invocation["prompt"] == call["prompt"], "submitted native handoff changed"
                args = invocation["argv"]
                assert args[args.index("--tools") + 1] == ("default" if name == "full-build" else "Read,Grep,Glob"), args
                if name == "resume":
                    assert args[args.index("--resume") + 1] == SESSION, args
            if name in ("timeout-cleanup", "sigint-cleanup"):
                assert (case.fixture / "cleaned").exists(), "callback ended without awaited SIGTERM recovery"
            if not error:
                data = report_from(item["result"])
                assert data["result"] == FINAL and data["session_id"] == SESSION, data
                assert not data["is_error"], data
                assert "PRIVATE_THINKING_NOT_FOR_DISPLAY" not in str(item["result"])
            if name == "timeout-cleanup":
                assert report_from(item["result"])["status"] == "Timed out: no result after 1 second", item
            item["passed"] = True
            report["cases"][-1]["passed"] = True
            print("PASS:", name, flush=True)
        finally:
            case.close()


def screenshot(path, cells, columns, rows):
    from PIL import Image, ImageDraw, ImageFont
    font = ImageFont.truetype("/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf", 16)
    image = Image.new("RGB", (columns * 10 + 24, rows * 21 + 24), "#15191f")
    draw = ImageDraw.Draw(image)
    for n, line in enumerate(cells.splitlines()):
        draw.text((12, 12 + n * 21), line, font=font, fill="#e6e9ee")
    path.with_suffix(".txt").write_text(cells)
    image.save(path.with_suffix(".png"))


def tui(binary, wasm, root, report):
    case = Case(binary, wasm, root, native_call())
    (case.fixture / "hold").touch()
    # Unix-domain socket paths are bounded (~108 bytes on Linux); evidence
    # roots deliberately remain descriptive and may exceed that bound.
    sockets = HERE.parent / "target/tui-sockets"
    sockets.mkdir(parents=True, exist_ok=True)
    socket = sockets / (hashlib.sha256(str(root).encode()).hexdigest()[:12] + ".sock")
    base = ["tmux", "-S", str(socket)]
    started = False

    def tmux(*args, check=True):
        result = subprocess.run([*base, *args], text=True, capture_output=True, timeout=15)
        if check:
            assert result.returncode == 0, (args, result.stdout, result.stderr)
        return result

    def capture():
        return tmux("capture-pane", "-p", "-t", "native-check:0.0").stdout

    def wait_text(text, timeout=20):
        try:
            return await_condition(lambda: (cells if text in (cells := capture()) else None), timeout)
        except AssertionError:
            (root / "failure-screen.txt").write_text(capture())
            raise

    observations = {"screenshots": [], "views": [], "passed": False}

    def observe(name, cells, width, height):
        path = root / f"{name}-{width}x{height}"
        screenshot(path, cells, width, height)
        observations["screenshots"].append(str(path.with_suffix(".png")))
        observations["views"].append({"view": name, "viewport": [width, height], "cells": cells})

    try:
        command = shlex.join(["env", "-i", *[f"{key}={value}" for key, value in case.env.items()], str(binary), "--no-approve"])
        (root / "tui-command.json").write_text(json.dumps({"command": command, "viewports": [[100, 32], [60, 22]],
            "transcript_key": "C-t", "tmux_socket": str(socket), "offline_fixture": True}, indent=2))
        tmux("new-session", "-d", "-s", "native-check", "-x", "100", "-y", "32", "-c", str(case.project), command)
        started = True
        tmux("set-option", "-t", "native-check", "remain-on-exit", "on")
        wait_text("offline")
        tmux("send-keys", "-t", "native-check:0.0", "-l", "Perform the offline native stream check.")
        tmux("send-keys", "-t", "native-check:0.0", "Enter")
        await_condition(lambda: (case.fixture / "activity-sent").exists())
        for width, height in ((100, 32), (60, 22)):
            tmux("resize-window", "-t", "native-check:0", "-x", str(width), "-y", str(height))
            time.sleep(.5)  # Let Mimir redraw; tmux reflows the stale frame first.
            running = wait_text("Claude Code running: Inspect sentinel logic")
            observe("running", running, width, height)
            # One row, like a native subagent: no handoff, details, JSON or thinking.
            for hidden in ("Model:", "Activity:", "Scope: src/sentinel.py only.", '{"type"', "PRIVATE_THINKING"):
                assert hidden not in running, (hidden, running)
            tmux("send-keys", "-t", "native-check:0.0", "C-t")
            time.sleep(.5)
            expanded = wait_text("Activity: Reading")
            observe("running-transcript", expanded, width, height)
            assert "Model: Sonnet 5 · high" in expanded, expanded
            assert "Scope: src/sentinel.py only." not in expanded, expanded
            tmux("send-keys", "-t", "native-check:0.0", "Escape")
            time.sleep(.3)
            assert not (case.fixture / "terminal-sent").exists(), "running views captured after completion"
        assert_protocol(case.invocation())
        (case.fixture / "release").touch()
        wait_text("OFFLINE_PARENT_FINISHED")
        for width, height in ((100, 32), (60, 22)):
            tmux("resize-window", "-t", "native-check:0", "-x", str(width), "-y", str(height))
            time.sleep(.5)
            finished = wait_text("Claude Code finished: Inspect sentinel logic")
            observe("finished", finished, width, height)
            assert "Result:" not in finished and "session_id" not in finished, finished
            tmux("send-keys", "-t", "native-check:0.0", "C-t")
            time.sleep(.5)
            expanded = wait_text("Result: The sentinel logic is sound")
            observe("finished-transcript", expanded, width, height)
            assert "Model: Sonnet 5 · high" in expanded, expanded
            tmux("send-keys", "-t", "native-check:0.0", "Escape")
            time.sleep(.3)
        data = report_from(case.provider.result)
        assert data and data["result"] == FINAL and data["session_id"] == SESSION, case.provider.result
        assert not data["is_error"] and data["models"] == ["claude-sonnet-5"], data
        assert "PRIVATE_THINKING_NOT_FOR_DISPLAY" not in str(case.provider.result)
        tmux("send-keys", "-t", "native-check:0.0", "C-c")
        time.sleep(.3)
        tmux("send-keys", "-t", "native-check:0.0", "C-c")
        await_condition(lambda: tmux("display-message", "-p", "-t", "native-check:0.0", "#{pane_dead}").stdout.strip() == "1")
        observations["passed"] = True
        print("PASS: gated TUI at 100x32 and 60x22", root, flush=True)
    finally:
        observations["invocation"] = case.invocation()
        observations["model_result"] = case.provider.result
        report["tui"].append(observations)
        (root / "observations.json").write_text(json.dumps(observations, indent=2))
        if started:
            cells = tmux("capture-pane", "-p", "-t", "native-check:0.0", check=False).stdout
            if cells:
                screenshot(root / "last-screen", cells, len(cells.splitlines()[0]), len(cells.splitlines()))
        (case.fixture / "release").touch()
        if started:
            tmux("send-keys", "-t", "native-check:0.0", "C-c", check=False)
            time.sleep(.2)
            tmux("send-keys", "-t", "native-check:0.0", "C-c", check=False)
            time.sleep(.5)
            tmux("kill-server", check=False)
        (root / "requests.json").write_text(json.dumps(case.provider.requests, indent=2))
        case.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("wasm", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--tui", action="store_true")
    args = parser.parse_args()
    binary, wasm, root = (p.resolve() for p in (args.binary, args.wasm, args.output))
    assert binary.is_file() and wasm.is_file() and "target" in root.parts
    root.mkdir(parents=True, exist_ok=False)
    root.chmod(0o700)
    frozen = root / "plugin.wasm"
    shutil.copyfile(wasm, frozen)
    report = {"binary": str(binary), "binary_sha256": digest(binary), "wasm": str(wasm),
              "wasm_sha256": digest(frozen), "offline_fixture": True, "cases": [], "tui": []}
    try:
        headless(binary, frozen, root, report)
        if args.tui:
            tui(binary, frozen, root / "tui", report)
        report["suite_passed"] = True
    finally:
        (root / "report.json").write_text(json.dumps(report, indent=2))
    print("Evidence:", root, flush=True)


if __name__ == "__main__":
    main()
