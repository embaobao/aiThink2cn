"use strict";

// Mock-CDP 自检:伪 /json + 伪 DevTools WebSocket,拉起 daemon.js,断言:
// 首次注入 / 心跳丢失重注入 / config 热重载 / 断线重连 / target 增删 / 优雅退出。
// 运行:node checks/orca-mockcdp.js

const http = require("http");
const fs = require("fs");
const path = require("path");
const assert = require("assert");
const { spawn } = require("child_process");

const ORCA = path.resolve(__dirname, "..", "packages", "orca-injector");
const INJECT = path.join(ORCA, "inject.js");
const WebSocket = require(path.join(ORCA, "node_modules", "ws"));
const { WebSocketServer } = WebSocket;

// 心跳表达式必须与 daemon.js 里的 HEARTBEAT_EXPR 逐字一致:从源码里读出来,避免两边脱节
// (脱节过一次:mock 一直按旧表达式比较,心跳「永远丢失」,步骤 2 的断言是靠这个假通过的)
const HB_EXPR = /const HEARTBEAT_EXPR = "(.*)";\n/.exec(fs.readFileSync(path.join(ORCA, "daemon.js"), "utf8"))[1];
assert.ok(HB_EXPR.includes("__BSC__"), `heartbeat expression read from daemon.js: ${HB_EXPR.slice(0, 40)}…`);
const PORT = 19222;
const GW_PORT = 19223; // 假网关:只应答 /config,版本号可变(5d 验证「网关配置版本变了 → daemon 重注入页面」)
const CFG = path.join(__dirname, "config.yaml");
const WS_URL = `ws://127.0.0.1:${PORT}/devtools/page/TEST`;

const state = { hbValue: 1, exprs: [], connections: 0, enables: 0, sockets: new Set(), listed: true, garbage: false, hang: false };
const injections = () => state.exprs.filter((e) => e.includes("window.__BSCFG__ ="));
// 注入前导是 window.__BSCFG__ = <JSON>; —— 解析出来判断,不依赖序列化的空格细节
const pageCfg = (expr) => JSON.parse(/^window\.__BSCFG__ = (\{.*\}); window\.__BSC_REINJECT__ = (true|false);/.exec(expr).slice(1, 2)[0]);

function writeConfig(port) {
  // 只写 daemon 自己要读的段:网关地址(gateway)+ CDP;翻译策略不写在这,daemon 向网关要
  fs.writeFileSync(CFG, `# self-check override\norca:\n  cdp_url: http://127.0.0.1:${PORT}\n  poll_interval_s: 0.3\ngateway:\n  port: ${port}\n`);
}

const gwState = { version: 1, display: { style: "card" }, gets: 0, notModified: 0 };
const gw = http.createServer((req, res) => {
  if (req.url !== "/config") return res.writeHead(404).end();
  gwState.gets++;
  const etag = `"${gwState.version}"`;
  if (req.headers["if-none-match"] === etag) {
    gwState.notModified++;
    res.writeHead(304, { ETag: etag });
    return res.end();
  }
  res.writeHead(200, { "Content-Type": "application/json", ETag: etag });
  res.end(JSON.stringify({ policy: { min_chars: 6 }, display: gwState.display, links: { enabled: true, providers: ["path"] }, version: gwState.version }));
});

