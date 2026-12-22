"use strict";

// Mock-CDP 自检:伪 /json + 伪 DevTools WebSocket + 伪网关(只应答 /config),拉起 daemon.js,断言:
// 首次注入(宿主清单来自网关的 /config)/ 心跳丢失重注入 / inject.js 热重载 / 网关配置版本变更 / 断线重连 / target 增删 / 优雅退出。
// 运行:node checks/orca-mockcdp.js

const { execFileSync } = require("child_process");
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
const SCRATCH = path.resolve(__dirname, "..", ".work", "orca-mockcdp"); // daemon 的工作目录:它的默认日志目录相对这里,不写进仓库的 logs/
const LOG_DIR = path.join(SCRATCH, "gw-logs"); // 假网关下发的 inject.log.dir:daemon 的日志必须落在这里
const WS_URL = `ws://127.0.0.1:${PORT}/devtools/page/TEST`;
// 步骤 0 里网关还没起,daemon 用内置默认清单轮询 Orca(9222)/ WorkBuddy(9333)的真实调试端口。
// 那两个端口上有监听 = 用户开着真实应用:本检查会把测试脚本注入进去,拒绝运行
for (const port of [9222, 9333]) {
  try {
    execFileSync("bash", ["-c", `lsof -nP -iTCP:${port} -sTCP:LISTEN -t >/dev/null 2>&1`]);
    console.error(`REFUSING TO RUN: port ${port} is in use (a real Orca / WorkBuddy debug port?). Stop it first.`);
    process.exit(3);
  } catch { /* 没有监听:lsof 非零退出,正常继续 */ }
}

const state = { hbValue: 1, exprs: [], connections: 0, enables: 0, sockets: new Set(), listed: true, garbage: false, hang: false, jsonHits: 0 };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const injections = () => state.exprs.filter((e) => e.includes("window.__BSCFG__ ="));
// 注入前导是 window.__BSCFG__ = <JSON>; —— 解析出来判断,不依赖序列化的空格细节
const pageCfg = (expr) => JSON.parse(/^window\.__BSCFG__ = (\{.*\}); window\.__BSC_REINJECT__ = (true|false);/.exec(expr).slice(1, 2)[0]);

// daemon 只向网关要配置:宿主清单(指向伪 CDP)、轮询间隔、日志目录都从这里下发
const gwState = {
  version: 1, display: { style: "card" }, gets: 0, notModified: 0,
  inject: { hosts: [{ name: "orca", cdp_url: `http://127.0.0.1:${PORT}`, url_match: "." }], poll_interval_s: 0.3, log: { dir: LOG_DIR } },
};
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
  res.end(JSON.stringify({ policy: { min_chars: 6 }, display: gwState.display, links: { enabled: true, providers: ["path"] }, inject: gwState.inject, version: gwState.version }));
});
// 空闲连接超时必须比 daemon 的心跳周期(5s)长。Node 默认也是 5s:每次心跳都在复用一个服务端正要关闭的连接上,
// 慢的一方读到 ECONNRESET,Node 18 的 fetch 不重试,落成一条 "config fetch failed" —— 步骤 5d 的「没有假警告」
// 断言随机器负载时红时绿(CI 的 node 18 作业红过一次)。真实网关(axum)没有这个 5s 关闭。
gw.keepAliveTimeout = 60_000;

