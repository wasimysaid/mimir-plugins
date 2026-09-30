"""Opt-in disposable draft-PR lifecycle test on the authenticated user's fork.

Usage: python3 tests/live_publication.py OWNER/REPOSITORY OUTPUT_ROOT
Creates one marker commit/topic branch and draft PR, then closes that PR and
deletes only that topic branch. Never targets the upstream repository.
"""
import json
from pathlib import Path
import subprocess
import sys
import uuid

repository, output = sys.argv[1:]
root = Path(output).resolve()
root.mkdir(parents=True, exist_ok=False)

def api(path, method="GET", data=None):
    argv = ["gh", "api", path, "--method", method]
    if data is not None:
        argv += ["--input", "-"]
    p = subprocess.run(argv, input=json.dumps(data) if data is not None else None,
                       text=True, capture_output=True, check=True)
    return json.loads(p.stdout) if p.stdout.strip() else None

viewer = api("user")["login"]
repo = api("repos/" + repository)
assert repo["fork"] and repo["owner"]["login"] == viewer, "Requires your own fork"
branch = "workbench-pilot-" + uuid.uuid4().hex[:12]
base = api("repos/" + repository + "/commits/" + repo["default_branch"])
prefix = "repos/" + repository
report = {"repository": repository, "branch": branch, "base": base["sha"], "draft": True}
pr = None
created = False
try:
    tree = api(prefix + "/git/trees", "POST", {
        "base_tree": base["commit"]["tree"]["sha"],
        "tree": [{"path": ".workbench-pilot/" + branch + ".txt", "mode": "100644",
                  "type": "blob", "content": "Disposable workbench publication lifecycle test.\n"}]})
    commit = api(prefix + "/git/commits", "POST", {
        "message": "test: disposable workbench publication pilot", "tree": tree["sha"],
        "parents": [base["sha"]]})
    report["revision"] = commit["sha"]
    api(prefix + "/git/refs", "POST", {"ref": "refs/heads/" + branch, "sha": commit["sha"]})
    created = True
    pr = api(prefix + "/pulls", "POST", {
        "title": "[Workbench pilot] Disposable publication lifecycle check",
        "head": branch, "base": repo["default_branch"], "draft": True,
        "body": "Automated validation of the Unsloth Workbench publication path on the owner's fork.\n\nNo product change; this test closes its own PR and deletes its own branch after checking exact-head reconciliation."})
    report["url"] = pr["html_url"]
    matches = api(prefix + "/pulls?state=open&head=" + viewer + ":" + branch)
    assert len(matches) == 1 and matches[0]["head"]["sha"] == commit["sha"]
    report["exact_head_reconciled"] = True
finally:
    if pr:
        closed = api(prefix + "/pulls/" + str(pr["number"]), "PATCH", {"state": "closed"})
        report["closed"] = closed["state"] == "closed"
    if created:
        api(prefix + "/git/refs/heads/" + branch, "DELETE")
        report["branch_deleted"] = True
    (root / "report.json").write_text(json.dumps(report, indent=2))
print(json.dumps(report))
