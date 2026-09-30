"""Linux process/filesystem boundary for the WASM workbench. No agent loop or ledger."""
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import time


def command(argv, cwd=None):
    result = subprocess.run(argv, cwd=cwd, text=True, capture_output=True)
    if result.returncode:
        raise RuntimeError(f"{argv[0]} failed (exit {result.returncode}); inspect the checkout/configuration")
    return result.stdout.strip()


def atomic_json(path, value):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    temp = path.with_name(path.name + f".{os.getpid()}.tmp")
    with temp.open("x") as stream:
        os.chmod(temp, 0o600)
        json.dump(value, stream)
    os.replace(temp, path)


def proc(pid):
    try:
        root = Path(f"/proc/{int(pid)}")
        fields = (root / "stat").read_text().rsplit(")", 1)[1].split()
        return {"pid": int(pid), "uid": root.stat().st_uid,
                "start": fields[19], "group": int(fields[2]), "state": fields[0],
                "boot": Path("/proc/sys/kernel/random/boot_id").read_text().strip()}
    except (FileNotFoundError, ProcessLookupError):
        return None


def matches(expected):
    current = proc(expected["pid"])
    return current is not None and all(current[k] == expected[k] for k in ("pid", "uid", "start", "boot", "group"))


def group_members(group):
    members = []
    for entry in Path("/proc").iterdir():
        if entry.name.isdigit():
            try:
                info = proc(int(entry.name))
                if info and info["group"] == group and info["state"] != "Z":
                    members.append(info)
            except (PermissionError, ProcessLookupError):
                pass
    return members


def port_free(port):
    if not port:
        return True
    try:
        with socket.socket() as sock:
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            sock.bind(("127.0.0.1", port))
        return True
    except OSError:
        return False


def root_for(request):
    root = Path(request["root"]).expanduser().resolve()
    if not root.is_absolute():
        raise ValueError("root must be absolute")
    root.mkdir(parents=True, exist_ok=True, mode=0o700)
    if root.stat().st_uid != os.getuid():
        raise ValueError("Task directory is not owned by this user")
    return root


def prepare(request):
    root = root_for(request)
    repo = Path(request["repository"]).resolve()
    reference = request["reference"]
    if reference.startswith("-"):
        raise ValueError("Invalid reference")
    sha = command(["git", "rev-parse", "--verify", reference + "^{commit}"], repo)
    workspace = root / "worktree"
    branch = "workbench/" + request["id"]
    common = command(["git", "rev-parse", "--path-format=absolute", "--git-common-dir"], repo)
    marker = root / "workspace.json"
    if workspace.exists():
        if not marker.exists() or json.loads(marker.read_text())["common"] != common:
            raise ValueError("Existing workspace lacks matching ownership")
        if command(["git", "status", "--porcelain"], workspace):
            raise ValueError("Preserving dirty worktree; commit or inspect before changing its base")
        if command(["git", "rev-parse", "HEAD"], workspace) != sha:
            raise ValueError("Worktree already has another revision; rebase/cherry-pick deliberately in the task")
    else:
        # Intent survives interruption between git worktree add and completion.
        atomic_json(marker, {"common": common, "branch": branch, "revision": sha})
        command(["git", "worktree", "add", "-b", branch, str(workspace), sha], repo)
    (root / "artifacts").mkdir(exist_ok=True, mode=0o700)
    return {"workspace": str(workspace), "revision": sha, "branch": branch}


