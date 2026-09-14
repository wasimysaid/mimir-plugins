#!/usr/bin/env python3
"""Test-only real-Mimir ACP driver and scripted OpenAI-compatible provider.

No renderer, credentials, third-party Python packages, or simulated ACP updates.
Use a fresh run directory for each binary/client pair. See acp-evidence.md.
"""

import argparse
import collections
import hashlib
import http.server
import json
import os
from pathlib import Path
import queue
import re
import shlex
import signal
import subprocess
import sys
import threading
import time
import urllib.parse
import urllib.request

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
MANIFEST = json.loads((HERE / "acp-scenarios.json").read_text())
DEADLINE = 30
MARKER = re.compile(r"\[acp-evidence:([a-z-]+)\]")
PRIVATE = "PRIVATE_REASONING_SENTINEL_6b28"


def dump(path, value):
    path.write_text(json.dumps(value, indent=2, ensure_ascii=False) + "\n")


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def source_manifest(repo):
    """Hash every tracked and nonignored untracked file, including deletions.

    Symlinks hash their link text, never content outside the repository.
    The inventory is a point-in-time snapshot, not a build attestation.
    """
    paths = subprocess.check_output(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"], cwd=repo)
    files = {}
    for name in sorted(set(os.fsdecode(path) for path in paths.split(b"\0") if path)):
        path = repo / name
        if path.is_symlink():
            files[name] = {"symlink_sha256": hashlib.sha256(os.fsencode(os.readlink(path))).hexdigest()}
        elif path.is_file():
            files[name] = {"sha256": digest(path), "executable": bool(path.stat().st_mode & 0o111)}
        elif not path.exists():
            files[name] = {"deleted": True}
        else:
            raise ValueError(f"unsupported source entry: {name}")
    return files



def sanitize(value, root):
    if isinstance(value, dict):
        return {key: "[REDACTED]" if re.search(
            r"(?i)^(authorization|api[_-]?key|token|password|secret|env)$", key
        ) else sanitize(item, root) for key, item in value.items()}
    if isinstance(value, list):
        return [sanitize(item, root) for item in value]
    if isinstance(value, str):
        value = value.replace(str(root), "$RUN").replace(str(REPO), "$REPO")
        return re.sub(r"(?i)Bearer\s+\S+|sk-[A-Za-z0-9_-]{12,}", "[REDACTED]", value)
    return value


class Trace:
    def __init__(self, root, name):
        self.root = root
        self.lock = threading.Lock()
        self.stream = (root / name).open("x", buffering=1)
        self.sequence = 0

    def record(self, direction, value):
        with self.lock:
            self.sequence += 1
            self.stream.write(json.dumps({"sequence": self.sequence,
                "direction": direction, "message": sanitize(value, self.root)},
                ensure_ascii=False) + "\n")


def prepare(args):
    root = args.root
    root.mkdir(parents=True, exist_ok=False)
    for name in ("home", "agent", "workspace"):
        (root / name).mkdir()
    provider = f"http://127.0.0.1:{args.port}"
    dump(root / "agent/settings.json", {
        "defaultProvider": "evidence", "defaultModel": "offline-a",
        "classifier": {"provider": "missing-classifier", "model": "missing"}})
    dump(root / "agent/models.json", {"providers": {"evidence": {
        "name": "Local evidence", "baseUrl": provider + "/v1",
        "api": "openai-chat-completions", "auth": "none", "models": {
            model: {"name": model, "limit": {"context": 128000}, "input": ["text"]}
            for model in ("offline-a", "offline-b")}}}})
    (root / "workspace/sample.txt").write_text("Copper otter: draft.\nSecond line remains.\n")
    (root / "workspace/large.txt").write_text("".join(
        f"{index:03d}: UTF-8 café 日本語 — useful bounded diagnostic text.\n"
        for index in range(1, 401)))
    if args.rich_tools:
        plugin = root / "agent/plugins/dev.mimir.evidence-catalog"
        plugin.mkdir(parents=True)
        (plugin / "mimir-plugin.toml").write_text('manifest_version = 1\nid = "dev.mimir.evidence-catalog"\n'
            'version = "0.0.0"\nartifact = "plugin.wasm"\n')
        (plugin / "plugin.wasm").write_bytes((REPO / "crates/mimir-plugin/src/tool_catalog_guest.wasm").read_bytes())
        dump(root / "agent/mcp.json", {"mcpServers": {"evidence": {
            "command": sys.executable, "args": [str(HERE / "acp-rich-mcp.py")]}}})
    dump(root / "source-files.json", source_manifest(REPO))

    metadata = {"binary": str(args.binary), "binary_sha256": digest(args.binary),
        "mimir_revision": subprocess.check_output(
            ["git", "rev-parse", "HEAD"], cwd=REPO, text=True).strip(),
        "source_files_sha256": digest(root / "source-files.json"),
        "runner_sha256": digest(Path(__file__)), "manifest_sha256": digest(HERE / "acp-scenarios.json"),
        "clients": MANIFEST["clients"], "provider": provider,
        "python": sys.version.split()[0], "label": args.label}
    dump(root / "metadata.json", metadata)
    command = [sys.executable, str(Path(__file__).resolve()), "agent", "--root", str(root)]
    print(json.dumps({"command": shlex.join(command), "cwd": str(root / "workspace"),
                      "provider": provider, "metadata": str(root / "metadata.json")}))


def sse(delta, reason):
    frames = [{"choices": [{"index": 0, "delta": delta, "finish_reason": None}]},
              {"choices": [{"index": 0, "delta": {}, "finish_reason": reason}]}]
    return "".join("data: " + json.dumps(frame) + "\n\n" for frame in frames) + "data: [DONE]\n\n"


class Provider(http.server.ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, root):
        metadata = json.loads((root / "metadata.json").read_text())
        port = urllib.parse.urlparse(metadata["provider"]).port
        super().__init__(("127.0.0.1", port), ProviderHandler)
        self.trace = Trace(root, "provider.ndjson")
        self.condition = threading.Condition()
        self.requests = []
        self.attempts = collections.Counter()
        self.release = threading.Event()


class ProviderHandler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def respond(self, status, body, content_type="application/json"):
        data = body.encode()
        try:
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
        except (BrokenPipeError, ConnectionResetError):
            pass  # A cancelled real request may have disconnected.

    def do_GET(self):
        parsed = urllib.parse.urlparse(self.path)
        if parsed.path != "/barrier":
            self.respond(404, "{}")
            return
        params = urllib.parse.parse_qs(parsed.query)
        name = params.get("scenario", [""])[0]
        count = int(params.get("count", ["1"])[0])
        with self.server.condition:
            ok = self.server.condition.wait_for(lambda: sum(
                row["scenario"] == name for row in self.server.requests) >= count, DEADLINE)
            rows = [row for row in self.server.requests if row["scenario"] == name]
        self.respond(200 if ok else 408, json.dumps(rows))

    def do_POST(self):
        if self.path == "/release":
            self.server.release.set()
            self.respond(200, "{}")
            return
        if self.path != "/v1/chat/completions":
            self.respond(404, "{}")
            return
        length = int(self.headers.get("Content-Length", "0"))
        if not 0 < length <= 4 * 1024 * 1024:
            self.respond(413, "{}")
            return
        body = json.loads(self.rfile.read(length))
        messages = body["messages"]
        selected = None
        for index, message in enumerate(messages):
            if message["role"] == "user":
                match = MARKER.search(json.dumps(message.get("content")))
                if match:
                    selected = (index, match[1])
        if selected is None or selected[1] not in MANIFEST["scenarios"]:
            self.respond(400, '{"error":{"message":"missing known evidence scenario"}}')
            return
        index, name = selected
        scene = MANIFEST["scenarios"][name]
        step = sum(message["role"] == "tool" for message in messages[index + 1:])
        with self.server.condition:
            self.server.attempts[(name, index, step)] += 1
            attempt = self.server.attempts[(name, index, step)]
            row = {"scenario": name, "step": step, "attempt": attempt,
                   "model": body["model"], "tool_results": step}
            if name == "compression-check":
                row["checkpoint_present"] = "History processor:" in json.dumps(messages)

            self.server.requests.append(row)
            self.server.trace.record("request", row)  # Never save private provider prompts.
            self.server.condition.notify_all()
        if scene.get("hold") and not self.server.release.wait(120):
            self.respond(504, '{"error":{"message":"held request deadline"}}')
            return
        if scene.get("fail_first") and attempt == 1:
            self.respond(500, '{"error":{"message":"deterministic retry fixture"}}')
            return
        if step < len(scene["steps"]):
            tool = scene["steps"][step]
            available = {tool["function"]["name"] for tool in body.get("tools", [])}
            if tool["name"] not in available:
                self.respond(400, '{"error":{"message":"required fixture tool unavailable"}}')
                return
            delta = {"tool_calls": [{"index": 0, "id": f"evidence-call-{step}",
                "type": "function", "function": {"name": tool["name"],
                "arguments": json.dumps(tool["arguments"])}}]}
            reason = "tool_calls"
        else:
            assert scene["answer"] is not None, "terminal submit must not request another model turn"
            delta = {"content": scene["answer"].format(model=body["model"]) * scene.get("repeat", 1),
                     "reasoning_content": PRIVATE}
            reason = "stop"
        self.respond(200, sse(delta, reason), "text/event-stream")


def serve(args):
    server = Provider(args.root)
    print(json.dumps({"ready": server.server_address}), flush=True)
    try:
        server.serve_forever()
    finally:
        server.release.set()
        server.server_close()


def agent(args):
    root = args.root
    metadata = json.loads((root / "metadata.json").read_text())
    binary = Path(metadata["binary"])
    if digest(binary) != metadata["binary_sha256"]:
        raise RuntimeError("binary changed: prepare a fresh evidence directory")
    trace = Trace(root, f"acp-{os.getpid()}.ndjson")
    env = {"HOME": str(root / "home"), "PATH": "/usr/bin:/bin",
           "MIMIR_CODING_AGENT_DIR": str(root / "agent"),
           "MIMIR_MODELS_PATH": str(root / "unused-catalog.json"),
           "MIMIR_DISABLE_MODELS_FETCH": "1", "MIMIR_HYPERLINKS": "0", "NO_COLOR": "1"}
    child = subprocess.Popen([str(binary), "acp"], cwd=root / "workspace", env=env,
                             stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                             stderr=subprocess.PIPE, start_new_session=True)

    def copy_lines(source, target, direction):
        try:
            for line in source:
                value = json.loads(line) if direction != "stderr" else {"text": line.decode(errors="replace")}
                trace.record(direction, value)
                if target:
                    target.write(line)
                    target.flush()
        except BrokenPipeError:
            pass
        finally:
            if direction == "client":
                child.stdin.close()

    def stop(*_):
        if child.poll() is None:
            os.killpg(child.pid, signal.SIGTERM)

    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGINT, stop)
    threading.Thread(target=copy_lines, args=(sys.stdin.buffer, child.stdin, "client"), daemon=True).start()
    threading.Thread(target=copy_lines, args=(child.stderr, None, "stderr"), daemon=True).start()
    try:
        copy_lines(child.stdout, sys.stdout.buffer, "agent")
        return child.wait(timeout=DEADLINE)
    finally:
        stop()