const server = http.createServer((req, res) => {
  if (req.url !== "/json") return res.writeHead(404).end();
  if (state.garbage) {
    res.writeHead(200, { "Content-Type": "text/html" });
    return res.end("<html>not json</html>");
  }
  res.writeHead(200, { "Content-Type": "application/json" });
  // webview 与无 wsUrl 的 page 都应被 daemon 忽略
  const list = [
    { id: "WV", type: "webview", title: "webview", url: "app://orca/wv", webSocketDebuggerUrl: `ws://127.0.0.1:${PORT}/devtools/page/WV` },
    { id: "NOWS", type: "page", title: "no-ws", url: "app://orca/no-ws" },
  ];
  if (state.listed) list.unshift({ id: "TEST", type: "page", title: "Orca", url: "app://orca/index.html", webSocketDebuggerUrl: WS_URL });
  res.end(JSON.stringify(list));
});
const wss = new WebSocketServer({ server, path: "/devtools/page/TEST" });
wss.on("connection", (ws) => {
  state.connections++;
  state.sockets.add(ws);
  ws.on("close", () => state.sockets.delete(ws));
  ws.on("message", (raw) => {
    const msg = JSON.parse(raw);
    if (state.hang) return; // 模拟卡死的页面:收得到消息,永不应答
    if (msg.method === "Runtime.enable") return ws.send(JSON.stringify({ id: msg.id, result: {} }));
    if (msg.method === "Runtime.evaluate") {
      const { expression } = msg.params;
      state.exprs.push(expression);
      const value = expression === HB_EXPR ? { alive: !!state.hbValue, log: [] } : undefined; // 与真实页面的返回同形:{ alive, log }
      state.enables += expression === HB_EXPR ? 1 : 0;
      return ws.send(JSON.stringify({ id: msg.id, result: { result: { type: typeof value, value } } }));
    }
    ws.send(JSON.stringify({ id: msg.id, error: { code: -32601, message: `mock: unsupported ${msg.method}` } }));
  });
});

function waitFor(pred, label, timeoutMs = 10000) {
  const t0 = Date.now();
  return new Promise((resolve, reject) => {
    (function tick() {
      const v = pred();
      if (v) return resolve(v);
      if (Date.now() - t0 > timeoutMs) return reject(new Error(`timeout waiting for: ${label}`));
      setTimeout(tick, 50);
    })();
  });
}

const daemonLog = [];
let daemon;
function step(name) {
  console.log(`\n=== ${name} ===`);
}

