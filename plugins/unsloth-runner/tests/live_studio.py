"""Opt-in Studio lifecycle smoke. No model download or GPU inference.

Usage: python3 tests/live_studio.py STUDIO_PYTHON REPOSITORY OUTPUT_ROOT
Uses the existing dependencies and frontend, a private Studio home, and localhost.
"""
import importlib.util
import json
from pathlib import Path
import socket
import subprocess
import sys
import time
import urllib.request

helper = Path(__file__).resolve().parents[1] / "helpers/workbench.py"
spec = importlib.util.spec_from_file_location("workbench", helper)
w = importlib.util.module_from_spec(spec)
spec.loader.exec_module(w)
python, repository, output = sys.argv[1:]
repo = Path(repository).resolve()
root = Path(output).resolve()
root.mkdir(parents=True, exist_ok=False)
with socket.socket() as probe:
    probe.bind(("127.0.0.1", 0))
    port = probe.getsockname()[1]
request = dict(action="launch", id="studio-pilot", name="studio", root=str(root),
               workspace=str(repo / "studio/backend"), port=port,
               argv=[python, str(repo / "studio/backend/run.py"), "--host", "127.0.0.1",
                     "--port", str(port), "--frontend", str(repo / "studio/frontend/dist"),
                     "--no-cloudflare"])
report = {"revision": w.command(["git", "rev-parse", "HEAD"], repo),
          "kind": "live_api", "gpu_inference": False, "port": port}
child = subprocess.Popen([sys.executable, str(helper), json.dumps(request)],
                         start_new_session=True, stdout=subprocess.PIPE,
                         stderr=(root / "launcher.log").open("w"), text=True)
try:
    receipt = json.loads(child.stdout.readline())["started"]
    assert receipt["environment"]["CUDA_VISIBLE_DEVICES"] == ""
    deadline = time.monotonic() + 120
    while time.monotonic() < deadline:
        if child.poll() is not None:
            raise RuntimeError("Studio exited before readiness; inspect private environment logs")
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/healthz", timeout=2) as response:
                report["health_status"] = response.status
                response.read()
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/", timeout=2) as response:
                report["frontend_status"] = response.status
                assert b"<html" in response.read().lower()
            break
        except (OSError, AssertionError):
            time.sleep(.5)
    else:
        raise RuntimeError("Studio did not become ready within 120 seconds")
finally:
    report["cleaned"] = w.cleanup(request)["cleaned"]
    child.wait(timeout=10)
    report["port_released"] = w.port_free(port)
    (root / "report.json").write_text(json.dumps(report, indent=2))
assert report.get("health_status") == 200 and report["frontend_status"] == 200
print(json.dumps(report))
