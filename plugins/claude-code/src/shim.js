// claude-bridge shim: a localhost HTTP MCP server that Claude Code connects
// to, driven by the Mimir plugin over stdio.
//
// Control protocol (JSON lines on stdio):
//   stdin:  {"type":"tools","tools":[{name,description,inputSchema}]}
//           {"type":"resolve","toolUseId","content":[blocks],"isError"}
//   stdout: {"type":"ready","port":N}
//           {"type":"call","toolUseId","name","arguments"}
//           {"type":"log","message"}
//
// MCP over HTTP (any POST path): initialize, tools/list, tools/call, ping.
// tools/call responses are SSE streams held open until the plugin resolves
// the call, so Claude Code blocks exactly until Mimir's tool result arrives.
// Claude Code retries a call for the same tool use id; every request for one
// id receives the same result.
//
// Attribution: the tool-use-id correlation through the tools/call `_meta`
// field follows the approach documented in
// https://github.com/elidickinson/pi-claude-bridge (MIT).

const http = require("http");

const send = (obj) => process.stdout.write(JSON.stringify(obj) + "\n");
const log = (message) => send({ type: "log", message });

let tools = [];
// One shim process serves one turn: retain early and completed results until
// stdin closes so delayed MCP calls and retries cannot lose their result.
// toolUseId -> { result: null | {content, isError}, waiters: [{res, id, timer}] }
const pending = new Map();

function flush(entry) {
  for (const waiter of entry.waiters.splice(0)) {
    if (waiter.timer) clearInterval(waiter.timer);
    try {
      waiter.res.write(
        "data: " +
          JSON.stringify({
            jsonrpc: "2.0",
            id: waiter.id,
            result: { content: entry.result.content, isError: !!entry.result.isError },
          }) +
          "\n\n"
      );
      waiter.res.end();
    } catch (_) {
      /* the client went away */
    }
  }
}

function sseStart(res, id) {
  res.writeHead(200, {
    "content-type": "text/event-stream",
    "cache-control": "no-cache",
  });
  res.write(": pending\n\n");
  const timer = setInterval(() => {
    try {
      res.write(": keepalive\n\n");
    } catch (_) {
      clearInterval(timer);
    }
  }, 15000);
  return { res, id, timer };
}

const server = http.createServer((req, res) => {
  if (req.method !== "POST") {
    if (req.method === "DELETE") {
      res.writeHead(204);
      res.end();
    } else {
      res.writeHead(405, { "content-type": "application/json" });
      res.end(
        JSON.stringify({
          jsonrpc: "2.0",
          id: null,
          error: { code: -32601, message: "method not found" },
        })
      );
    }
    return;
  }
  let body = "";
  req.on("data", (chunk) => (body += chunk));
  req.on("error", () => {});
  req.on("end", () => {
    let msg;
    try {
      msg = JSON.parse(body);
    } catch (_) {
      res.writeHead(400);
      res.end();
      return;
    }
    handle(msg, res);
  });
});

function jsonReply(res, status, payload, sessionId) {
  const headers = { "content-type": "application/json" };
  if (sessionId) headers["mcp-session-id"] = sessionId;
  res.writeHead(status, headers);
  res.end(JSON.stringify(payload));
}

function handle(msg, res) {
  if (msg.method === "initialize") {
    jsonReply(
      res,
      200,
      {
        jsonrpc: "2.0",
        id: msg.id,
        result: {
          protocolVersion:
            (msg.params && msg.params.protocolVersion) || "2025-06-18",
          capabilities: { tools: {} },
          serverInfo: { name: "claude-bridge", version: "0.1.0" },
        },
      },
      "s-" + Math.random().toString(36).slice(2, 10)
    );
    return;
  }
  if (msg.id === undefined) {
    res.writeHead(202);
    res.end();
    return;
  }
  if (msg.method === "ping") {
    jsonReply(res, 200, { jsonrpc: "2.0", id: msg.id, result: {} });
    return;
  }
  if (msg.method === "tools/list") {
    jsonReply(res, 200, { jsonrpc: "2.0", id: msg.id, result: { tools } });
    return;
  }
  if (msg.method === "tools/call") {
    const params = msg.params || {};
    const meta = params._meta || {};
    const toolUseId =
      meta["claudecode/toolUseId"] || meta.toolUseId || null;
    if (typeof toolUseId !== "string" || toolUseId.length === 0) {
      jsonReply(res, 200, {
        jsonrpc: "2.0",
        id: msg.id,
        error: { code: -32602, message: "tools/call requires a nonempty string tool use id" },
      });
      return;
    }
    let entry = pending.get(toolUseId);
    if (!entry) {
      entry = { result: null, waiters: [] };
      pending.set(toolUseId, entry);
      send({
        type: "call",
        toolUseId,
        name: params.name || "",
        arguments: params.arguments || {},
      });
    }
    const waiter = sseStart(res, msg.id);
    entry.waiters.push(waiter);
    if (entry.result) flush(entry);
    return;
  }
  jsonReply(res, 200, {
    jsonrpc: "2.0",
    id: msg.id,
    error: { code: -32601, message: "unknown method " + msg.method },
  });
}

let buffered = "";
process.stdin.setEncoding("utf8");
process.stdin.on("data", (chunk) => {
  buffered += chunk;
  let index;
  while ((index = buffered.indexOf("\n")) >= 0) {
    const line = buffered.slice(0, index).trim();
    buffered = buffered.slice(index + 1);
    if (!line) continue;
    let msg;
    try {
      msg = JSON.parse(line);
    } catch (_) {
      log("ignoring malformed control line");
      continue;
    }
    if (msg.type === "tools") {
      tools = msg.tools || [];
    } else if (msg.type === "resolve") {
      if (typeof msg.toolUseId !== "string" || msg.toolUseId.length === 0) {
        log("ignoring resolve with invalid tool use id");
        continue;
      }
      let entry = pending.get(msg.toolUseId);
      if (!entry) {
        // Mimir can finish a streamed tool use before Claude Code calls MCP.
        entry = { result: null, waiters: [] };
        pending.set(msg.toolUseId, entry);
      }
      entry.result = { content: msg.content || [], isError: !!msg.isError };
      flush(entry);
    }
  }
});
process.stdin.on("end", () => process.exit(0));
process.stdin.on("error", () => process.exit(0));

server.on("error", (error) => {
  log("http server error: " + error.message);
  process.exit(1);
});

server.listen(0, "127.0.0.1", () => {
  send({ type: "ready", port: server.address().port });
});