async function main() {
  writeConfig(18081);

  daemon = spawn(process.execPath, ["daemon.js"], {
    cwd: ORCA,
    env: { ...process.env, BSC_CONFIG: CFG },
    stdio: ["ignore", "pipe", "pipe"],
  });
  for (const s of [daemon.stdout, daemon.stderr]) {
    s.on("data", (d) => {
      const text = d.toString();
      daemonLog.push(text);
      process.stdout.write(`  [daemon] ${text.trimEnd()}\n`);
    });
  }
  const exited = new Promise((r) => daemon.on("exit", (code, signal) => r({ code, signal })));
  const fails = () => daemonLog.join("").split("poll failed").length - 1;

  step("0. CDP 未就绪:daemon 先启动,轮询失败只记日志不退出");
  await waitFor(() => fails() >= 1, "poll failed logged at startup", 8000);
  assert.strictEqual(daemon.exitCode, null, "daemon still alive");
  console.log(`  poll failed x${fails()}, daemon alive`);

  step("1. 首次注入");
  await new Promise((r) => server.listen(PORT, "127.0.0.1", r));
  await new Promise((r) => gw.listen(GW_PORT, "127.0.0.1", r));
  const first = await waitFor(() => injections()[0], "initial injection");
  assert.ok(first.includes("window.__BSCFG__"), "expression has __BSCFG__ preamble");
  assert.strictEqual(pageCfg(first).translateUrl, "http://127.0.0.1:18081/translate", "translateUrl derived from gateway.port (not proxy.port)");
  assert.strictEqual(pageCfg(first).host, "orca", "legacy orca.cdp_url-only config → injected with host orca");
  // 这个检查里没有网关:daemon 必须退回默认配置继续工作(内核侧判定兜底),并在日志里说明
  assert.ok(/config fetch failed.*using defaults/.test(daemonLog.join("")), "daemon falls back to default config when gateway is absent");
  assert.deepStrictEqual(
    pageCfg(first).policy,
    { min_chars: 6, min_words: 2, han_run: 4, word_run: 3, element_min_chars: 12 },
    "injected page config carries the fallback policy",
  );
  assert.deepStrictEqual(
    pageCfg(first).display,
    { mode: "bilingual", translate_code: false, translate_thinking: true, style: "card", max_chars: 2000 },
    "injected page config carries the fallback display settings",
  );
  assert.ok(first.includes("MutationObserver") && first.includes("bsc-bar"), "expression carries inject.js source");
  assert.strictEqual(state.enables, 0, "no heartbeat evaluated yet");
  // mock 收到表达式 ≠ daemon 已记日志:那行要等 CDP 响应回来才出现,必须等而不是立刻断言
  await waitFor(() => daemonLog.join("").includes("injected TEST -> http://127.0.0.1:18081/translate"), "daemon logged the injection");
  console.log(`  injection #1 ok: ${first.length} chars, preamble = ${first.split("\n")[0]}`);

  step("2. 心跳翻成 falsy -> 同一 socket 重注入");
  const before = injections().length;
  state.hbValue = 0;
  await waitFor(() => injections().length > before, "re-injection after falsy heartbeat", 12000);
  state.hbValue = 1;
  assert.strictEqual(pageCfg(injections().at(-1)).reinject, true, "heartbeat re-inject flagged reinject");
  assert.strictEqual(state.connections, 1, "re-injection reused the socket (no reconnect)");
  // 翻回健康之后:心跳必须「不再」触发注入(mock 修对之前这一步不可能成立 —— 心跳曾经永远丢失)
  const healthy0 = injections().length;
  const beats0 = state.enables;
  await waitFor(() => state.enables >= beats0 + 2, "two healthy heartbeats", 20000);
  assert.strictEqual(injections().length, healthy0, "healthy heartbeat does not re-inject");
  console.log(`  injection #2 ok (reinject: true), connections still ${state.connections}`);

  step("3. config 热重载:gateway.port 18081 -> 18082");
  const n2 = injections().length;
  writeConfig(18082);
  const hot = await waitFor(() => injections().slice(n2).find((e) => pageCfg(e).translateUrl === "http://127.0.0.1:18082/translate"), "hot-reload injection");
  assert.strictEqual(pageCfg(hot).reinject, true, "hot reload flagged reinject");
  console.log("  injection #3 ok: translateUrl picked up new port without restart");

  step("3b. inject.js 与 config.yaml 在去抖窗口内先后变更:inject.js 的变更不能被吞掉");
  const n3b = injections().length;
  const touched = new Date();
  fs.utimesSync(INJECT, touched, touched);
  writeConfig(18082); // 端口不变 → translateUrl 不变;只有 inject.js 的变更需要重注入
  await waitFor(() => injections().length > n3b, "re-injection after combined change", 15000);
  assert.strictEqual(pageCfg(injections().at(-1)).reinject, true, "combined change flagged reinject");
  assert.ok(/reloaded [^:\n]*inject\.js/.test(daemonLog.join("")), "reload reason names inject.js");
  console.log(`  injections=${injections().length}, reason kept inject.js`);

  step("4. mock 侧掐断 ws -> 下一轮轮询重连并重注入");
  const n3 = injections().length;
  for (const ws of [...state.sockets]) ws.terminate();
  await waitFor(() => state.sockets.size === 0, "daemon socket closed");
  await waitFor(() => state.connections === 2 && injections().length > n3, "reconnect + re-inject");
  console.log(`  reconnected: connections=${state.connections}, injections=${injections().length}`);

  step("5. target 从 /json 消失 -> 关闭连接;回来 -> 重连");
  state.listed = false;
  await waitFor(() => state.sockets.size === 0, "socket closed after target gone");
  assert.ok(daemonLog.join("").includes("target gone TEST"), "target gone logged");
  state.listed = true;
  await waitFor(() => state.connections === 3, "reconnect after target reappears");
  console.log(`  connections=${state.connections}`);

  step("5b. /json 返回非 JSON:只记 poll failed,连接不受影响");
  const before5b = fails();
  state.garbage = true;
  await waitFor(() => fails() > before5b, "poll failed logged for non-JSON /json");
  state.garbage = false;
  assert.strictEqual(state.sockets.size, 1, "live socket untouched by bad polls");
  console.log(`  poll failed x${fails()}, socket kept`);

  step("5c. target 不应答 Runtime.evaluate:5s 超时,daemon 不挂起");
  state.hang = true;
  await waitFor(() => daemonLog.join("").includes("timed out after"), "CDP send timeout logged", 20000);
  assert.strictEqual(daemon.exitCode, null, "daemon still alive after a timed-out CDP call");
  state.hang = false;
  console.log("  heartbeat timed out and was logged; daemon alive");

  step("5d. 网关配置版本变了 -> daemon 重注入页面(新 display 生效),版本没变走 304 不重注入");
  writeConfig(GW_PORT); // daemon 自己的配置热重载后,会去问这个假网关
  // config.loaded 是 debug 级(默认不输出),能等到的是版本变化那行 + 页面配置里出现 display
  await waitFor(() => daemonLog.join("").includes("gateway config changed (version 1)") && pageCfg(injections().at(-1)).display?.style === "card", "daemon fetched config from the gateway", 20000);
  // writeConfig 那一下会触发 reloadAll(首次拿到版本 → 重注入)和随后的轮询注入:等这些余波过去、注入数稳定了再取基线
  let settled = injections().length;
  await waitFor(() => {
    const n = injections().length;
    if (n !== settled) return ((settled = n), false);
    return gwState.gets >= 2;
  }, "injections settled after the config reload", 20000);
  const n0 = injections().length;
  const gets0 = gwState.gets;
  const nm0 = gwState.notModified;
  const log0 = daemonLog.length;
  await waitFor(() => gwState.gets >= gets0 + 2, "two heartbeats hit the gateway", 20000);
  assert.strictEqual(
    injections().length,
    n0,
    `config unchanged: heartbeats do not re-inject (injections ${n0} -> ${injections().length}; reinject flags since baseline: ${injections()
      .slice(n0)
      .map((e) => pageCfg(e).reinject)
      .join(",")}; gateway gets ${gets0} -> ${gwState.gets}; daemon log tail: ${daemonLog.slice(-14).map((l) => l.replace(/^.*?(INFO|WARNING)\s+\S+\s+/, "")).join(" | ")})`,
  );
  assert.ok(gwState.notModified >= nm0 + 1, "config unchanged: gateway answers 304 (If-None-Match)");
  // daemon 必须把 304 当「没变」,而不是失败:fetch 对 304 的 r.ok 是 false,判错顺序会让每个心跳都记一条假警告
  const falseWarnings = daemonLog.slice(log0).filter((l) => /config fetch failed/.test(l));
  assert.deepStrictEqual(falseWarnings, [], "daemon treats 304 as unchanged (no false 'config fetch failed' warnings)");
  gwState.version = 2;
  gwState.display = { style: "compact" };
  const re = await waitFor(() => injections().slice(n0).find((e) => pageCfg(e).display?.style === "compact"), "re-inject after gateway config changed", 20000);
  assert.strictEqual(pageCfg(re).reinject, true, "config-change re-inject flagged reinject");
  assert.ok(daemonLog.join("").includes("gateway config changed (version 2)"), "daemon logged the version change");
  console.log(`  re-injected with display.style=compact after version 1 -> 2 (304s so far: ${gwState.notModified})`);

  step("6. Ctrl-C 优雅退出");
  daemon.kill("SIGINT");
  const { code, signal } = await exited;
  assert.strictEqual(code, 0, "exit code 0 on SIGINT");
  assert.ok(daemonLog.join("").includes("exit"), "exit logged");
  console.log(`  exited code=${code} signal=${signal}`);
  console.log("\nSELFCHECK OK");
}

main()
  .catch((err) => {
    console.error("\nSELFCHECK FAILED:", err);
    process.exitCode = 1;
  })
  .finally(() => {
    if (daemon && daemon.exitCode === null) daemon.kill("SIGKILL");
    for (const ws of state.sockets) ws.terminate();
    wss.close();
    server.close();
    gw.close();
  });
