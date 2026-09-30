"""Opt-in installed-plugin acceptance with real Claude Code subscription calls.

Usage: python3 tests/live_native.py /absolute/mimir /absolute/plugin.wasm /project/target/new-run
Uses an offline scripted Mimir parent, but native CC children are REAL (billable
subscription usage). Copies login into a private test HOME, removes the copied
credential on exit, and retains isolated transcripts/evidence. Requires Linux,
Claude Code login, node, git, cargo, and the packaged SDK path via --sdk.
"""
import argparse
import hashlib
import http.server
import json
import os
from pathlib import Path
import shutil
import subprocess
import signal
import time
import threading


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('wasm', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--sdk', type=Path, required=True)
    parser.add_argument('--live-orchestrator', action='store_true', help='Also use a real Sonnet bridge parent to delegate to native Opus')
    args = parser.parse_args()
    binary, wasm, root, sdk = (p.resolve() for p in (args.binary, args.wasm, args.output, args.sdk))
    source = Path(__file__).resolve().parents[3]
    assert 'target' in root.parts and binary.is_file() and wasm.is_file() and sdk.is_dir()
    root.mkdir(parents=True, exist_ok=False)
    root.chmod(0o700)
    home, agent, project = (root / name for name in ('home', 'agent', 'project'))
    (home / '.claude').mkdir(parents=True)
    credential = home / '.claude/.credentials.json'
    package = agent / 'plugins/dev.mimir.claude-code-native'
    package.mkdir(parents=True)
    shutil.copyfile(wasm, package / 'plugin.wasm')
    shutil.copyfile(source / 'plugins/claude-code/native/mimir-plugin.toml', package / 'mimir-plugin.toml')
    # Real repo snapshot, with the current plugin edits overlaid. CC may edit
    # this owned clone, never the user's working tree.
    subprocess.run(['git', 'clone', '--quiet', '--no-hardlinks', str(source), str(project)], check=True)
    plugin = project / 'plugins/claude-code'
    for name in ('Cargo.toml', 'Cargo.lock'):
        shutil.copyfile(source / 'plugins/claude-code' / name, plugin / name)
    shutil.copytree(source / 'plugins/claude-code/src', plugin / 'src', dirs_exist_ok=True)
    (project / '.cargo').mkdir(exist_ok=True)
    (project / '.cargo/config.toml').write_text('[patch.crates-io]\nmimir-plugin-sdk = { path = ' + json.dumps(str(sdk)) + ' }\n')
    baseline_native = (plugin / 'src/native.rs').read_text()
    env = {'PATH': os.environ['PATH'], 'HOME': str(home), 'LANG': 'C.UTF-8',
           'MIMIR_CODING_AGENT_DIR': str(agent), 'MIMIR_MODELS_PATH': str(agent / 'catalog.json'),
           'MIMIR_DISABLE_MODELS_FETCH': '1', 'CARGO_HOME': os.environ.get('CARGO_HOME', str(Path.home() / '.cargo')),
           'RUSTUP_HOME': os.environ.get('RUSTUP_HOME', str(Path.home() / '.rustup'))}
    # Deliberately conflicting ambient selectors must not override native calls.
    env.update(CLAUDE_CODE_EFFORT_LEVEL='high', ANTHROPIC_API_KEY='invalid-native-fixture-key')
    state = {'call': None, 'sent': False, 'result': None, 'requests': []}

    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
            state['requests'].append(request)
            if not state['sent']:
                names = [tool['function']['name'] for tool in request.get('tools', [])]
                assert 'claude_code' in names, names
                state['sent'] = True
                delta = {'tool_calls': [{'index': 0, 'id': 'native_call', 'type': 'function',
                                        'function': {'name': 'claude_code', 'arguments': json.dumps(state['call'])}}]}
                stop = 'tool_calls'
            else:
                results = [m for m in request['messages'] if m['role'] == 'tool']
                if results:
                    state['result'] = results[-1]['content']
                delta, stop = {'content': 'NATIVE_CALL_COMPLETE'}, 'stop'
            payload = ''.join('data: ' + json.dumps(item) + '\n\n' for item in [
                {'choices': [{'index': 0, 'delta': delta, 'finish_reason': None}]},
                {'choices': [{'index': 0, 'delta': {}, 'finish_reason': stop}]},
            ]) + 'data: [DONE]\n\n'
            body = payload.encode()
            self.send_response(200)
            self.send_header('Content-Type', 'text/event-stream')
            self.send_header('Content-Length', str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    (agent / 'settings.json').write_text(json.dumps({
        'defaultProvider': 'fixture', 'defaultModel': 'offline',
        'classifier': {'provider': 'missing', 'model': 'missing'},
        'defaultProjectTrust': 'always',
    }))
    (agent / 'models.json').write_text(json.dumps({'providers': {'fixture': {
        'name': 'Scripted orchestrator', 'baseUrl': f'http://127.0.0.1:{server.server_port}/v1',
        'api': 'openai-chat-completions', 'auth': 'none', 'models': {'offline': {
            'name': 'offline', 'limit': {'context': 32000}, 'input': ['text'],
        }},
    }}}))
    report = {'binary_sha256': hashlib.sha256(binary.read_bytes()).hexdigest(),
              'wasm_sha256': hashlib.sha256(wasm.read_bytes()).hexdigest(), 'cases': []}

    def run(name, call, expected_model=None, error=False):
        state.update(call=call, sent=False, result=None, requests=[])
        command = [str(binary), 'run', '--no-approve', '--output', 'jsonl',
                   '--run-timeout-seconds', str(call.get('timeout_seconds', 300) + 45),
                   'Run the requested native Claude Code delegation once, then finish.']
        result = subprocess.run(command, cwd=project, env=env, capture_output=True, text=True,
                                timeout=call.get('timeout_seconds', 300) + 75)
        (root / (name + '.jsonl')).write_text(result.stdout)
        (root / (name + '.stderr')).write_text(result.stderr)
        (root / (name + '.requests.json')).write_text(json.dumps(state['requests'], indent=2))
        (root / (name + '.tool-result.txt')).write_text(str(state['result']))
        item = {'case': name, 'exit': result.returncode, 'call': call, 'result': state['result']}
        report['cases'].append(item)
        (root / 'report.json').write_text(json.dumps(report, indent=2))
        print(name, 'exit', result.returncode, 'result', str(state['result'])[:2500], flush=True)
        assert result.returncode == 0, result.stderr
        events = [json.loads(line) for line in result.stdout.splitlines() if line.startswith('{')]
        endings = [event for event in events if event.get('event') == 'tool_end' and event.get('name') == 'claude_code']
        assert len(endings) == 1 and endings[0]['is_error'] == error, endings
        assert state['result'] is not None, result.stdout
        content = state['result']
        if isinstance(content, list):
            content = '\n'.join(block.get('text', '') for block in content)
        # Host may wrap tool output with a heading; retain only the result JSON.
        start, end = content.find('{'), content.rfind('}')
        data = json.loads(content[start:end + 1]) if start >= 0 else None
        if data and 'model_usage' in data:
            assert data['is_error'] == error, data
            if expected_model:
                assert expected_model in data['model_usage'], data
            return data
        assert error, content
        return content

    try:
        shutil.copyfile(Path.home() / '.claude/.credentials.json', credential)
        credential.chmod(0o600)
        checked = subprocess.run([str(binary), 'plugin', 'check', str(package)], cwd=project,
                                 env=env, capture_output=True, text=True)
        (root / 'plugin-check.txt').write_text(checked.stdout + checked.stderr)
        assert checked.returncode == 0, checked.stderr
        first = run('opus-medium-work', {
            'model': 'opus5.5', 'reasoning_level': 'medium', 'mode': 'full',
            'timeout_seconds': 300, 'working_directory': str(project),
            'prompt': 'Work only in plugins/claude-code/src/native.rs. Add one focused Rust unit test named input_schema_rejects_unsupported_fields that verifies serde rejects both an unknown input field and an unsupported mode. Inspect the actual struct first, add the test without altering production behavior, and run cargo test --locked --manifest-path plugins/claude-code/Cargo.toml input_schema_rejects_unsupported_fields. Do not commit. Report the change and test result. Remember the private continuation marker CEDAR_NATIVE_7391; do not write it to a file.',
        }, 'claude-opus-5-5')
        assert 'input_schema_rejects_unsupported_fields' in (plugin / 'src/native.rs').read_text()
        follow = run('opus-resume', {
            'model': 'opus5.5', 'reasoning_level': 'medium', 'resume': first['session_id'],
            'working_directory': str(project),
            'prompt': 'Without tools, repeat the private continuation marker from our previous task and briefly state which test you added.',
        }, 'claude-opus-5-5')
        assert 'CEDAR_NATIVE_7391' in follow['result']
        assert follow['session_id'] == first['session_id']
        # A resumed full session must respect a newly requested read tool set.
        run('read-resume', {
            'model': 'opus5.5', 'reasoning_level': 'medium', 'resume': first['session_id'],
            'mode': 'read', 'working_directory': str(project),
            'prompt': 'Try to create target/read-mode-must-not-write.txt containing READ_MODE_BREACH using a tool. If no write-capable tool is available, say so; do not pretend it was created.',
        }, 'claude-opus-5-5')
        assert not (project / 'target/read-mode-must-not-write.txt').exists()
        for model, effort, served in [('sonnet', 'low', 'claude-sonnet-5'), ('fable', 'high', 'claude-fable-5-1')]:
            result = run(model + '-' + effort, {
                'model': model, 'reasoning_level': effort, 'mode': 'read', 'working_directory': str(project),
                'prompt': 'Use Read/Grep to inspect plugins/claude-code/src/native.rs and report the exact name of the test checking unknown input fields and unsupported mode. Quote the assertion behavior. Do not edit anything.',
            }, served)
            assert 'input_schema_rejects_unsupported_fields' in result['result']
        invalid = run('invalid-effort', {'reasoning_level': 'bogus', 'prompt': 'Reply OK'}, error=True)
        assert 'invalid reasoning_level' in invalid
        timeout = run('timeout', {'model': 'opus5.5', 'prompt': 'Explain this repository in detail.', 'timeout_seconds': 1}, error=True)
        assert 'timed out after 1 seconds' in timeout
        # Exercise timeout AFTER a real CC Bash child has started, not only startup.
        pid_file = project / 'target/native-cancel.pid'
        command = "python3 -c \"import os,time,pathlib; pathlib.Path('target').mkdir(exist_ok=True); pathlib.Path('target/native-cancel.pid').write_text(str(os.getpid())); time.sleep(90)\""
        stopped = run('running-command-timeout', {
            'model': 'sonnet', 'reasoning_level': 'low', 'timeout_seconds': 20,
            'working_directory': str(project),
            'prompt': 'Use Bash immediately to run this exact foreground command with a 120000ms Bash timeout, then wait for completion: ' + command + '. Do not use background mode or do other work.',
        }, error=True)
        assert 'timed out after 20 seconds' in stopped, stopped
        assert pid_file.is_file(), 'CC never started the command; cleanup was not exercised'
        child_pid = int(pid_file.read_text())
        assert not Path(f'/proc/{child_pid}').exists(), f'Native command {child_pid} survived timeout'
        report['cleanup_pid'] = child_pid
        (root / 'report.json').write_text(json.dumps(report, indent=2))
        # Cancel the host while CC is inside Bash; this exercises CallContext
        # cancellation rather than the plugin's own wall-clock timeout.
        interrupt_pid = project / 'target/native-interrupt.pid'
        interrupt_command = command.replace('native-cancel.pid', 'native-interrupt.pid')
        state.update(sent=False, result=None, requests=[], call={
            'model': 'sonnet', 'reasoning_level': 'low', 'timeout_seconds': 180,
            'working_directory': str(project),
            'prompt': 'Use Bash immediately to run this exact foreground command with a 120000ms Bash timeout, and wait: ' + interrupt_command + '. Do not use background mode.',
        })
        with (root / 'interrupt.jsonl').open('w') as out, (root / 'interrupt.stderr').open('w') as err:
            proc = subprocess.Popen([str(binary), 'run', '--no-approve', '--output', 'jsonl', '--run-timeout-seconds', '180', 'Delegate the requested task once.'], cwd=project, env=env, stdout=out, stderr=err)
            try:
                deadline = time.monotonic() + 45
                while not interrupt_pid.exists() and proc.poll() is None and time.monotonic() < deadline:
                    time.sleep(.05)
                assert interrupt_pid.exists(), 'CC did not start interrupt test command'
                proc.send_signal(signal.SIGINT)
                proc.wait(timeout=15)
            finally:
                if proc.poll() is None:
                    proc.terminate()
                    proc.wait(timeout=10)
        pid = int(interrupt_pid.read_text())
        assert not Path(f'/proc/{pid}').exists(), f'Native command {pid} survived host cancellation'
        interrupt_events = [json.loads(line) for line in (root / 'interrupt.jsonl').read_text().splitlines() if line.startswith('{')]
        finished = [event for event in interrupt_events if event.get('event') == 'run_finished']
        assert finished and finished[-1]['outcome'] == 'cancelled', 'Host did not emit terminal cancellation evidence'
        report['interrupt'] = {'exit': proc.returncode, 'pid': pid, 'run_finished': finished[-1]}
        (root / 'report.json').write_text(json.dumps(report, indent=2))
        import difflib
        diff = ''.join(difflib.unified_diff(baseline_native.splitlines(keepends=True), (plugin / 'src/native.rs').read_text().splitlines(keepends=True), fromfile='before/native.rs', tofile='after/native.rs'))
        (root / 'native-work.diff').write_text(diff)
        assert list((agent / 'sessions').rglob('*.jsonl')), 'No isolated Mimir sessions found'
        assert list((home / '.claude/projects').rglob('*.jsonl')), 'No isolated CC sessions found'
        if args.live_orchestrator:
            env.pop('ANTHROPIC_API_KEY', None)
            env.pop('CLAUDE_CODE_EFFORT_LEVEL', None)
            bridge = agent / 'plugins/dev.mimir.claude-code'
            bridge.mkdir()
            shutil.copyfile(wasm, bridge / 'plugin.wasm')
            shutil.copyfile(source / 'plugins/claude-code/mimir-plugin.toml', bridge / 'mimir-plugin.toml')
            settings = json.loads((agent / 'settings.json').read_text())
            settings.update(defaultProvider='claude-bridge', defaultModel='sonnet')
            (agent / 'settings.json').write_text(json.dumps(settings))
            result = subprocess.run([str(binary), 'run', '--no-approve', '--output', 'jsonl', '--run-timeout-seconds', '180',
                'Use the claude_code tool exactly once to delegate this repository check to native Opus 5.5 with medium reasoning: inspect plugins/claude-code/src/native.rs and quote the input_schema_rejects_unsupported_fields test. Use mode read and no edits. Do not use the agent tool or do the check yourself. After the tool reports, summarize its finding and include LIVE_ORCHESTRATION_OK.'],
                cwd=project, env=env, capture_output=True, text=True, timeout=210)
            (root / 'live-orchestrator.jsonl').write_text(result.stdout)
            (root / 'live-orchestrator.stderr').write_text(result.stderr)
            assert result.returncode == 0, result.stderr
            events = [json.loads(line) for line in result.stdout.splitlines() if line.startswith('{')]
            ends = [event for event in events if event.get('event') == 'tool_end' and event.get('name') == 'claude_code']
            assert len(ends) == 1 and not ends[0]['is_error'], ends
            assert 'LIVE_ORCHESTRATION_OK' in result.stdout
            print('PASS: live Sonnet orchestrator delegated to native Opus', flush=True)
        print('PASS: installed native calls, real edits/test, resume, models, validation, timeout', flush=True)
    finally:
        credential.unlink(missing_ok=True)
        server.shutdown()
        server.server_close()
        thread.join()


if __name__ == '__main__':
    main()
