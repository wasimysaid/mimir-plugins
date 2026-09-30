import importlib.util
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import time
import unittest
import urllib.request

FILE = Path(__file__).resolve().parents[1] / "helpers/workbench.py"
spec = importlib.util.spec_from_file_location("workbench", FILE)
w = importlib.util.module_from_spec(spec)
spec.loader.exec_module(w)

class WorkbenchTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.request = {"id":"test", "root":str(self.root / "task"), "name":"studio"}

    def test_artifact_errors_identify_path_and_reason(self):
        root = Path(self.request["root"])
        root.mkdir()
        artifact = root / "proof.log"
        artifact.write_text("passed")
        def check(path):
            return w.main(dict(self.request, action="artifact", path=str(path)))
        self.assertEqual(check(artifact)["size"], 6)
        for path, reason in [("proof.log", "relative"), (root / "missing.log", "not an existing regular file"), (self.root / "outside.log", "outside evidence_root")]:
            with self.subTest(path=path):
                with self.assertRaisesRegex(ValueError, reason) as error:
                    check(path)
                self.assertIn(str(path), str(error.exception))
        artifact.write_text("")
        with self.assertRaisesRegex(ValueError, "empty"):
            check(artifact)
        outside = self.root / "outside.log"
        outside.write_text("passed")
        link = root / "escape.log"
        link.symlink_to(outside)
        with self.assertRaisesRegex(ValueError, "outside evidence_root"):
            check(link)

    def test_worktree_preserves_source_and_dirty_task(self):
        repo = self.root / "repo"
        repo.mkdir()
        def git(*args):
            return w.command(["git", *args], repo)
        git("init", "-q")
        git("config", "user.name", "Test")
        git("config", "user.email", "test@example.invalid")
        (repo / "file").write_text("initial")
        git("add", "file")
        git("commit", "-qm", "initial")
        req = dict(self.request, repository=str(repo), reference="HEAD")
        result = w.prepare(req)
        self.assertEqual(result["revision"], git("rev-parse", "HEAD"))
        (Path(result["workspace"]) / "file").write_text("unfinished")
        with self.assertRaisesRegex(ValueError, "dirty"):
            w.prepare(req)
        self.assertEqual((repo / "file").read_text(), "initial")
        self.assertEqual((Path(result["workspace"]) / "file").read_text(), "unfinished")

    def test_owned_environment_and_cleanup(self):
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        req = dict(self.request, action="launch", workspace=str(self.root), port=port, argv=[sys.executable, "-m", "http.server", str(port), "--bind", "127.0.0.1"], gpu="GPU-test")
        child = subprocess.Popen([sys.executable, str(FILE), json.dumps(req)], start_new_session=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        def finish():
            if child.poll() is None:
                os.killpg(child.pid, signal.SIGKILL)
            child.communicate(timeout=10)
        self.addCleanup(finish)
        receipt = json.loads(child.stdout.readline())["started"]
        self.assertEqual(receipt["identity"]["uid"], os.getuid())
        self.assertEqual(receipt["environment"]["CUDA_VISIBLE_DEVICES"], "GPU-test")
        deadline = time.monotonic() + 5
        while w.port_free(port) and time.monotonic() < deadline:
            time.sleep(0.05)
        self.assertFalse(w.port_free(port))
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/") as response:
            self.assertEqual(response.status, 200)
            response.read()
        cleaned = w.cleanup(req)
        self.assertTrue(cleaned["cleaned"])
        self.assertTrue(w.port_free(port))
        child.communicate(timeout=10)

    def test_pid_reuse_or_foreign_identity_is_not_killed(self):
        identity = w.proc(os.getpid())
        root = w.root_for(self.request) / "environments/studio"
        identity["start"] = "different"
        w.atomic_json(root / "process.json", {"identity":identity,"port":None,"cleaned":False})
        with self.assertRaisesRegex(ValueError, "identity"):
            w.cleanup(self.request)
        self.assertIsNotNone(w.proc(os.getpid()))

    def test_artifacts_are_owned_nonempty_files(self):
        root = w.root_for(self.request)
        (root / "proof.json").write_text('{"passed":true}')
        self.assertGreater(w.main(dict(self.request, action="artifact", path=str(root / "proof.json")))["size"], 0)
        (root / "escape").symlink_to(FILE)
        with self.assertRaises(ValueError):
            w.main(dict(self.request, action="artifact", path=str(root / "escape")))

    def test_override_cannot_replace_isolation_or_store_credentials(self):
        for overrides in ({"HOME":"/tmp"}, {"CUDA_VISIBLE_DEVICES":"all"}, {"API_KEY":"example"}):
            with self.assertRaises(ValueError):
                w.environment(dict(self.request, env=overrides))

if __name__ == "__main__":
    unittest.main()