class Acp:
    def __init__(self, root):
        self.child = subprocess.Popen([sys.executable, __file__, "agent", "--root", str(root)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.messages = queue.Queue()
        self.frames = []
        self.next_id = 0
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        for line in self.child.stdout:
            self.messages.put(json.loads(line))
        self.messages.put(None)

    def send(self, method, params, notification=False):
        self.next_id += 1
        frame = {"jsonrpc": "2.0", "method": method, "params": params}
        if not notification:
            frame["id"] = self.next_id
        self.child.stdin.write(json.dumps(frame) + "\n")
        self.child.stdin.flush()
        return self.next_id

    def response(self, request):
        deadline = time.monotonic() + DEADLINE
        while True:
            frame = self.messages.get(timeout=max(0, deadline - time.monotonic()))
            assert frame is not None, "ACP process exited before response"
            self.frames.append(frame)
            assert PRIVATE not in json.dumps(frame), "private reasoning leaked"
            assert not ("method" in frame and "id" in frame), f"unexpected client request: {frame}"
            if frame.get("id") == request:
                assert "error" not in frame, frame
                return frame["result"]

    def call(self, method, params):
        return self.response(self.send(method, params))

    def prompt(self, session, name):
        return self.send("session/prompt", {"sessionId": session,
            "prompt": [{"type": "text", "text": name if name.startswith("/") else f"[acp-evidence:{name}]"}]})

    def close(self):
        if self.child.stdin.closed:
            return
        self.child.stdin.close()
        try:
            assert self.child.wait(timeout=DEADLINE) == 0
        finally:
            if self.child.poll() is None:
                self.child.terminate()
                self.child.wait(timeout=DEADLINE)


def cards(frames):
    starts = collections.Counter()
    ends = collections.Counter()
    statuses = {}
    for frame in frames:
        update = frame.get("params", {}).get("update", {})
        kind = update.get("sessionUpdate")
        if kind == "tool_call":
            starts[update["toolCallId"]] += 1
        if kind == "tool_call_update":
            assert starts[update["toolCallId"]] == 1, "progress/update preceded its start"
            assert ends[update["toolCallId"]] == 0, "late update after terminal state"

        if kind in ("tool_call", "tool_call_update") and update.get("status") in ("completed", "failed"):
            ends[update["toolCallId"]] += 1
            assert starts[update["toolCallId"]] == 1, "terminal update preceded its start"
            statuses[update["toolCallId"]] = update["status"]
    assert starts == ends, {"starts": dict(starts), "terminal_states": dict(ends)}
    assert all(count == 1 for count in starts.values()), f"duplicate invocation IDs: {starts}"
    return {"cards": len(starts), "terminal_states": sum(ends.values()), "statuses": statuses}


def updates(frames):
    return [frame["params"]["update"] for frame in frames if frame.get("method") == "session/update"]


def public_text(frames):
    return "".join(item["content"]["text"] for item in updates(frames)
                   if item["sessionUpdate"] == "agent_message_chunk")


def durable_public_messages(frames):
    """Validate every message ID, but compare only durable agent messages on replay."""
    messages = collections.defaultdict(str)
    for item in updates(frames):
        kind = item["sessionUpdate"]
        if kind in ("agent_message_chunk", "user_message_chunk"):
            identity = item.get("messageId")
            assert isinstance(identity, str) and identity, "public message is missing its identity"
            if kind == "agent_message_chunk" and not identity.startswith("notice:"):
                messages[identity] += item["content"].get("text", "")
    return dict(messages)


def assert_metadata_matches_listing(frames, listing, sid):
    pushed = {}
    for frame in frames:
        params = frame.get("params", {})
        item = params.get("update", {})
        if params.get("sessionId") == sid and item.get("sessionUpdate") == "session_info_update":
            pushed.update({key: item[key] for key in ("title", "updatedAt") if key in item})
    assert pushed, "no durable session metadata was pushed"
    listed = next(item for item in listing["sessions"] if item["sessionId"] == sid)
    for key in ("title", "updatedAt"):
        assert pushed.get(key) == listed.get(key), {"pushed": pushed, "listed": listed}
    return pushed



def compress(acp, sid):
    # Text-only completed turns avoid model-controlled summarizer decisions.
    for _ in range(7):
        assert acp.response(acp.prompt(sid, "compression-seed"))["stopReason"] == "end_turn"
    before = next(item["used"] for item in reversed(updates(acp.frames)) if item["sessionUpdate"] == "usage_update")
    start = len(acp.frames)
    assert acp.response(acp.prompt(sid, "/compress"))["stopReason"] == "end_turn"
    frames = acp.frames[start:]
    assert cards(frames)["cards"] == 0
    text = public_text(frames)
    assert text.count("Compressing context…") == text.count("Context compressed.") == 1, text
    changed = updates(frames)
    applied = next(i for i, item in enumerate(changed) if item.get("content", {}).get("text", "").strip() == "Context compressed.")
    after = next(item["used"] for item in reversed(changed[applied + 1:]) if item["sessionUpdate"] == "usage_update")
    assert 0 < after < before, (before, after)
    assert "History processor:" not in json.dumps(frames)
    return {"before": before, "after": after, "housekeeping_cards": 0}



def check(args):
    root = args.root
    metadata = json.loads((root / "metadata.json").read_text())
    acp = Acp(root)
    results = {}
    try:
        init = acp.call("initialize", {"protocolVersion": 1, "clientCapabilities": {}})
        assert init["protocolVersion"] == 1
        session = acp.call("session/new", {"cwd": str(root / "workspace"), "mcpServers": []})
        sid = session["sessionId"]
        for name in args.scenarios.split(","):
            if name == "proposal":
                acp.call("session/set_config_option", {"sessionId": sid, "configId": "mimir.mode", "value": "mode-plan"})
            compression = compress(acp, sid) if name == "compression" else None

            start = len(acp.frames)
            if name == "model":
                options = {item["id"]: item for item in session["configOptions"]}
                assert "model" in options, f"missing standard model config ID: {list(options)}"
                values = options["model"]["options"]
                selected = next(item["value"] for item in values if item["value"] == "offline-b")
                acp.call("session/set_config_option", {"sessionId": sid, "configId": "model", "value": selected})
            response = acp.response(acp.prompt(sid, "compression-check" if compression else name))
            assert response["stopReason"] == "end_turn", response
            frames = acp.frames[start:]
            result = cards(frames)
            assert result["cards"] == len(MANIFEST["scenarios"][name]["steps"]), result
            expected_status = "failed" if name == "failure" else "completed"
            assert all(status == expected_status for status in result["statuses"].values()), result
            if name == "native":
                assert (root / "workspace/sample.txt").read_text() == MANIFEST["scenarios"][name]["steps"][1]["arguments"]["content"]
                assert '"type": "diff"' in json.dumps(frames), "missing native full-file diff"
            text = public_text(frames)
            answer = MANIFEST["scenarios"][name]["answer"]
            if answer is not None:
                answer = answer.format(model="offline-b" if name == "model" else "offline-a")
                assert text.count(answer) == 1, {"scene": name, "answer_count": text.count(answer), "text": text}
            else:
                assert not text, "proposal must not duplicate its document in assistant text"
            if name == "proposal":
                plans = [item for item in updates(frames) if item["sessionUpdate"] == "plan"]
                assert len(plans) == 1 and plans[0]["entries"] == [{"content": "Implement and verify", "priority": "medium", "status": "pending"}], plans
                documents = [block["content"]["resource"] for item in updates(frames) for block in item.get("content", [])
                    if isinstance(block, dict) and block.get("type") == "content" and block["content"].get("type") == "resource"]
                assert len(documents) == 1 and "## Requirements" in documents[0]["text"]
                result["proposal_documents"] = 1
                result["plan_entries"] = plans[0]["entries"]
            if name == "plugin":
                tool_updates = [item for item in updates(frames) if item["sessionUpdate"] in ("tool_call", "tool_call_update")]
                assert all(item.get("title") == "Guest GuestEcho" for item in tool_updates), tool_updates
                result["authored_title"] = "Guest GuestEcho"
            if name == "mcp":
                kinds = [block["content"]["type"] for item in updates(frames) for block in item.get("content", [])
                    if isinstance(block, dict) and block.get("type") == "content"]
                assert all(kind in kinds for kind in ("image", "resource", "resource_link")), kinds
                result["rich_content_types"] = sorted(set(kinds))
            if name == "retry":
                assert text.count("Provider request interrupted; retrying (1/1).") == 1, text
            if compression:
                with urllib.request.urlopen(metadata["provider"] + "/barrier?scenario=compression-check", timeout=DEADLINE + 1) as stream:
                    assert json.load(stream)[-1]["checkpoint_present"]
                result["usage"] = compression
            if name == "model":
                with urllib.request.urlopen(metadata["provider"] + "/barrier?scenario=model", timeout=DEADLINE + 1) as stream:
                    requests = json.load(stream)
                assert requests[-1]["model"] == "offline-b", requests
                result["actual_provider_model"] = requests[-1]["model"]
            results[name] = result
        # The provider-request barrier proves work is active before cancelling.
        prompt = acp.prompt(sid, "hold")
        with urllib.request.urlopen(metadata["provider"] + "/barrier?scenario=hold", timeout=DEADLINE + 1):
            pass
        acp.send("session/cancel", {"sessionId": sid}, notification=True)
        assert acp.response(prompt)["stopReason"] == "cancelled"
        cancel_end = len(acp.frames)
        urllib.request.urlopen(urllib.request.Request(metadata["provider"] + "/release", data=b""), timeout=DEADLINE).close()
        assert acp.response(acp.prompt(sid, "recovery"))["stopReason"] == "end_turn"
        assert "Held request released" not in json.dumps(acp.frames[cancel_end:]), "late cancelled output"
        results["cancel_recovery"] = {"stop_reason": "cancelled", "dependent_turn": "end_turn"}
        results["all_live_turns"] = cards(acp.frames)
        live_messages = durable_public_messages(acp.frames)
        listing = acp.call("session/list", {"cwd": str(root / "workspace")})
        results["session_metadata"] = assert_metadata_matches_listing(acp.frames, listing, sid)
        results["public_message_count"] = len(live_messages)
        if args.replay:
            live = results["all_live_turns"]
            acp.close()
            acp = Acp(root)
            acp.call("initialize", {"protocolVersion": 1, "clientCapabilities": {}})
            lifecycle = {"sessionId": sid, "cwd": str(root / "workspace"), "mcpServers": []}
            start = len(acp.frames)
            acp.call("session/load", lifecycle)
            replay = cards(acp.frames[start:])
            replay_messages = durable_public_messages(acp.frames[start:])
            assert replay_messages, "load returned no durable public messages"
            assert all(live_messages.get(identity) == text for identity, text in replay_messages.items()), "message identities or public text changed during replay"
            assert replay["cards"] == live["cards"], {"live": live, "replay": replay}
            replay_ids = set(replay["statuses"])
            start = len(acp.frames)
            assert acp.response(acp.prompt(sid, "large"))["stopReason"] == "end_turn"
            continued = cards(acp.frames[start:])
            assert continued["cards"] == 1
            assert replay_ids.isdisjoint(continued["statuses"]), "loaded invocation ID reused by live call"
            acp.call("session/close", {"sessionId": sid})
            start = len(acp.frames)
            acp.call("session/resume", lifecycle)
            public = {"agent_message_chunk", "user_message_chunk", "tool_call", "tool_call_update"}
            assert not any(frame.get("params", {}).get("update", {}).get("sessionUpdate") in public
                           for frame in acp.frames[start:]), "resume replayed public history"
            results["load_resume"] = {"replayed_cards": replay["cards"], "replayed_messages": len(replay_messages), "stable_message_ids": True, "fresh_live_id": True, "silent_resume": True}
        dump(root / "check.json", {"passed": True, "results": results,
            "remaining_matrix": MANIFEST["remaining_matrix"]})
        print(json.dumps(results, indent=2))
    finally:
        acp.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("prepare", "serve", "agent", "check"))
    parser.add_argument("--root", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--binary", type=lambda value: Path(value).resolve(), default=REPO / "target/debug/mimir")
    parser.add_argument("--port", type=int, default=19280)
    parser.add_argument("--label", default="unlabelled")
    parser.add_argument("--rich-tools", action="store_true", help="install actual SDK catalog guest and local rich MCP server")
    parser.add_argument("--scenarios", default="native,large,failure,retry,model")
    parser.add_argument("--replay", action="store_true", help="also check restart/load/live IDs and silent resume")
    args = parser.parse_args()
    if not args.root.is_relative_to(REPO):
        parser.error("evidence directory must be inside this worktree")
    return globals()[args.command](args)


if __name__ == "__main__":
    sys.exit(main())
