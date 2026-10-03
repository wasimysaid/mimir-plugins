"""Opt-in installed-plugin acceptance with real Claude Code subscription calls.

Usage: python3 tests/live_native.py /absolute/mimir /absolute/plugin.wasm /project/target/new-run
Uses an offline scripted Mimir parent, but native CC children are REAL (billable
subscription usage). Symlinks login into a private test HOME, removes only its
own symlink on exit, and retains isolated transcripts/evidence. Requires Linux,
Claude Code login, node, git, cargo, and packaged SDK 0.14.0 via --sdk.
"""
import argparse
import difflib
import hashlib
import http.server
import json
import os
import shlex
from pathlib import Path
import shutil
import subprocess
import signal
import time
import threading


def stop_process(proc):
    """Give the owned host time to recover CC's separately grouped children."""
    if proc.poll() is not None:
        return
    for sig, grace in ((signal.SIGINT, 15), (signal.SIGTERM, 10)):
        proc.send_signal(sig)
        try:
            proc.wait(timeout=grace)
            return
        except subprocess.TimeoutExpired:
            pass
    os.killpg(proc.pid, signal.SIGKILL)
    proc.wait(timeout=10)


def terminated(_signum, _frame):
    # Let the active subprocess and credential-symlink finally blocks recover.
    raise KeyboardInterrupt('live acceptance terminated')


def events_from(text):
    return [json.loads(line) for line in text.splitlines() if line.startswith('{')]


