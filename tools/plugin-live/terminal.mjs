// Test-only terminal: real browser input -> PTY -> unchanged production Mimir.
import http from 'node:http';
import { createReadStream, createWriteStream, mkdirSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import pty from 'node-pty';
import { WebSocketServer, WebSocket } from 'ws';

const [binary, cwd, capture, port = '9230'] = process.argv.slice(2);
if (!binary || !cwd || !capture || !process.env.MIMIR_CODING_AGENT_DIR) {
  throw new Error('MIMIR_CODING_AGENT_DIR=... node terminal.mjs BINARY CWD CAPTURE_PREFIX [PORT]');
}
mkdirSync(dirname(resolve(capture)), { recursive: true });
const raw = createWriteStream(`${capture}.ansi`, { flags: 'wx', mode: 0o600 });
const events = createWriteStream(`${capture}.events.jsonl`, { flags: 'wx', mode: 0o600 });
const record = (event) => events.write(`${JSON.stringify({ time: new Date().toISOString(), ...event })}\n`);
const origin = `http://127.0.0.1:${port}`;
const assets = new URL('./node_modules/@xterm/xterm/', import.meta.url);
const html = `<!doctype html><meta charset="utf-8"><title>Mimir live PTY</title>
<link rel="stylesheet" href="/xterm.css"><style>
body {margin:8px;background:#111;color:#ddd;font:14px monospace}
#terminal {width:max-content} button {margin:0 8px 8px 0}
</style><nav><button onclick="size(120,40)">120×40</button><button onclick="size(80,24)">80×24</button><button onclick="size(40,12)">40×12</button><span id="status"></span></nav>
<div id="terminal"></div><script src="/xterm.js"></script><script>
const terminal = window.terminal = new Terminal({cols:120,rows:40,fontSize:15,fontFamily:'monospace',scrollback:10000,theme:{background:'#111111'}});
terminal.open(document.getElementById('terminal'));
const socket = new WebSocket(location.origin.replace('http','ws'));
socket.onopen = () => terminal.focus();
socket.onmessage = ({data}) => {
  const event = JSON.parse(data);
  if (event.data !== undefined) terminal.write(event.data);
  if (event.exit !== undefined) document.getElementById('status').textContent = 'Exited '+event.exit;
};
terminal.onData(data => socket.send(JSON.stringify({input:data})));
window.size = (cols,rows) => {terminal.resize(cols,rows);socket.send(JSON.stringify({cols,rows}));terminal.focus()};
</script>`;
const server = http.createServer((request, response) => {
  const asset = { '/xterm.js': ['lib/xterm.js', 'text/javascript'], '/xterm.css': ['css/xterm.css', 'text/css'] }[request.url];
  if (asset) {
    response.setHeader('Content-Type', asset[1]);
    createReadStream(fileURLToPath(new URL(asset[0], assets))).pipe(response);
  } else if (request.url === '/') {
    response.setHeader('Content-Type', 'text/html; charset=utf-8');
    response.end(html);
  } else {
    response.writeHead(404).end();
  }
});
const sockets = new WebSocketServer({ server, verifyClient: ({ origin: requestOrigin }) => requestOrigin === origin });
const child = pty.spawn(resolve(binary), ['--approve'], {
  name: 'xterm-256color', cols: 120, rows: 40, cwd: resolve(cwd),
  env: { ...process.env, COLORTERM: 'truecolor', MIMIR_DISABLE_MODELS_FETCH: '1' },
});
record({ started: child.pid, binary: resolve(binary), cwd: resolve(cwd), cols:120, rows:40 });
let history = '';
let exitCode;
let stopping = false;
const broadcast = event => {
  for (const socket of sockets.clients) if (socket.readyState === WebSocket.OPEN) socket.send(JSON.stringify(event));
};
child.onData(data => { history += data; raw.write(data); broadcast({ data }); });
child.onExit(({ exitCode: code, signal }) => {
  exitCode = code;
  record({ exit: code, signal });
  raw.end();
  broadcast({ exit: code });
  if (stopping) events.end();
});
sockets.on('connection', socket => {
  socket.send(JSON.stringify({ data: history, exit: exitCode }));
  socket.on('message', message => {
    const event = JSON.parse(message.toString());
    if (exitCode !== undefined) return;
    if (typeof event.input === 'string') { record({ input: event.input }); child.write(event.input); }
    if ([40,80,120].includes(event.cols) && [12,24,40].includes(event.rows)) {
      record({ cols:event.cols, rows:event.rows }); child.resize(event.cols,event.rows);
    }
  });
});
server.listen(Number(port), '127.0.0.1', () => console.log(`${origin} — PTY ${child.pid}`));
process.on('SIGTERM', () => {
  stopping = true;
  server.close();
  for (const socket of sockets.clients) socket.terminate();
  sockets.close();
  if (exitCode === undefined) child.kill();
  else events.end();
});
