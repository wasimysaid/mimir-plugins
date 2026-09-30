const assert = require("node:assert/strict");
const { spawn } = require("node:child_process");
const { once } = require("node:events");
const http = require("node:http");
const path = require("node:path");
const readline = require("node:readline");
const { test } = require("node:test");

async function startShim(t) {
  const child = spawn(process.execPath, [path.join(__dirname, "../src/shim.js")], {
    stdio: ["pipe", "pipe", "pipe"],
  });
  const exited = once(child, "exit");
  const messages = [];
  let stderr = "";
  child.stderr.on("data", (chunk) => (stderr += chunk));
  readline.createInterface({ input: child.stdout }).on("line", (line) => {
    messages.push(JSON.parse(line));
  });
  t.after(async () => {
    child.stdin.end();
    const timer = setTimeout(() => child.kill("SIGKILL"), 2000);
    try {
      const [code] = await exited;
      assert.equal(code, 0, stderr);
    } finally {
      clearTimeout(timer);
    }
  });
  async function until(predicate) {
    const deadline = Date.now() + 2000;
    while (!predicate()) {
      assert.ok(Date.now() < deadline, "timed out waiting for shim output: " + stderr);
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
  }
  await until(() => messages.some((msg) => msg.type === "ready"));
  const port = messages.find((msg) => msg.type === "ready").port;
  function post(msg) {
    return new Promise((resolve, reject) => {
      const req = http.request({ host: "127.0.0.1", port, method: "POST" }, (res) => {
        let body = "";
        res.setEncoding("utf8");
        res.on("data", (chunk) => (body += chunk));
        res.on("error", reject);
        res.on("end", () => {
          clearTimeout(timer);
          try {
            const data = body.split("\n").find((line) => line.startsWith("data: "));
            resolve(JSON.parse(data ? data.slice(6) : body));
          } catch (error) {
            reject(error);
          }
        });
      });
      const timer = setTimeout(() => req.destroy(new Error("MCP response timed out")), 1000);
      req.on("error", (error) => {
        clearTimeout(timer);
        reject(error);
      });
      req.end(JSON.stringify(msg));
    });
  }
  function control(msg) {
    child.stdin.write(JSON.stringify(msg) + "\n");
  }
  async function barrier() {
    // Observing the catalog proves all preceding control lines were consumed.
    const name = "barrier-" + Math.random();
    control({ type: "tools", tools: [{ name }] });
    const deadline = Date.now() + 2000;
    while (true) {
      const reply = await post({ jsonrpc: "2.0", id: 0, method: "tools/list" });
      if (reply.result.tools[0]?.name === name) return;
      assert.ok(Date.now() < deadline, "control barrier timed out");
    }
  }
  function call(toolUseId, id = 1, key = "claudecode/toolUseId") {
    return post({ jsonrpc: "2.0", id, method: "tools/call", params: {
      name: "read_file", arguments: { path: "example" }, _meta: { [key]: toolUseId },
    } });
  }
  return { control, barrier, call, messages, until };
}

const result = { content: [{ type: "text", text: "early result" }], isError: true };

test("an early result reaches the matching MCP call and its retries", async (t) => {
  const shim = await startShim(t);
  shim.control({ type: "resolve", toolUseId: "early", ...result });
  await shim.barrier();
  assert.deepEqual(await shim.call("early", 10), { jsonrpc: "2.0", id: 10, result });
  assert.deepEqual(await shim.call("early", 11, "toolUseId"), { jsonrpc: "2.0", id: 11, result });
  assert.equal(shim.messages.filter((msg) => msg.type === "call").length, 0);
});

test("pending calls and concurrent retries receive only their correlated result", async (t) => {
  const shim = await startShim(t);
  const first = shim.call("waiting", 20);
  const retry = shim.call("waiting", 21);
  await shim.until(() => shim.messages.some((msg) => msg.type === "call"));
  shim.control({ type: "resolve", toolUseId: "other", content: [] });
  shim.control({ type: "resolve", toolUseId: "waiting", ...result });
  assert.deepEqual(await first, { jsonrpc: "2.0", id: 20, result });
  assert.deepEqual(await retry, { jsonrpc: "2.0", id: 21, result });
  assert.equal(shim.messages.filter((msg) => msg.type === "call").length, 1);
});

test("correlation IDs must be nonempty strings on both transports", async (t) => {
  const shim = await startShim(t);
  for (const toolUseId of [undefined, null, "", 42, {}, []]) {
    shim.control({ type: "resolve", toolUseId, ...result });
  }
  await shim.barrier();
  assert.equal(shim.messages.filter((msg) =>
    msg.type === "log" && msg.message === "ignoring resolve with invalid tool use id"
  ).length, 6);
  for (const toolUseId of [undefined, null, "", 42, {}, []]) {
    const reply = await shim.call(toolUseId);
    assert.equal(reply.error?.code, -32602);
  }
  assert.equal(shim.messages.filter((msg) => msg.type === "call").length, 0);
});