def inventory(request):
    gpus = []
    result = subprocess.run(["nvidia-smi", "--query-gpu=uuid,memory.total,memory.free", "--format=csv,noheader,nounits"], text=True, capture_output=True)
    if result.returncode:
        raise RuntimeError("nvidia-smi could not inspect GPU capacity")
    for line in result.stdout.splitlines():
        uuid, total, free = [part.strip() for part in line.split(",")]
        gpus.append({"uuid": uuid, "total_mib": int(total), "free_mib": int(free), "task_usage_mib": {}, "active_processes": 0})
    apps = subprocess.run(["nvidia-smi", "--query-compute-apps=gpu_uuid,pid,used_memory", "--format=csv,noheader,nounits"], text=True, capture_output=True)
    if apps.returncode:
        raise RuntimeError("Cannot attribute current GPU workload memory")
    for line in apps.stdout.splitlines():
        uuid, pid, used = [part.strip() for part in line.split(",")]
        next(g for g in gpus if g["uuid"] == uuid)["active_processes"] += 1
        try:
            if Path(f"/proc/{pid}").stat().st_uid != os.getuid():
                continue
            environ = Path(f"/proc/{pid}/environ").read_bytes().split(b"\0")
            task = next((item.split(b"=", 1)[1].decode() for item in environ if item.startswith(b"MIMIR_UNSLOTH_TASK=")), None)
            if task:
                gpu = next(g for g in gpus if g["uuid"] == uuid)
                gpu["task_usage_mib"][task] = gpu["task_usage_mib"].get(task, 0) + int(used)
        except (FileNotFoundError, PermissionError, StopIteration, ValueError):
            pass
    return gpus


def environment(request):
    root = root_for(request) / "environments" / request["name"]
    root.mkdir(parents=True, exist_ok=True, mode=0o700)
    env = dict(os.environ)
    env.pop("STUDIO_HOME", None)
    # API tokens stay inherited; never serialize the inherited environment.
    overrides = request.get("env", {})
    owned = {key: str(root / directory) for key, directory in {
        "UNSLOTH_STUDIO_HOME": "studio", "XDG_CACHE_HOME": "cache",
        "XDG_CONFIG_HOME": "config", "XDG_DATA_HOME": "data", "TMPDIR": "tmp",
        "HF_HOME": "huggingface", "HF_HUB_CACHE": "hub", "HF_XET_CACHE": "xet",
        "UV_CACHE_DIR": "uv-cache", "PIP_CACHE_DIR": "pip-cache",
        "TORCH_HOME": "torch", "TRITON_CACHE_DIR": "triton",
        "VLLM_CACHE_ROOT": "vllm", "WANDB_DIR": "wandb",
    }.items()}
    forbidden = {"HOME", "STUDIO_HOME", "CUDA_VISIBLE_DEVICES", "MIMIR_UNSLOTH_TASK", "PLAYWRIGHT_BROWSER_PROFILE", "PLAYWRIGHT_SESSION_NAME", *owned}
    if any(k in forbidden or any(s in k.upper() for s in ("TOKEN", "SECRET", "PASSWORD", "API_KEY")) for k in overrides):
        raise ValueError("Environment overrides cannot replace isolation or contain credentials")
    env.update(overrides)
    for path in owned.values():
        Path(path).mkdir(exist_ok=True, mode=0o700)
    owned["MIMIR_UNSLOTH_TASK"] = request["id"]
    owned["PLAYWRIGHT_BROWSER_PROFILE"] = str(root / "browser")
    owned["PLAYWRIGHT_SESSION_NAME"] = request["id"] + "-" + request["name"]
    if request.get("gpu"):
        owned["CUDA_VISIBLE_DEVICES"] = request["gpu"]
    else:
        owned["CUDA_VISIBLE_DEVICES"] = ""
    if request.get("port"):
        owned["PORT"] = str(request["port"])
    env.update(owned)
    return root, env, owned


def launch(request):
    root, env, owned = environment(request)
    receipt_path = root / "process.json"
    if receipt_path.exists():
        cleanup(dict(request, inspect_only=True))
        old = json.loads(receipt_path.read_text())
        if not old.get("cleaned"):
            raise ValueError("Previous environment is not proven clean")
    if not port_free(request.get("port")):
        raise ValueError("Reserved port is occupied; stop/re-reserve another port")
    identity = proc(os.getpid())
    if identity["group"] != identity["pid"]:
        raise ValueError("Launcher requires a host-owned process group")
    receipt = {"identity": identity, "port": request.get("port"), "environment": owned, "cleaned": False}
    atomic_json(receipt_path, receipt)
    print(json.dumps({"started": receipt}), flush=True)
    def terminate(_signum, _frame):
        raise KeyboardInterrupt()
    signal.signal(signal.SIGTERM, terminate)
    child = None
    try:
        with (root / "stdout.log").open("ab") as out, (root / "stderr.log").open("ab") as err:
            child = subprocess.Popen(request["argv"], cwd=request["workspace"], env=env, stdout=out, stderr=err)
            code = child.wait()
        receipt["exit_code"] = code
        atomic_json(receipt_path, receipt)
        return {"exit_code": code, "logs": [str(root / "stdout.log"), str(root / "stderr.log")]}
    finally:
        if child and child.poll() is None:
            child.terminate()
            try:
                child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()


