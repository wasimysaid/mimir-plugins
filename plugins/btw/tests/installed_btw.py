"""Real-PTY, credential-free acceptance of the built /btw plugin.

Requires Python packages pyte and Pillow. No Cargo builds or ordinary installs.
Usage: python installed_btw.py /absolute/mimir /absolute/mimir_btw.wasm /project/target/btw/run-N
The output directory must not exist. All app state stays below it.
"""
import argparse
import codecs
import fcntl
import hashlib
import http.server
import json
import os
from pathlib import Path
import pty
import queue
import select
import shutil
import signal
import socket
import struct
import subprocess
import termios
import threading
import time

import pyte
from PIL import Image, ImageDraw, ImageFont

MARKER = 'MAIN_CONTEXT_CEDAR_9f7342'
MAIN_ANSWER = 'MAIN_ACK_CEDAR_9f7342'
QUESTION = 'SIDE_QUESTION_82d1: What was the main marker?'
ANSWER = '**SIDE_ANSWER_82d1**: The main marker is ' + MARKER + '.\n\n- **Decision:** Keep the main task separate.\n- Read `src/main.rs`; do not execute tools.'
CANCEL = 'SIDE_CANCEL_639a: Hold this request.'
EDITOR = 'SIDE_EDITOR_47af: Repeat the main marker.'
EDITOR_ANSWER = 'EDITOR_ANSWER_47af: ' + MARKER
FOLLOWUP = 'MAIN_FOLLOWUP_136b: Continue without side exchanges.'
LONG_QUESTION = 'SIDE_LONG_729c: ' + ('Explain the main context carefully. ' * 18)
LONG_ANSWER = 'LONG_ANSWER_729c: ' + MARKER


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('wasm', type=Path)
    parser.add_argument('output', type=Path)
    args = parser.parse_args()
    binary, wasm, root = (p.resolve() for p in (args.binary, args.wasm, args.output))
    assert binary.is_file() and wasm.is_file(), 'Build artifacts must exist before running'
    assert 'target' in root.parts, 'Evidence and isolated state must be under a project target/'
    root.mkdir(parents=True, exist_ok=False)
    for name in ('home', 'agent', 'project'):
        (root / name).mkdir()
    agent = root / 'agent'
    package = agent / 'plugins/dev.mimir.btw'
    package.mkdir(parents=True)
    shutil.copyfile(wasm, package / 'plugin.wasm')
    shutil.copyfile(Path(__file__).resolve().parents[1] / 'mimir-plugin.toml', package / 'mimir-plugin.toml')
    requests = []
    pending = queue.Queue()
    stopping = threading.Event()

    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
            record = {'path': self.path, 'body': body, 'cancelled': False}
            requests.append(record)
            gate = threading.Event()
            reply = []
            pending.put((record, gate, reply))
            while not gate.wait(.05):
                if stopping.is_set():
                    return
                if select.select([self.connection], [], [], 0)[0]:
                    if not self.connection.recv(1, socket.MSG_PEEK):
                        record['cancelled'] = True
                        return
            payload = ''.join('data: ' + json.dumps(item) + '\n\n' for item in [
                {'choices': [{'index': 0, 'delta': {'content': reply[0]}, 'finish_reason': None}]},
                {'choices': [{'index': 0, 'delta': {}, 'finish_reason': 'stop'}]},
            ]) + 'data: [DONE]\n\n'
            data = payload.encode()
            try:
                self.send_response(200)
                self.send_header('Content-Type', 'text/event-stream')
                self.send_header('Content-Length', str(len(data)))
                self.end_headers()
                self.wfile.write(data)
            except (BrokenPipeError, ConnectionResetError):
                record['cancelled'] = True

    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    (agent / 'settings.json').write_text(json.dumps({
        'defaultProvider': 'fixture', 'defaultModel': 'offline',
        'classifier': {'provider': 'missing', 'model': 'missing'},
        'defaultProjectTrust': 'always',
    }))
    (agent / 'models.json').write_text(json.dumps({'providers': {'fixture': {
        'name': 'Offline fixture', 'baseUrl': f'http://127.0.0.1:{server.server_port}/v1',
        'cacheHints': {'enabled': True, 'promptCacheKey': True, 'sessionId': True},
        'api': 'openai-chat-completions', 'auth': 'none', 'models': {'offline': {
            'name': 'offline', 'reasoning': True, 'limit': {'context': 32000}, 'input': ['text'],
        }},
    }}}))
    # Construct an allowlisted environment instead of inheriting provider credentials.
    env = {'PATH': os.environ['PATH'], 'HOME': str(root / 'home'), 'TERM': 'xterm-256color',
           'LANG': 'C.UTF-8', 'MIMIR_CODING_AGENT_DIR': str(agent),
           'MIMIR_MODELS_PATH': str(agent / 'catalog.json'), 'MIMIR_DISABLE_MODELS_FETCH': '1',
           'MIMIR_MOUSE_CAPTURE': '0'}
    master, slave = pty.openpty()
    rows, cols = 40, 120
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', rows, cols, 0, 0))
    command = [str(binary), '--no-approve']
    proc = subprocess.Popen(command, cwd=root / 'project', env=env,
                            stdin=slave, stdout=slave, stderr=slave, start_new_session=True)
    os.close(slave)
    raw = bytearray()
    screen = pyte.Screen(cols, rows)
    stream = pyte.Stream(screen)
    decoder = codecs.getincrementaldecoder('utf-8')('replace')
    checks = []
    report = {'command': command, 'cwd': str(root / 'project'), 'environment': env,
              'binary_sha256': hashlib.sha256(binary.read_bytes()).hexdigest(),
              'wasm_sha256': hashlib.sha256(wasm.read_bytes()).hexdigest(), 'checks': checks}

    def drain(seconds=.3):
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            if select.select([master], [], [], .03)[0]:
                try:
                    data = os.read(master, 65536)
                except OSError:
                    break
                if not data:
                    break
                raw.extend(data)
                stream.feed(decoder.decode(data))

    def text():
        return '\n'.join(screen.display)

    def wait_for(needle, timeout=20):
        deadline = time.monotonic() + timeout
        while needle not in text() and time.monotonic() < deadline and proc.poll() is None:
            drain(.1)
        assert needle in text(), f'Missing {needle!r}:\n{text()}'
        drain(.15)

    def send(value):
        os.write(master, value.encode())
        drain()

    def capture(name):
        (root / (name + '.txt')).write_text(text())
        cells = [[screen.buffer[y][x]._asdict() for x in range(screen.columns)]
                 for y in range(screen.lines)]
        (root / (name + '.cells.json')).write_text(json.dumps(cells))
        font = ImageFont.truetype('/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf', 15)
        image = Image.new('RGB', (screen.columns * 10 + 20, screen.lines * 20 + 20), '#15171a')
        draw = ImageDraw.Draw(image)
        colors = {'default': '#d8d8d8', 'black': '#15171a', 'white': '#d8d8d8',
                  'brightblack': '#777777', 'brightwhite': '#ffffff', 'red': '#dd6666',
                  'green': '#66cc88', 'blue': '#6699dd', 'cyan': '#66cccc',
                  'magenta': '#cc88cc', 'yellow': '#cccc77'}
        def rgb(value, default):
            if value == 'default':
                return default
            if len(value) == 6 and all(c in '0123456789abcdef' for c in value):
                return '#' + value
            return colors.get(value, default)

        for y, row in enumerate(cells):
            for x, cell in enumerate(row):
                fg = rgb(cell['fg'], '#d8d8d8')
                bg = rgb(cell['bg'], '#15171a')
                if cell['reverse']:
                    fg, bg = bg, fg
                px, py = 10 + x * 10, 10 + y * 20
                draw.rectangle((px, py, px + 9, py + 19), fill=bg)
                draw.text((px, py), cell['data'], font=font, fill=fg)
        image.save(root / (name + '.png'))

    def resize(lines, columns):
        screen.resize(lines=lines, columns=columns)
        fcntl.ioctl(master, termios.TIOCSWINSZ, struct.pack('HHHH', lines, columns, 0, 0))
        os.killpg(proc.pid, signal.SIGWINCH)
        drain(1)


    def take(needle):
        deadline = time.monotonic() + 20
        while pending.empty() and time.monotonic() < deadline:
            drain(.1)
        record, gate, reply = pending.get(timeout=1)
        assert needle in json.dumps(record['body']), record
        return record, gate, reply

    def respond(request, answer):
        request[2].append(answer)
        request[1].set()

    def hint(command_text, hint_text, name):
        send(command_text)
        wait_for(hint_text)
        capture(name)
        y = next(y for y, line in enumerate(screen.display) if command_text + ' ' + hint_text in line)
        x = screen.display[y].index(hint_text)
        color = screen.buffer[y][x].fg
        # The default Nord theme uses blue-gray TEXT_DIM, not equal RGB channels.
        assert color == '4c566a', f'Expected default theme TEXT_DIM, got {color}'
        command_x = screen.display[y].index(command_text)
        assert screen.buffer[y][command_x].fg != color, 'Hint must be dimmer than command text'
        checks.append({'name': name, 'hint_color': color})
        send('\x7f' * len(command_text))

    try:
        wait_for('offline', 40)
        capture('01-startup')
        hint('/btw', '[question]', '02-btw-hint')
        hint('/effort', '[off|minimal|low|medium|high|xhigh|max]', '03-effort-hint')
        send('Remember the unique project marker ' + MARKER + '.\r')
        main_request = take(MARKER)
        respond(main_request, MAIN_ANSWER)
        wait_for(MAIN_ANSWER)
        capture('04-main-seeded')
        send('/btw\r')
        wait_for('Enter to ask')
        capture('04b-question-editor')
        send(QUESTION + '\r')
        side = take(QUESTION)
        messages = side[0]['body']['messages']
        assert MARKER in json.dumps(messages) and MAIN_ANSWER in json.dumps(messages), messages
        main_body, side_body = main_request[0]['body'], side[0]['body']
        assert not side_body.get('tools'), 'Side inference must not advertise tools'
        assert side_body.get('tool_choice') in (None, 'none'), 'Side inference must disable tool use'
        side_id = side_body.get('session_id')
        assert side_id and side_id != main_body.get('session_id'), 'Side thread needs independent routing'
        assert side_body.get('prompt_cache_key') and side_body['prompt_cache_key'] != main_body.get('prompt_cache_key')
        checks.append({'name': 'independent_tool_free_side_thread'})
        wait_for('Answering')
        assert MAIN_ANSWER in text(), 'Composer view obscured main transcript'
        loading_row = next(line for line in screen.display if 'Answering' in line)
        assert loading_row.strip().split('Answering')[0].strip(), 'Loading needs a visible thinking glyph'
        question_row = next(i for i, line in enumerate(screen.display) if QUESTION in line)
        assert screen.display[question_row].index('/btw') >= 2, 'Panel needs left padding'
        assert any('─' * 20 in line for line in screen.display[:question_row]), 'Missing separator above panel'
        assert not screen.display[-1].strip(), 'Panel controls must not touch the bottom edge'
        capture('05-loading')
        # No main stream, keyboard input, or side response may drive these frames.
        glyphs = set()
        changes = 0
        previous = None
        for _ in range(40):
            drain(.05)
            line = next(line for line in screen.display if 'Answering' in line)
            glyph = line.strip().split('Answering')[0].strip()
            glyphs.add(glyph)
            changes += previous is not None and glyph != previous
            previous = glyph
        assert len(glyphs) >= 5 and changes >= 10, (glyphs, changes)
        checks.append({'name': 'spinner_animates_with_main_idle',
                       'unique_frames': len(glyphs), 'frame_changes': changes})
        respond(side, ANSWER)
        wait_for('SIDE_ANSWER_82d1')
        assert '[follow-up]' not in text() and 'Enter to follow up' not in text()
        assert '**' not in text() and '`src/main.rs`' not in text(), 'Markdown source leaked into answer'
        bold_row = next(i for i, line in enumerate(screen.display) if 'SIDE_ANSWER_82d1' in line)
        bold_x = screen.display[bold_row].index('SIDE_ANSWER_82d1')
        assert screen.buffer[bold_row][bold_x].bold, 'Markdown emphasis was not rendered'
        checks.append({'name': 'markdown_spacing_separator_and_no_followup_field'})
        capture('06-answer-wide')
        main_row = next(i for i, line in enumerate(screen.display) if MAIN_ANSWER in line)
        answer_row = next(i for i, line in enumerate(screen.display) if 'SIDE_ANSWER_82d1' in line)
        assert answer_row > main_row, 'Side answer must render below main transcript'
        checks.append({'name': 'main_context_and_composer_answer', 'main_row': main_row, 'side_row': answer_row})
        resize(24, 80)
        wait_for('SIDE_ANSWER_82d1')
        wait_for('Esc to close')
        capture('07-answer-narrow')
        send('\x1b')
        assert 'SIDE_ANSWER_82d1' not in text(), text()
        capture('08-restored')
        send('/btw\r')
        wait_for('SIDE_ANSWER_82d1')
        assert '[follow-up]' not in text()
        send('\x1b')
        send('/btw SIDE_FOLLOWUP_RETAINED: What did you just answer?\r')
        follow_side = take('SIDE_FOLLOWUP_RETAINED')
        follow_body = follow_side[0]['body']
        assert follow_body['session_id'] == side_id
        assert follow_body['prompt_cache_key'] == side_body['prompt_cache_key']
        assert follow_body['messages'][:len(messages)] == messages
        assert any(m.get('role') == 'assistant' and m.get('content') == ANSWER for m in follow_body['messages'])
        respond(follow_side, 'SIDE_RETAINED_OK')
        wait_for('SIDE_RETAINED_OK')
        capture('08b-resumed-followup')
        checks.append({'name': 'resume_retains_successful_thread_prefix_and_routing'})
        send('\x1b')
        send('/btw ' + CANCEL + '\r')
        cancelled = take(CANCEL)
        wait_for('Answering')
        capture('09-cancel-loading')
        send('\x1b')
        deadline = time.monotonic() + 10
        while not cancelled[0]['cancelled'] and time.monotonic() < deadline:
            drain(.1)
        assert cancelled[0]['cancelled'], 'Esc did not close the pending inference HTTP connection'
        assert 'Answering' not in text(), text()
        capture('10-cancel-restored')
        checks.append({'name': 'escape_cancels_inference_and_restores', 'http_closed': True})
        send('/btw\r')
        wait_for('Cancelled.')
        capture('11-reopened-cancelled')
        assert '[follow-up]' not in text()
        send('\x1b')
        send('/btw ' + EDITOR + '\r')
        edited = take(EDITOR)
        assert CANCEL not in json.dumps(edited[0]['body']), 'Cancelled question entered side history'
        assert edited[0]['body']['session_id'] == cancelled[0]['body']['session_id']
        respond(edited, EDITOR_ANSWER)
        wait_for('EDITOR_ANSWER_47af')
        capture('12-editor-answer')
        # Cross the early side-thread budget without approaching the model window.
        bulk_answers = []
        for index in range(4):
            send('\x1b')
            send(f'/btw SIDE_BULK_{index}: Retain these details.\r')
            bulk = take(f'SIDE_BULK_{index}')
            answer = f'SIDE_BULK_ANSWER_{index}: ' + ('reference detail ' * 750)
            bulk_answers.append(answer)
            respond(bulk, answer)
            wait_for(f'SIDE_BULK_ANSWER_{index}')
        send('\x1b')
        send('/btw SIDE_COMPACT: What should we remember?\r')
        summary = take('Summarize this conversation')
        assert summary[0]['body']['session_id'] != edited[0]['body']['session_id']
        assert not summary[0]['body'].get('tools')
        assert 'SIDE_BULK_ANSWER_0' in json.dumps(summary[0]['body'])
        respond(summary, 'SIDE_COMPACT_SUMMARY: Main marker ' + MARKER + '; earlier side details retained.')
        compacted = take('SIDE_COMPACT:')
        compacted_text = json.dumps(compacted[0]['body'])
        assert compacted[0]['body']['session_id'] == edited[0]['body']['session_id']
        assert 'SIDE_COMPACT_SUMMARY' in compacted_text
        assert bulk_answers[-1] in compacted_text and bulk_answers[-2] in compacted_text
        assert bulk_answers[0] not in compacted_text
        respond(compacted, 'SIDE_COMPACT_OK')
        wait_for('SIDE_COMPACT_OK')
        capture('12b-compacted-followup')
        checks.append({'name': 'early_summary_compaction_retains_recent_exchanges'})
        send('\x1b')
        send('/btw ' + LONG_QUESTION + '\r')
        long_request = take('SIDE_LONG_729c')
        resize(10, 80)
        capture('13-long-question-tiny-loading')
        respond(long_request, LONG_ANSWER)
        drain(1)
        capture('14-long-question-tiny-initial')
        pages = 0
        while 'LONG_ANSWER_729c' not in text() and pages < 20:
            send('\x1b[6~')  # PageDown, not arrow navigation.
            pages += 1
        wait_for('LONG_ANSWER_729c', 2)
        wait_for('Esc to close', 2)
        capture('15-long-question-tiny-paged')
        assert pages > 0, 'Long question should require scrolling in this tiny viewport'
        checks.append({'name': 'tiny_long_question_answer_accessible', 'size': [80, 10],
                       'page_down_count': pages, 'question_bytes': len(LONG_QUESTION.encode())})
        send('\x1b')
        resize(24, 80)

        # The side command must be admitted while the main inference is pending,
        # and closing it must not cancel that main inference.
        send('MAIN_BUSY_917a: Keep working.\r')
        busy_main = take('MAIN_BUSY_917a')
        send('/btw SIDE_BUSY_548a: What is our project marker?\r')
        busy_side = take('SIDE_BUSY_548a')
        assert not busy_side[0]['body'].get('tools')
        assert busy_side[0]['body']['session_id'] != busy_main[0]['body']['session_id']
        assert not busy_main[0]['cancelled'], 'Opening /btw cancelled main inference'
        respond(busy_side, 'BUSY_SIDE_ANSWER_548a: ' + MARKER)
        wait_for('BUSY_SIDE_ANSWER_548a')
        capture('16-busy-side-answer')
        send('\x1b')
        assert not busy_main[0]['cancelled'], 'Closing /btw cancelled main inference'
        respond(busy_main, 'MAIN_BUSY_DONE_917a')
        wait_for('MAIN_BUSY_DONE_917a')
        checks.append({'name': 'side_question_during_main_inference', 'main_cancelled': False})
        send('/btw SIDE_FROZEN_548a: Continue our side thread.\r')
        frozen = take('SIDE_FROZEN_548a')
        assert frozen[0]['body']['session_id'] == busy_side[0]['body']['session_id']
        assert 'MAIN_BUSY_DONE_917a' not in json.dumps(frozen[0]['body']), 'Side seed unexpectedly refreshed'
        respond(frozen, 'SIDE_FROZEN_OK')
        wait_for('SIDE_FROZEN_OK')
        send('\x1b')
        checks.append({'name': 'main_snapshot_frozen_across_followups'})

        send(FOLLOWUP + '\r')
        followup = take(FOLLOWUP)
        serialized = json.dumps(followup[0]['body']['messages'])
        for forbidden in (QUESTION, ANSWER, CANCEL, EDITOR, EDITOR_ANSWER, LONG_QUESTION, LONG_ANSWER, 'SIDE_BUSY_548a', 'BUSY_SIDE_ANSWER_548a', 'SIDE_FOLLOWUP_RETAINED', 'SIDE_RETAINED_OK', 'SIDE_COMPACT', 'SIDE_BULK', 'SIDE_FROZEN'):
            assert forbidden not in serialized, 'Side exchange leaked into next main request: ' + forbidden
        respond(followup, 'MAIN_CONTINUED_136b')
        wait_for('MAIN_CONTINUED_136b')
        capture('16-main-continued')
        assert 'not current for this owner' not in text(), 'Stale contribution generation error leaked into main transcript'
        assert 'not current for this owner' not in raw.decode('utf-8', errors='replace'), 'Stale contribution generation error appeared during the flow'
        checks.append({'name': 'no_stale_generation_diagnostics'})
        send('\x03')
        if proc.poll() is None:
            send('\x03')
        drain(3)
        assert proc.poll() is not None, 'Graceful shutdown did not settle'
        assert proc.returncode == 0, proc.returncode
        sessions = list((agent / 'sessions').rglob('*.jsonl'))
        assert sessions, 'No isolated persisted main session found'
        persisted = '\n'.join(p.read_text() for p in sessions)
        assert MARKER in persisted and MAIN_ANSWER in persisted and FOLLOWUP in persisted
        for forbidden in (QUESTION, ANSWER, CANCEL, EDITOR, EDITOR_ANSWER, LONG_QUESTION, LONG_ANSWER, 'SIDE_BUSY_548a', 'BUSY_SIDE_ANSWER_548a'):
            assert forbidden not in persisted, 'Side exchange persisted in main history: ' + forbidden
        assert not list((root / 'home').rglob('*.jsonl')), 'Session escaped explicit agent directory'
        checks.extend([{'name': 'bare_editor_and_resize', 'sizes': [[120, 40], [80, 24], [80, 10]]},
                       {'name': 'main_history_isolation', 'session_files': [str(p.relative_to(root)) for p in sessions]},
                       {'name': 'settled_exit', 'exit_code': proc.returncode}])
        report['passed'] = True
    except BaseException as exc:
        report['passed'] = False
        report['error'] = repr(exc)
        capture('failure')
        raise
    finally:
        if proc.poll() is None:
            os.killpg(proc.pid, signal.SIGTERM)
            proc.wait(timeout=10)
        stopping.set()
        server.shutdown()
        server.server_close()
        thread.join(timeout=5)
        (root / 'capture.ansi').write_bytes(raw)
        (root / 'requests.json').write_text(json.dumps(requests, indent=2))
        report['pty_bytes'] = len(raw)
        report['request_count'] = len(requests)
        (root / 'evidence.json').write_text(json.dumps(report, indent=2) + '\n')
        os.close(master)
    print(json.dumps(report, indent=2))


if __name__ == '__main__':
    main()
