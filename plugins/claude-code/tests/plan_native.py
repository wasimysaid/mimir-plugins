"""Offline installed native-tool mode policy regression; never reads credentials.

python3 tests/plan_native.py /absolute/mimir /absolute/plugin.wasm /project/target/new-run
Use --expect-plan-failure with the pre-fix artifact to prove full-mode admission
in Plan was not enforced. Fake CC returns immediately and never accesses a model.
"""
import argparse
import hashlib
import http.server
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import threading


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("wasm", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--expect-plan-failure", action="store_true")
    args = parser.parse_args()
    binary, wasm, root = (p.resolve() for p in (args.binary, args.wasm, args.output))
    plugin = Path(__file__).resolve().parents[1]
    assert binary.is_file() and wasm.is_file() and "target" in root.parts
    root.mkdir(parents=True, exist_ok=False)
    report = {"binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
              "wasm_sha256": hashlib.sha256(wasm.read_bytes()).hexdigest(), "cases": []}
    for name, mode, native_mode in (("full-plan", "plan", "full"),
                                     ("full-build", "build", "full"),
                                     ("read-plan", "plan", "read")):
        case = root / name
        home, agent, project, bins = (case / p for p in ("home", "agent", "project", "bin"))
        for directory in (home, agent, project, bins):
            directory.mkdir(parents=True)
        fake = bins / "claude"
        fake.write_text("""#!/usr/bin/python3
import json,pathlib,sys
if '--version' in sys.argv:
 print('offline-native-policy-fixture'); sys.exit(0)
pathlib.Path('native-started').write_text('started')
sys.stdin.read()
print(json.dumps({'type':'result','subtype':'success','is_error':False,
 'result':'offline fixture finished','session_id':'01234567-89ab-cdef-0123-456789abcdef',
 'permission_denials':[], 'usage':{}, 'modelUsage':{}}))
""")
        fake.chmod(0o755)
        package = agent / "plugins/dev.mimir.claude-code-native"
        package.mkdir(parents=True)
        shutil.copyfile(wasm, package / "plugin.wasm")
        shutil.copyfile(plugin / "native/mimir-plugin.toml", package / "mimir-plugin.toml")
        state = {"sent": False, "requests": [], "result": None}

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                state["requests"].append(request)
                if not state["sent"]:
                    assert "claude_code" in [tool["function"]["name"] for tool in request["tools"]]
                    state["sent"] = True
                    delta = {"tool_calls": [{"index": 0, "id": "native-policy", "type": "function",
                        "function": {"name": "claude_code", "arguments": json.dumps({
                            "prompt": "offline native mode regression", "mode": native_mode,
                            "timeout_seconds": 5,
                        })}}]}
                    stop = "tool_calls"
                else:
                    results = [message for message in request["messages"] if message["role"] == "tool"]
                    if results:
                        state["result"] = results[-1]["content"]
                    delta, stop = {"content": "NATIVE_MODE_TEST_COMPLETE"}, "stop"
                body = ("".join("data: " + json.dumps(item) + "\n\n" for item in (
                    {"choices": [{"index": 0, "delta": delta, "finish_reason": None}]},
                    {"choices": [{"index": 0, "delta": {}, "finish_reason": stop}]},
                )) + "data: [DONE]\n\n").encode()
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        (agent / "settings.json").write_text(json.dumps({
            "defaultProvider": "fixture", "defaultModel": "offline", "defaultProjectTrust": "always",
        }))
        (agent / "models.json").write_text(json.dumps({"providers": {"fixture": {
            "name": "Offline policy regression", "baseUrl": f"http://127.0.0.1:{server.server_port}/v1",
            "api": "openai-chat-completions", "auth": "none", "models": {"offline": {
                "name": "offline", "limit": {"context": 32000}, "input": ["text"],
            }},
        }}}))
        env = {"PATH": str(bins) + ":/usr/bin:/bin", "HOME": str(home), "LANG": "C.UTF-8",
               "MIMIR_CODING_AGENT_DIR": str(agent), "MIMIR_MODELS_PATH": str(agent / "catalog.json"),
               "MIMIR_DISABLE_MODELS_FETCH": "1"}
        command = [str(binary), "run", "--no-approve", "--mode", mode, "--output", "jsonl",
                   "--run-timeout-seconds", "30", "Run the requested offline native mode check once."]
        proc = subprocess.Popen(command, cwd=project, env=env, stdin=subprocess.PIPE,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                                start_new_session=True)
        try:
            try:
                stdout, stderr = proc.communicate(input="", timeout=45)
            except subprocess.TimeoutExpired:
                proc.send_signal(signal.SIGINT)
                try:
                    stdout, stderr = proc.communicate(timeout=15)
                except subprocess.TimeoutExpired:
                    proc.send_signal(signal.SIGTERM)
                    stdout, stderr = proc.communicate(timeout=10)
                raise AssertionError(f"offline policy check timed out: {case}")
        finally:
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait(timeout=5)
            server.shutdown()
            server.server_close()
            thread.join(timeout=5)
        (case / "stdout.jsonl").write_text(stdout)
        (case / "stderr").write_text(stderr)
        (case / "requests.json").write_text(json.dumps(state["requests"], indent=2))
        events = [json.loads(line) for line in stdout.splitlines() if line.startswith("{")]
        endings = [event for event in events if event.get("event") == "tool_end" and event.get("name") == "claude_code"]
        assert proc.returncode == 0 and len(endings) == 1 and state["result"] is not None, (stdout, stderr)
        spawned = (project / "native-started").exists()
        expected_error = mode == "plan" and native_mode == "full"
        passed = (not spawned and endings[0]["is_error"] and "Plan mode" in str(state["result"])) if expected_error else (spawned and not endings[0]["is_error"])
        item = {"case": name, "passed": bool(passed), "spawned": spawned,
                "tool_end": endings[0], "tool_result": state["result"]}
        report["cases"].append(item)
        (root / "report.json").write_text(json.dumps(report, indent=2))
        print(name, "passed" if passed else "FAILED", flush=True)
    failed = [item["case"] for item in report["cases"] if not item["passed"]]
    if args.expect_plan_failure:
        assert failed == ["full-plan"], f"unexpected baseline outcome: {failed}"
        assert report["cases"][0]["spawned"], "baseline did not reproduce native full-mode admission in Plan"
    else:
        assert not failed, f"native mode policy failed: {failed}; evidence: {root}"


if __name__ == "__main__":
    main()