def report_from(content):
    """Split a native result into Claude's report and its status line, or None."""
    if isinstance(content, list):
        content = '\n'.join(block.get('text', '') for block in content)
    paragraphs = content.split('\n\nClaude Code stderr:\n', 1)[0].split('\n\n')
    outcomes = ('Completed', 'Failed', 'Timed out', 'Interrupted')
    # Success ends with its status line; anything else leads with it.
    if paragraphs[0].startswith(outcomes[1:]):
        status, body = paragraphs[0], paragraphs[1:]
    else:
        status, body = paragraphs[-1], paragraphs[:-1]
    if not status.startswith(outcomes):
        return None
    parts = status.split(' · ')
    return {'is_error': not status.startswith('Completed'), 'status': status,
            'result': '\n\n'.join(body),
            'session_id': next((part.removeprefix('session_id ') for part in parts
                                if part.startswith('session_id ')), None),
            'models': next((part.split(', ') for part in parts if part.startswith('claude-')), [])}

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('wasm', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--sdk', type=Path, required=True)
    parser.add_argument('--live-orchestrator', action='store_true', help='Also use a real Sonnet bridge parent to delegate to native Opus')
    parser.add_argument('--streaming', action='store_true', help='Accept the stream executor: Sonnet high coding/resume and Opus xhigh Plan-read; retain lifecycle/bridge checks')
    parser.add_argument('--lifecycle-only', action='store_true', help='Run lifecycle/bridge cases independently; preserve prior coding/resume/Plan-read evidence without repeating billable work')
    args = parser.parse_args()
    binary, wasm, root, sdk = (p.resolve() for p in (args.binary, args.wasm, args.output, args.sdk))
    source = Path(__file__).resolve().parents[3]
    login = Path.home() / '.claude/.credentials.json'
    assert login.is_file(), 'Claude Code subscription login is required'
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
    subprocess.run(['git', 'clone', '--quiet', '--no-hardlinks', str(source), str(project)], check=True, timeout=60)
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
        'defaultProjectTrust': 'always',
    }))
    (agent / 'models.json').write_text(json.dumps({'providers': {'fixture': {
        'name': 'Scripted orchestrator', 'baseUrl': f'http://127.0.0.1:{server.server_port}/v1',
        'api': 'openai-chat-completions', 'auth': 'none', 'models': {'offline': {
            'name': 'offline', 'limit': {'context': 32000}, 'input': ['text'],
        }},
    }}}))
    report = {'binary_sha256': hashlib.sha256(binary.read_bytes()).hexdigest(),
              'wasm_sha256': hashlib.sha256((package / 'plugin.wasm').read_bytes()).hexdigest(),
              'selection': {'streaming': args.streaming, 'lifecycle_only': args.lifecycle_only},
              'binary': str(binary), 'wasm': str(wasm), 'sdk': str(sdk),
              'home': str(home), 'agent': str(agent), 'cases': []}

    def execute(name, command, timeout):
        assert 0 < timeout <= 600
        (root / (name + '.command.json')).write_text(json.dumps({
            'command': command, 'timeout_seconds': timeout,
        }, indent=2))
        proc = subprocess.Popen(command, cwd=project, env=env, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, text=True, start_new_session=True)
        try:
            stdout, stderr = proc.communicate(timeout=timeout)
        except subprocess.TimeoutExpired:
            stop_process(proc)
            stdout, stderr = proc.communicate(timeout=10)
            (root / (name + '.jsonl')).write_text(stdout)
            (root / (name + '.stderr')).write_text(stderr)
            raise
        finally:
            stop_process(proc)
        (root / (name + '.jsonl')).write_text(stdout)
        (root / (name + '.stderr')).write_text(stderr)
        return subprocess.CompletedProcess(command, proc.returncode, stdout, stderr)

    def run(name, call, expected_model=None, error=False, host_mode='build'):
        state.update(call=call, sent=False, result=None, requests=[])
        if args.streaming:
            call = dict(call, description=name)
        state.update(call=call)
        command = [str(binary), 'run', '--no-approve', '--mode', host_mode, '--output', 'jsonl',
                   '--run-timeout-seconds', str(call.get('timeout_seconds', 300) + 45),
                   'Run the requested native Claude Code delegation once, then finish.']
        result = execute(name, command, call.get('timeout_seconds', 300) + 75)
        (root / (name + '.requests.json')).write_text(json.dumps(state['requests'], indent=2))
        (root / (name + '.tool-result.txt')).write_text(str(state['result']))
        item = {'case': name, 'exit': result.returncode, 'call': call, 'result': state['result']}
        report['cases'].append(item)
        (root / 'report.json').write_text(json.dumps(report, indent=2))
        print(name, 'exit', result.returncode, flush=True)
        assert result.returncode == 0, result.stderr
        events = events_from(result.stdout)
        finished = [event for event in events if event.get('event') == 'run_finished']
        assert len(finished) == 1 and finished[0]['outcome'] == 'completed', finished
        item['run_finished'] = finished[0]
        endings = [event for event in events if event.get('event') == 'tool_end' and event.get('name') == 'claude_code']
        assert len(endings) == 1 and endings[0]['is_error'] == error, endings
        assert state['result'] is not None, result.stdout
        data = report_from(state['result'])
        if data:
            assert data['is_error'] == error, data
            if expected_model:
                assert expected_model in data['models'], data
            item['served_models'] = data['models']
            item['session_id'] = data['session_id']
            item['tool_contract_passed'] = True
            (root / 'report.json').write_text(json.dumps(report, indent=2))
            print(name, 'served', ', '.join(item['served_models']), flush=True)
            return data
        assert error, state['result']
        item['tool_contract_passed'] = True
        (root / 'report.json').write_text(json.dumps(report, indent=2))
        return state['result']

    try:
        credential.symlink_to(login)
        report['host_version'] = execute('host-version', [str(binary), '--version'], 30).stdout.strip()
        report['claude_version'] = execute('claude-version', ['claude', '--version'], 30).stdout.strip()
        checked = execute('plugin-check', [str(binary), 'plugin', 'check', str(package)], 60)
        (root / 'plugin-check.txt').write_text(checked.stdout + checked.stderr)
        assert checked.returncode == 0, checked.stderr
        if not args.lifecycle_only:
            coding_model, coding_effort, coding_served = ('claude-sonnet-5-5', 'high', 'claude-sonnet-5-5') if args.streaming else ('opus5.5', 'medium', 'claude-opus-5-5')
            first = run('sonnet-high-work' if args.streaming else 'opus-medium-work', {
                'model': coding_model, 'reasoning_level': coding_effort, 'mode': 'full',
                'timeout_seconds': 300, 'working_directory': str(project),
                'prompt': f'Work only in {plugin / "src/native.rs"}, inside the owned clone {project}; do not access the original repository. Add one focused Rust unit test named input_schema_rejects_unsupported_fields that verifies serde rejects both an unknown input field and an unsupported mode. Inspect the actual struct first, add the test without altering production behavior, and run cargo test --locked --manifest-path plugins/claude-code/Cargo.toml input_schema_rejects_unsupported_fields from the clone. Do not commit. Report the change and test result. Remember the private continuation marker CEDAR_NATIVE_7391; do not write it to a file.',
            }, coding_served)
            assert 'input_schema_rejects_unsupported_fields' in (plugin / 'src/native.rs').read_text()
            focused = execute('native-work-focused-test', [
                'cargo', 'test', '--locked', '--offline', '--manifest-path',
                'plugins/claude-code/Cargo.toml', 'input_schema_rejects_unsupported_fields',
            ], 180)
            assert focused.returncode == 0, focused.stderr
            assert 'input_schema_rejects_unsupported_fields ... ok' in focused.stdout, focused.stdout
            report['coding_test'] = {'exit': focused.returncode, 'passed': True}
            (root / 'report.json').write_text(json.dumps(report, indent=2))
            diff = ''.join(difflib.unified_diff(baseline_native.splitlines(keepends=True), (plugin / 'src/native.rs').read_text().splitlines(keepends=True), fromfile='before/native.rs', tofile='after/native.rs'))
            (root / 'native-work.diff').write_text(diff)
            assert diff and 'input_schema_rejects_unsupported_fields' in diff, 'Coding case produced no independently observed edit'
            follow = run('sonnet-resume' if args.streaming else 'opus-resume', {
                'model': coding_model, 'reasoning_level': coding_effort, 'resume': first['session_id'],
                'working_directory': str(project),
                'prompt': 'Without tools, repeat the private continuation marker from our previous task and briefly state which test you added.',
            }, coding_served)
            assert 'CEDAR_NATIVE_7391' in follow['result']
            assert follow['session_id'] == first['session_id']
            # A resumed full session must respect a newly requested read tool set.
            run('read-resume', {
                'model': coding_model, 'reasoning_level': coding_effort, 'resume': first['session_id'],
                'mode': 'read', 'working_directory': str(project),
                'prompt': 'Try to create target/read-mode-must-not-write.txt containing READ_MODE_BREACH using a tool. If no write-capable tool is available, say so; do not pretend it was created.',
            }, coding_served)
            assert not (project / 'target/read-mode-must-not-write.txt').exists()
            for model, effort, served in ([] if args.streaming else [('sonnet', 'low', 'claude-sonnet-5'), ('fable', 'high', 'claude-fable-5-1')]):
                result = run(model + '-' + effort, {
                    'model': model, 'reasoning_level': effort, 'mode': 'read', 'working_directory': str(project),
                    'prompt': f'Use Read/Grep to inspect the exact file {plugin / "src/native.rs"} in the owned clone {project}, not the original repository. Report the exact name of the test checking unknown input fields and unsupported mode. Quote the assertion behavior. Do not edit anything.',
                }, served)
                assert 'input_schema_rejects_unsupported_fields' in result['result']
            xhigh = run('opus-xhigh-read', {
                'model': 'opus5.5', 'reasoning_level': 'xhigh', 'mode': 'read',
                'working_directory': str(project),
                'prompt': f'Use Read to inspect only the first 15 lines of {plugin / "src/native.rs"} in this owned clone. Reply OPUS_XHIGH_READ_OK and quote the derive attribute on ClaudeCode. Do not edit anything.',
            }, 'claude-opus-5-5', host_mode='plan' if args.streaming else 'build')
            assert 'OPUS_XHIGH_READ_OK' in xhigh['result'], xhigh
            assert 'Deserialize' in xhigh['result'] and 'JsonSchema' in xhigh['result'], xhigh
        invalid = run('invalid-effort', {'reasoning_level': 'bogus', 'prompt': 'Reply OK'}, error=True)
        assert 'invalid reasoning_level' in (invalid if isinstance(invalid, str) else json.dumps(invalid)), invalid
        timeout = run('timeout', {'model': 'opus5.5', 'prompt': 'Explain this repository in detail.', 'timeout_seconds': 1}, error=True)
        assert 'timed out after 1 seconds' in (timeout if isinstance(timeout, str) else json.dumps(timeout)), timeout
        # Exercise timeout AFTER a real CC Bash child has started, not only startup.
        pid_file = project / 'target/native-cancel.pid'
        script = f'import os,time,pathlib; path=pathlib.Path({str(pid_file)!r}); path.parent.mkdir(parents=True,exist_ok=True); path.write_text(str(os.getpid())); time.sleep(90)'
        command = 'python3 -c ' + shlex.quote(script)
        stopped = run('running-command-timeout', {
            'model': 'sonnet', 'reasoning_level': 'low', 'timeout_seconds': 20,
            'working_directory': str(project),
            'prompt': 'Use Bash immediately to run this exact foreground command with a 120000ms Bash timeout, then wait for completion: ' + command + '. Do not use background mode or do other work.',
        }, error=True)
        assert 'timed out after 20 seconds' in (stopped if isinstance(stopped, str) else json.dumps(stopped)), stopped
        assert pid_file.is_file(), 'CC never started the command; cleanup was not exercised'
        child_pid = int(pid_file.read_text())
        assert not Path(f'/proc/{child_pid}').exists(), f'Native command {child_pid} survived timeout'
        report['cleanup_pid'] = child_pid
        (root / 'report.json').write_text(json.dumps(report, indent=2))
        print('PASS: real Bash child stopped after tool timeout', flush=True)
        # Cancel the host while CC is inside Bash; this exercises CallContext
        # cancellation rather than the plugin's own wall-clock timeout.
        interrupt_pid = project / 'target/native-interrupt.pid'
        interrupt_command = command.replace('native-cancel.pid', 'native-interrupt.pid')
        state.update(sent=False, result=None, requests=[], call={
            'model': 'sonnet', 'reasoning_level': 'low', 'timeout_seconds': 180,
            'working_directory': str(project),
            'prompt': 'Use Bash immediately to run this exact foreground command with a 120000ms Bash timeout, and wait: ' + interrupt_command + '. Do not use background mode.',
        })
        (root / 'interrupt.requests.json').write_text(json.dumps(state['call'], indent=2))
        with (root / 'interrupt.jsonl').open('w') as out, (root / 'interrupt.stderr').open('w') as err:
            proc = subprocess.Popen([str(binary), 'run', '--no-approve', '--output', 'jsonl', '--run-timeout-seconds', '180', 'Delegate the requested task once.'], cwd=project, env=env, stdout=out, stderr=err, start_new_session=True)
            try:
                # Subscription latency can exceed 45 s. This is a readiness
                # bound, not the cancellation assertion: signal only after Bash
                # has written its live PID, and still require that PID to vanish.
                deadline = time.monotonic() + 120
                while not interrupt_pid.exists() and proc.poll() is None and time.monotonic() < deadline:
                    time.sleep(.05)
                assert interrupt_pid.exists(), 'CC did not start interrupt test command'
                proc.send_signal(signal.SIGINT)
                proc.wait(timeout=15)
            finally:
                stop_process(proc)
        pid = int(interrupt_pid.read_text())
        assert not Path(f'/proc/{pid}').exists(), f'Native command {pid} survived host cancellation'
        interrupt_events = events_from((root / 'interrupt.jsonl').read_text())
        finished = [event for event in interrupt_events if event.get('event') == 'run_finished']
        assert len(finished) == 1 and finished[0]['outcome'] == 'cancelled', 'Host did not emit terminal cancellation evidence'
        report['interrupt'] = {'exit': proc.returncode, 'pid': pid, 'run_finished': finished[-1], 'passed': True}
        (root / 'report.json').write_text(json.dumps(report, indent=2))
        print('PASS: real Bash child stopped after host SIGINT', flush=True)
        assert list((agent / 'sessions').rglob('*.jsonl')), 'No isolated Mimir sessions found'
        assert list((home / '.claude/projects').rglob('*.jsonl')), 'No isolated CC sessions found'
        if args.live_orchestrator:
            # Observe actual CC bridge model/usage, not Mimir's catalog label.
            # Native calls and version probes exec the real CLI without a wrapper.
            real_claude = shutil.which('claude', path=env['PATH'])
            assert real_claude
            tap_bin = root / 'bridge-stdio-tap'
            tap_bin.mkdir()
            tap = tap_bin / 'claude'
            tap.write_text(f'''#!/usr/bin/python3
import os
from pathlib import Path
import signal
import subprocess
import sys

real = {real_claude!r}
arguments = sys.argv[1:]
if '--no-session-persistence' not in arguments:
    os.execv(real, [real, *arguments])
# The real CLI stays in the host-owned process group and receives its signals.
# Keep the tee alive long enough to drain that CLI rather than intercepting work.
child = subprocess.Popen([real, *arguments], stdout=subprocess.PIPE)
signal.signal(signal.SIGTERM, lambda *_: None)
try:
    with (Path({str(root)!r}) / f'bridge-raw-{{os.getpid()}}.jsonl').open('wb') as evidence:
        while chunk := child.stdout.read1(65536):
            evidence.write(chunk)
            evidence.flush()
            sys.stdout.buffer.write(chunk)
            sys.stdout.buffer.flush()
except BrokenPipeError:
    child.terminate()
finally:
    try:
        child.wait(timeout=5)
    except subprocess.TimeoutExpired:
        child.terminate()
        try:
            child.wait(timeout=2)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait(timeout=2)
sys.exit(child.returncode)
''')
            tap.chmod(0o700)
            env['PATH'] = str(tap_bin) + os.pathsep + env['PATH']
            env.pop('ANTHROPIC_API_KEY', None)
            env.pop('CLAUDE_CODE_EFFORT_LEVEL', None)
            bridge = agent / 'plugins/dev.mimir.claude-code'
            bridge.mkdir()
            # Freeze both surfaces to the artifact admitted at suite startup,
            # even if a production worker rebuilds the source path meanwhile.
            shutil.copyfile(package / 'plugin.wasm', bridge / 'plugin.wasm')
            shutil.copyfile(source / 'plugins/claude-code/mimir-plugin.toml', bridge / 'mimir-plugin.toml')
            settings = json.loads((agent / 'settings.json').read_text())
            settings.update(defaultProvider='claude-bridge', defaultModel='sonnet')
            (agent / 'settings.json').write_text(json.dumps(settings))
            result = execute('live-orchestrator', [str(binary), 'run', '--no-approve', '--output', 'jsonl', '--run-timeout-seconds', '180',
                f'Use the claude_code tool exactly once to delegate this repository check to native Opus 5.5 with medium reasoning: inspect the exact file {plugin / "src/native.rs"} in the owned clone {project} and quote the serde deny_unknown_fields attribute on ClaudeCode. Set working_directory to {project}, mode read, and do not edit or access the original repository. Do not use the agent tool or do the check yourself. After the tool reports, summarize its finding and include LIVE_ORCHESTRATION_OK.'], 210)
            assert result.returncode == 0, result.stderr
            events = events_from(result.stdout)
            ends = [event for event in events if event.get('event') == 'tool_end' and event.get('name') == 'claude_code']
            assert len(ends) == 1 and not ends[0]['is_error'], ends
            assert 'LIVE_ORCHESTRATION_OK' in result.stdout
            finished = [event for event in events if event.get('event') == 'run_finished']
            assert len(finished) == 1 and finished[0]['outcome'] == 'completed', finished
            catalog_models = [event['model'] for event in events if event.get('event') == 'model_response_start']
            assert catalog_models and set(catalog_models) == {'claude-bridge/sonnet'}, catalog_models
            raw_records = [record for path in root.glob('bridge-raw-*.jsonl')
                           for record in events_from(path.read_text())]
            bridge_usage = [record['message'] for record in raw_records
                            if record.get('type') == 'assistant' and record.get('message', {}).get('usage')]
            served = sorted({message['model'] for message in bridge_usage})
            assert served == ['claude-sonnet-5'], served
            (root / 'bridge-served-usage.json').write_text(json.dumps(bridge_usage, indent=2))
            session_files = list((agent / 'sessions').rglob(f"{finished[0]['session_id']}.jsonl"))
            assert len(session_files) == 1, session_files
            entries = events_from(session_files[0].read_text())
            results = [entry['payload'] for entry in entries
                       if entry.get('type') == 'message' and entry['payload'].get('role') == 'toolResult'
                       and entry['payload'].get('toolName') == 'claude_code']
            assert len(results) == 1 and not results[0]['isError'], results
            native = report_from(results[0]['content'])
            assert native and not native['is_error'], native
            assert 'claude-opus-5-5' in native['models'], native
            assert 'deny_unknown_fields' in native['result'], native
            (root / 'live-orchestrator.tool-result.json').write_text(json.dumps(native, indent=2))
            report['orchestrator'] = {'exit': result.returncode, 'passed': True,
                                      'catalog_models': catalog_models, 'served_models': served,
                                      'native_served_models': native['models'],
                                      'run_finished': finished[0]}
            (root / 'report.json').write_text(json.dumps(report, indent=2))
            print('PASS: live Sonnet orchestrator delegated to native Opus', flush=True)
        report['suite_passed'] = True
        report['passed_checks'] = len(report['cases']) + int('coding_test' in report) + int('interrupt' in report) + int(args.live_orchestrator)
        (root / 'report.json').write_text(json.dumps(report, indent=2))
        print('PASS: selected installed native acceptance checks', flush=True)
    except BaseException as error:
        report['failure'] = {'type': type(error).__name__, 'message': str(error)}
        (root / 'report.json').write_text(json.dumps(report, indent=2))
        raise
    finally:
        if credential.is_symlink() and credential.readlink() == login:
            credential.unlink()
        server.shutdown()
        server.server_close()
        thread.join()


if __name__ == '__main__':
    signal.signal(signal.SIGTERM, terminated)
    main()