const server = http.createServer((req, res) => {
  if (req.url !== "/json") return res.writeHead(404).end();
  state.jsonHits++;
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
  fs.rmSync(SCRATCH, { recursive: true, force: true });
  fs.mkdirSync(SCRATCH, { recursive: true });

  daemon = spawn(process.execPath, [path.join(ORCA, "daemon.js")], {
    cwd: SCRATCH,
    env: { ...process.env, TCN_GATEWAY_URL: `http://127.0.0.1:${GW_PORT}` },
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
  assert.strictEqual(pageCfg(first).translateUrl, `http://127.0.0.1:${GW_PORT}/translate`, "translateUrl is the gateway the daemon was pointed at");
  // 伪 CDP 的端口只写在假网关的 inject.hosts 里:注入带上了 host = orca,说明宿主清单确实来自网关
  assert.strictEqual(pageCfg(first).host, "orca", "host list comes from the gateway's inject.hosts");
  // 步骤 0 里网关还没起:daemon 必须退回默认配置继续轮询(内核侧判定兜底),并在日志里说明
  assert.ok(/config fetch failed.*using defaults/.test(daemonLog.join("")), "daemon falls back to default config when gateway is absent");
  assert.deepStrictEqual(
    pageCfg(first).policy,
    { min_chars: 6, min_words: 2, han_run: 4, word_run: 3, element_min_chars: 12 },
    "injected page config carries the gateway policy over the defaults",
  );
  assert.deepStrictEqual(
    pageCfg(first).display,
    { mode: "bilingual", translate_code: false, translate_thinking: true, style: "card", max_chars: 2000 },
    "injected page config carries the gateway display settings over the defaults",
  );
  assert.ok(first.includes("MutationObserver") && first.includes("bsc-bar"), "expression carries inject.js source");
  assert.strictEqual(state.enables, 0, "no heartbeat evaluated yet");
  // mock 收到表达式 ≠ daemon 已记日志:那行要等 CDP 响应回来才出现,必须等而不是立刻断言
  await waitFor(() => daemonLog.join("").includes(`injected TEST -> http://127.0.0.1:${GW_PORT}/translate`), "daemon logged the injection");
  // 日志目录同样来自网关(inject.log):daemon 的日志落在假网关指定的目录里
  const daemonLogFile = path.join(LOG_DIR, "daemon.log");
  assert.ok(fs.existsSync(daemonLogFile) && fs.readFileSync(daemonLogFile, "utf8").includes("injected TEST"), "daemon logs into the directory the gateway's inject.log names");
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

  step("3. inject.js 变更 -> 重注入");
  const n2 = injections().length;
  const touched = new Date();
  fs.utimesSync(INJECT, touched, touched);
  await waitFor(() => injections().length > n2, "re-injection after inject.js changed", 15000);
  assert.strictEqual(pageCfg(injections().at(-1)).reinject, true, "inject.js reload flagged reinject");
  assert.ok(/reloaded inject\.js/.test(daemonLog.join("")), "reload reason names inject.js");
  console.log(`  injection #3 ok (inject.js reloaded), connections still ${state.connections}`);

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

  step("5d. 网关配置版本变了 -> daemon 重注入页面(新 display、新轮询间隔生效),版本没变走 304 不重注入");
  assert.ok(daemonLog.join("").includes("gateway config changed (version 1)"), "daemon fetched config from the gateway back in step 1");
  // 首次拿到配置那一下(步骤 1)触发过重注入:等这些余波过去、注入数稳定了再取基线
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
  gwState.inject = { ...gwState.inject, poll_interval_s: 2 };
  const re = await waitFor(() => injections().slice(n0).find((e) => pageCfg(e).display?.style === "compact"), "re-inject after gateway config changed", 20000);
  assert.strictEqual(pageCfg(re).reinject, true, "config-change re-inject flagged reinject");
  assert.ok(daemonLog.join("").includes("gateway config changed (version 2)"), "daemon logged the version change");
  // inject 段和 display 一样来自网关:轮询间隔真的跟着版本 2 变 —— 量 /json 的实际命中数,不只看日志回显
  await waitFor(() => /inject config applied .*poll_s=2\b/.test(daemonLog.join("")), "inject.poll_interval_s from the gateway applied", 5000);
  const hitsPer2s = async () => {
    const start = state.jsonHits;
    await sleep(2000);
    return state.jsonHits - start;
  };
  await sleep(500); // 让旧间隔(0.3s)的最后一次轮询过去
  const slow = await hitsPer2s();
  // 步骤 1 的第一次下发也是 0.3s:只认版本 3 之后新出现的日志行,否则会匹配到旧行
  const mark = daemonLog.length;
  gwState.version = 3;
  gwState.inject = { ...gwState.inject, poll_interval_s: 0.3 };
  await waitFor(() => /gateway config changed \(version 3\)[\s\S]*inject config applied .*poll_s=0\.3\b/.test(daemonLog.slice(mark).join("")), "poll interval put back", 8000); // 下一次心跳最晚 5s 后
  await sleep(500);
  const fast = await hitsPer2s();
  assert.ok(slow <= 3 && fast >= 4, `poll interval follows the gateway: ${slow} hits per 2s at 2s interval, ${fast} at 0.3s`);
  console.log(`  re-injected with display.style=compact after version 1 -> 2 (304s so far: ${gwState.notModified}); /json hits per 2s: ${slow} @2s -> ${fast} @0.3s`);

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
    fs.rmSync(SCRATCH, { recursive: true, force: true });
  });