def cleanup(request):
    root = root_for(request) / "environments" / request["name"]
    path = root / "process.json"
    if not path.exists():
        if not request.get("allow_no_receipt", False):
            raise ValueError("Launch receipt absent; queued/racing launch has not been proven stopped")
        if not port_free(request.get("port")):
            raise ValueError("No process receipt and port occupied; cannot prove ownership")
        return {"cleaned": True, "never_launched": True}
    receipt = json.loads(path.read_text())
    identity = receipt["identity"]
    if identity["uid"] != os.getuid():
        raise ValueError("Refusing another user's process")
    members = group_members(identity["group"])
    if members and not request.get("inspect_only"):
        if not matches(identity):
            # Dead leader with remaining workers cannot be reclaimed by a PID guess.
            raise ValueError("Process leader identity is gone or changed; remaining group needs explicit reconciliation")
        os.killpg(identity["group"], signal.SIGTERM)
        deadline = time.monotonic() + 5
        while group_members(identity["group"]) and time.monotonic() < deadline:
            time.sleep(0.05)
        if group_members(identity["group"]):
            if not matches(identity):
                raise ValueError("Leader exited before group drained; ownership retained for reconciliation")
            os.killpg(identity["group"], signal.SIGKILL)
    if group_members(identity["group"]) or not port_free(receipt.get("port")):
        if request.get("inspect_only"):
            return receipt
        raise ValueError("Environment is not quiescent; reservation retained")
    receipt["cleaned"] = True
    atomic_json(path, receipt)
    return receipt


def inspect(request):
    root = root_for(request)
    records = []
    for path in (root / "environments").glob("*/process.json"):
        records.append({"name": path.parent.name, **json.loads(path.read_text())})
    return records


def main(request):
    action = request["action"]
    if action == "archive":
        path = root_for(request) / "task.json"
        atomic_json(path, request["task"])
        return {"archived": str(path), "retained": "worktree, reports and artifacts"}
    if action == "revisions":
        workspace = request["workspace"]
        for key in ("revision", "base_revision"):
            command(["git", "cat-file", "-e", request[key] + "^{commit}"], workspace)
        return {"head": command(["git", "rev-parse", "HEAD"], workspace)}
    if action == "identity":
        identity = proc(os.getppid())
        return identity
    if action == "owner_alive":
        return {"alive": matches(request["identity"])}
    if action == "port":
        return {"free": port_free(request["port"])}
    if action == "artifact":
        root = root_for(request)
        supplied = Path(request["path"])
        if not supplied.is_absolute():
            raise ValueError(f"Artifact {str(supplied)!r} is relative; supply an absolute file path inside evidence_root {str(root)!r}")
        path = supplied.resolve()
        if not path.is_relative_to(root):
            raise ValueError(f"Artifact {str(supplied)!r} resolves outside evidence_root {str(root)!r}: {str(path)!r}")
        if not path.is_file():
            raise ValueError(f"Artifact {str(path)!r} is not an existing regular file; evidence_root is {str(root)!r}")
        if path.stat().st_size == 0:
            raise ValueError(f"Artifact {str(path)!r} is empty; record actual output before submitting evidence")
        return {"path": str(path), "size": path.stat().st_size}
    return {"prepare": prepare, "inventory": inventory, "launch": launch, "cleanup": cleanup, "inspect": inspect}[action](request)


if __name__ == "__main__":
    try:
        print(json.dumps(main(json.loads(sys.argv[1]))), flush=True)
    except Exception as error:
        print(json.dumps({"error": str(error)}), flush=True)
        sys.exit(1)
