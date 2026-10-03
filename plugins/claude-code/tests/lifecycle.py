"""Offline lifecycle regressions against production Rust/WIT code.

Usage: python3 tests/lifecycle.py /absolute/mimir /project/target/new-run --sdk /absolute/sdk
Use --source-dir target/lifecycle-baseline/src --expect-failure to verify the old
implementation. This builds a test-only process frontend around component.rs;
no normal installation, provider calls, credentials, or source edits are used.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess


CASES = {
    "transitions": "concurrent replacement overwrote a newer run without retiring it",
    "cancelled-retirement": "cancelled retirement hid unfinished process cleanup",
    "retired-sink": "retired run accepted an orphaned sink",
    "suspended-sink": "sink admission survived retirement during suspension",
    "suspended-write": "suspended event write resurrected a retired sink",
    "native-cancel": "native callback returned before cancelled process cleanup completed",
}
# This exercises successful stream delivery/retirement too, but the host's eager
# reader does not deterministically stall a writer on the old implementation.
BASELINE_PASSES = {"suspended-write"}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--sdk", required=True, type=Path)
    parser.add_argument("--source-dir", type=Path)
    parser.add_argument("--expect-failure", action="store_true")
    parser.add_argument("--case", choices=CASES)
    args = parser.parse_args()
    plugin = Path(__file__).resolve().parents[1]
    root, binary, sdk = (path.resolve() for path in (args.output, args.binary, args.sdk))
    source = (args.source_dir or plugin / "src").resolve()
    assert "target" in root.parts and binary.is_file() and sdk.is_dir()
    root.mkdir(parents=True, exist_ok=False)
    build = root / "fixture"
    shutil.copytree(source, build / "src")
    for name in ("Cargo.toml", "Cargo.lock"):
        shutil.copyfile(plugin / name, build / name)
    component = (build / "src/component.rs").read_text()
    baseline = "export!(ClaudeCodePlugin, tools:" in component
    if baseline:
        component = component.replace("export!(ClaudeCodePlugin, tools: [crate::native::ClaudeCode], provider);", "")
        component = component.replace("Plugin, export,", "Plugin,")
        adapter = """
thread_local! { static TEST_PLUGIN: std::cell::OnceCell<Rc<ClaudeCodePlugin>> = const { std::cell::OnceCell::new() }; }
async fn regression_activate(context: &CallContext) {
    mimir_plugin_sdk::__initialize_wasi();
    let plugin = ClaudeCodePlugin::activate(context).await.unwrap();
    TEST_PLUGIN.with(|state| { state.set(Rc::new(plugin)).ok().unwrap(); });
}
async fn regression_transition(_: &Engine, _: &str) -> Option<futures::lock::OwnedMutexGuard<()>> { None }
async fn regression_open_sink(run: &Run) -> Option<SinkHandle> { Some(run.open_sink().await) }
async fn regression_native(context: &CallContext) {
    let plugin = TEST_PLUGIN.with(|state| state.get().unwrap().clone());
    // The exact SDK 0.12 typed-tool export wrapper used by this source.
    let _ = mimir_plugin_sdk::__cancellable(context, mimir_plugin_sdk::tool::__run::<crate::native::ClaudeCode>(
        &plugin, context, json::encode(serde_json::json!({"prompt":"offline cancellation fixture", "mode":"read"})))).await;
}
"""
    else:
        component = component.replace("export_raw!(Callbacks, provider_handler, tool_execution_handler);", "")
        adapter = """
async fn regression_activate(context: &CallContext) { <Callbacks as mimir_plugin_sdk::exports::lifecycle::Guest>::activate(context).await; }
async fn regression_transition(engine: &Engine, key: &str) -> Option<futures::lock::OwnedMutexGuard<()>> { Some(engine.transition(key).await) }
async fn regression_open_sink(run: &Run) -> Option<SinkHandle> { run.open_sink().await }
async fn regression_native(context: &CallContext) {
    let handler = mimir_plugin_sdk::raw::agent_handlers::AgentInterceptor::new("claude_code");
    let input = ai::ToolExecution { tool_call_id: "offline".into(), tool_name: "claude_code".into(),
        input: json::encode(serde_json::json!({"prompt":"offline cancellation fixture", "mode":"read"})) };
    let _ = <Callbacks as mimir_plugin_sdk::exports::tool_execution_handler::Guest>::intercept_tool_execution(&handler, context, input).await;
}
"""
    component += adapter + (plugin / "tests/lifecycle/component_tests.rs").read_text()
    (build / "src/component.rs").write_text(component)
    env = {"PATH": os.environ["PATH"], "CARGO_BUILD_JOBS": "4"}
    for key in ("HOME", "CARGO_HOME", "RUSTUP_HOME"):
        if key in os.environ:
            env[key] = os.environ[key]
    command = ["cargo", "build", "--locked", "--offline", "--manifest-path", str(build / "Cargo.toml"),
               "--config", f'patch.crates-io.mimir-plugin-sdk.path="{sdk}"',
               "--target", "wasm32-wasip2", "--release",
               "--target-dir", str(plugin / "target/lifecycle-fixture-build")]
    built = subprocess.run(command, env=env, capture_output=True, text=True, timeout=180)
    (root / "build.stdout").write_text(built.stdout)
    (root / "build.stderr").write_text(built.stderr)
    (root / "build.command.json").write_text(json.dumps({"command": command, "timeout_seconds": 180}, indent=2))
    assert built.returncode == 0, built.stderr
    built_wasm = plugin / "target/lifecycle-fixture-build/wasm32-wasip2/release/mimir_claude_code.wasm"
    wasm = root / "fixture.wasm"
    shutil.copyfile(built_wasm, wasm)
    subprocess.run(["wasm-tools", "validate", str(wasm)], check=True, timeout=30)
    report = {"binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
              "fixture_sha256": hashlib.sha256(wasm.read_bytes()).hexdigest(),
              "source": str(source), "baseline_typed_wrapper": baseline, "cases": []}
    cases = [args.case] if args.case else list(CASES)
    for case in cases:
        case_root = root / case
        home, agent, project, bins = (case_root / name for name in ("home", "agent", "project", "bin"))
        for directory in (home, agent, project, bins):
            directory.mkdir(parents=True)
        fake = bins / "claude"
        fake.write_text("""#!/usr/bin/python3
import pathlib,signal,sys,time
if '--version' in sys.argv:
 print('offline-claude-fixture 1.0'); sys.exit(0)
def stop(*_):
 time.sleep(0.6)
 pathlib.Path('native-cleaned').write_text('cleanup completed')
 sys.exit(0)
signal.signal(signal.SIGTERM, stop)
pathlib.Path('native-started').write_text(str(__import__('os').getpid()))
while True: time.sleep(1)
""")
        fake.chmod(0o755)
        package = agent / "plugins/dev.mimir.claude-lifecycle-regressions"
        package.mkdir(parents=True)
        node = shutil.which("node")
        assert node, "Node is required for the production activation probe"
        (bins / "node").symlink_to(node)
        shutil.copyfile(wasm, package / "plugin.wasm")
        (package / "mimir-plugin.toml").write_text('manifest_version = 1\nid = "dev.mimir.claude-lifecycle-regressions"\nversion = "0.1.0"\nartifact = "plugin.wasm"\nlifetime = "runtime"\nfrontends = ["headless"]\nconfiguration = { case = ' + json.dumps(case) + ' }\n')
        (agent / "settings.json").write_text(json.dumps({
            "defaultProjectTrust": "always",
        }))
        (agent / "models.json").write_text('{"providers":{}}')
        runtime_env = {"PATH": str(bins) + ":/usr/bin:/bin", "HOME": str(home), "LANG": "C.UTF-8",
                       "MIMIR_CODING_AGENT_DIR": str(agent), "MIMIR_MODELS_PATH": str(agent / "catalog.json"),
                       "MIMIR_DISABLE_MODELS_FETCH": "1"}
        command = [str(binary), "plugin", "run", "dev.mimir.claude-lifecycle-regressions"]
        proc = subprocess.Popen(command, cwd=project, env=runtime_env, stdin=subprocess.PIPE,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                                start_new_session=True)
        try:
            stdout, stderr = proc.communicate(input="", timeout=30)
            status = proc.returncode
        except subprocess.TimeoutExpired:
            # Let activation recovery settle every owned test subprocess.
            for sig, grace in ((signal.SIGINT, 15), (signal.SIGTERM, 10)):
                proc.send_signal(sig)
                try:
                    stdout, stderr = proc.communicate(timeout=grace)
                    break
                except subprocess.TimeoutExpired:
                    pass
            else:
                os.killpg(proc.pid, signal.SIGKILL)
                stdout, stderr = proc.communicate(timeout=5)
            stderr += "\nTIMEOUT after 30 seconds"
            status = "timeout"
        (case_root / "stdout").write_text(stdout)
        (case_root / "stderr").write_text(stderr)
        logs = "\n".join(p.read_text() for p in (agent / "logs").rglob("*.log"))
        (case_root / "logs.txt").write_text(logs)
        item = {"case": case, "status": status,
                "passed": status == 0 and "claude.lifecycle.regression passed" in logs,
                "expected_failure": CASES[case] in logs,
                "cleanup_marker": (project / "native-cleaned").exists()}
        report["cases"].append(item)
        (root / "report.json").write_text(json.dumps(report, indent=2))
        print(case, status, flush=True)
    failed = [item["case"] for item in report["cases"] if not item["passed"]]
    if args.expect_failure:
        assert failed == [case for case in cases if case not in BASELINE_PASSES], f"unexpected baseline outcomes; evidence: {root}"
        assert all(item["expected_failure"] for item in report["cases"] if not item["passed"]), f"unexpected baseline failure; evidence: {root}"
    else:
        assert not failed, f"lifecycle regressions failed: {failed}; evidence: {root}"


if __name__ == "__main__":
    main()
