"use strict";

// 真实 Chromium 端到端自检:headless Chrome(独立 profile,--remote-debugging-port=19333)加载测试页,
// daemon 注入 inject.js,本脚本作为第二个 CDP 客户端断言页面内行为。
// 运行:node checks/orca-browser.js(需本机 Chrome)
// Chrome 一启动就会拉起 crashpad 处理器与 GoogleUpdater 常驻服务,它们不随 Chrome 退出(--disable-crash-reporter
// 与优雅退出都拦不住),会被 launchd 托管成孤儿。所以收尾时按「本次运行前后差集」只清理新出现的那些:
// 你自己 Chrome 的同类进程在运行前就存在,不会进差集。
// 设 BSC_TRANSLATE_URL 可把 /translate 转发给真实翻译内核(验证免登录翻译等)。

const http = require("http");
const fs = require("fs");
const path = require("path");
const assert = require("assert");
const { execFileSync, spawn } = require("child_process");

const ORCA = path.resolve(__dirname, "..", "packages", "orca-injector");
const INJECT = path.join(ORCA, "inject.js");
const WebSocket = require(path.join(ORCA, "node_modules", "ws"));
// CHROME 环境变量可指定浏览器可执行文件(CI 上是 /usr/bin/google-chrome);默认本机 Chrome
const CHROME = process.env.CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
// 19333:不是 9333 —— 9333 是 WorkBuddy 的默认调试端口(daemon 的默认 hosts 清单会去连它)。
// 检查若也用 9333,用户开着带调试端口的 WorkBuddy 时 daemon 会把测试脚本注入真实的 WorkBuddy。
const CDP_PORT = 19333;
const WORKBUDDY_PORT = 9333;
const PORT = 18081;
const LOG_DIR = path.resolve(__dirname, "..", ".work", "orca-browser-logs"); // 下发给 daemon 的日志目录(inject.log.dir):运行产物不进 checks/
const PROFILE = path.resolve(__dirname, "..", ".work", "orca-browser-profile"); // 运行产物不进 checks/

// 测试页按 Orca 真实锚点搭:消息容器 data-native-chat-message-id、推理块 group/reasoning、
// 代码块 data-native-chat-code-content、输入区 data-native-chat-composer-scope(与 inject.js TARGET_SEL/SKIP_SEL 对齐)
const PAGE = `<!doctype html><html><head><title>bsc test</title></head><body><div id="main">
<div data-native-chat-message-id="m1">
<p id="en1">The quick brown fox jumps over the lazy dog and keeps running across the open field.</p>
<p id="zh1">这已经是一段足够长的中文文本不需要再翻译成中文了所以应该被跳过。</p>
<p id="short">Too short.</p>
<div data-native-chat-code-content><p id="codep">Code content paragraph that matches a message selector but sits inside code content.</p></div>
</div>
<pre><code>const codeBlock = "should not be translated at all because it is code";</code></pre>
<div class="group/reasoning relative" id="thought-block"><p id="nested">Nested paragraph inside a thought block that is long enough to be translated on its own.</p></div>
<div data-native-chat-message-id="m2"><ul><li id="li1">List item with enough English words to exceed the twenty four character minimum.</li></ul></div>
<div data-native-chat-message-id="m3"><details><summary>Reasoning</summary><p id="late">Late content hidden inside a details element and long enough to translate.</p></details></div>
<div style="height:1500px"></div>
<div data-native-chat-message-id="m4"><p id="cv" style="content-visibility:auto">Off-screen content with content-visibility auto that is long enough to translate.</p></div>
<div data-native-chat-composer-scope><div contenteditable="true"><p id="comp">User typed English paragraph long enough but inside the composer scope.</p></div></div>
</div></body></html>`;

const requests = [];
// 9333 上有监听 = 用户可能开着真实 WorkBuddy 的调试端口。本检查不起那个端口的 Chrome,但仍拒绝运行:
// 避免任何配置疏漏把测试脚本送进用户的真实应用。
try {
  execFileSync("bash", ["-c", `lsof -nP -iTCP:${WORKBUDDY_PORT} -sTCP:LISTEN -t >/dev/null 2>&1`]);
  console.error(`REFUSING TO RUN: port ${WORKBUDDY_PORT} is in use (a real WorkBuddy debug port?). Stop it or set CDP_PORT.`);
  process.exit(3);
} catch { /* 没有监听:lsof 非零退出,正常继续 */ }
// BSC_GATEWAY_URL:设了(网关根地址)就把 /translate 转发给真实翻译网关(验证免登录引擎等),
// 否则用下面的假译文。旧名 BSC_TRANSLATE_URL(完整 /translate 地址)仍兼容。
const GATEWAY_URL = process.env.BSC_GATEWAY_URL?.replace(/\/$/, "");
const REAL_TRANSLATE_URL = GATEWAY_URL ? `${GATEWAY_URL}/translate` : process.env.BSC_TRANSLATE_URL;
const server = http.createServer((req, res) => {
  if (req.method === "GET" && req.url === "/page.html") {
    res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
    return res.end(PAGE);
  }
  // daemon 不读配置文件,只向网关的 /config 要 inject 段(宿主清单 / 轮询间隔 / 日志)。这个检查里没有真网关,
  // 由本脚本扮演:只下发 daemon 要用的那段,策略与显示让 daemon 用它的内置默认值
  if (req.method === "GET" && req.url === "/config") {
    res.writeHead(200, { "Content-Type": "application/json" });
    return res.end(JSON.stringify({ version: "browser-check", inject: { hosts: [{ name: "orca", cdp_url: `http://127.0.0.1:${CDP_PORT}`, url_match: "." }], poll_interval_s: 0.3, log: { dir: LOG_DIR } } }));
  }
  if (req.method === "POST" && req.url === "/translate") {
    let body = "";
    req.on("data", (c) => (body += c));
    return req.on("end", () => {
      const { text } = JSON.parse(body);
      requests.push(text);
      if (REAL_TRANSLATE_URL) {
        const reply = (status, payload) => {
          res.writeHead(status, { "Content-Type": "application/json" });
          res.end(JSON.stringify(payload));
        };
        fetch(REAL_TRANSLATE_URL, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ text }) })
          .then(async (up) => reply(up.status, await up.json()), (err) => reply(502, { zh: null, error: String(err) }));
        return;
      }
      const count = requests.filter((t) => t === text).length;
      const zh = text.includes("FAILONCE") && count === 1 ? null : `译文<${text.slice(0, 12)}>`;
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ zh, cached: false }));
    });
  }
  res.writeHead(404).end();
});
server.keepAliveTimeout = 60_000; // 同 orca-mockcdp.js:默认 5s 与 daemon 心跳同周期,Node 18 上心跳会撞上正被关闭的连接

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
// Chrome 及其更新器的进程(按路径精确匹配,不碰 Orca / Figma 等其他应用的 crashpad)
const CHROME_HELPERS = /Google Chrome\.app\/Contents|GoogleUpdater/;
function chromeHelperPids() {
  const out = new Set();
  if (process.platform !== "darwin") return out; // 「更新器 / crashpad 不随 Chrome 退出」是 macOS 上的现象;别处容器退出即清
  for (const line of execFileSync("ps", ["-axo", "pid=,command="], { encoding: "utf8" }).split("\n")) {
    const m = /^\s*(\d+)\s+(.*)$/.exec(line);
    if (m && CHROME_HELPERS.test(m[2])) out.add(Number(m[1]));
  }
  return out;
}
let helpersBefore = new Set();
function step(name) {
  console.log(`\n=== ${name} ===`);
}
// 等在途翻译落定:卡片数连续 3 秒不再变(真实译文 2-3s 才回;假译文模式不需要);ev 由 connect() 返回
async function settleCards(ev) {
  let last = -1;
  for (let stable = 0, i = 0; i < 60 && stable < 3; i++) {
    await sleep(1000);
    const c = await ev(CARD_COUNT);
    stable = c === last ? stable + 1 : 0;
    last = c;
  }
}
function waitFor(pred, label, timeoutMs = 10000) {
  const t0 = Date.now();
  return new Promise((resolve, reject) => {
    (function tick() {
      Promise.resolve()
        .then(pred)
        .then(
          (v) => v,
          () => false // 探测本身抛错(如 Chrome 还没起来)视同未就绪,继续等
        )
        .then((v) => {
          if (v) return resolve(v);
          if (Date.now() - t0 > timeoutMs) return reject(new Error(`timeout waiting for: ${label}`));
          setTimeout(tick, 100);
        });
    })();
  });
}

// 第二个 CDP 客户端:只用来读页面状态 / 驱动 DOM
async function connect() {
  const list = await (await fetch(`http://127.0.0.1:${CDP_PORT}/json`)).json();
  const page = list.find((t) => t.type === "page" && t.url.includes("page.html"));
  if (!page) throw new Error(`page target not found: ${JSON.stringify(list.map((t) => [t.type, t.url]))}`);
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((r, j) => {
    ws.on("open", r);
    ws.on("error", j);
  });
  let id = 0;
  const pending = new Map();
  ws.on("message", (raw) => {
    const m = JSON.parse(raw);
    const p = pending.get(m.id);
    if (!p) return;
    pending.delete(m.id);
    if (m.error) p.j(new Error(m.error.message));
    else p.r(m.result);
  });
  const ev = (expression) =>
    new Promise((r, j) => {
      const i = ++id;
      pending.set(i, { r, j });
      ws.send(JSON.stringify({ id: i, method: "Runtime.evaluate", params: { expression, returnByValue: true, awaitPromise: true } }));
    }).then((res) => {
      if (res.exceptionDetails) throw new Error(res.exceptionDetails.exception?.description || res.exceptionDetails.text);
      return res.result.value;
    });
  return { ev, close: () => ws.close() };
}

let daemon;
let chrome;
let client;
const daemonLog = [];
const CARD_COUNT = `document.querySelectorAll(".bilingual-zh").length`;
const append = (id, text) =>
  `(() => { const d = document.createElement("div"); d.setAttribute("data-native-chat-message-id", "m-" + ${JSON.stringify(id)}); const p = document.createElement("p"); p.id = ${JSON.stringify(id)}; p.textContent = ${JSON.stringify(text)}; d.appendChild(p); document.getElementById("main").appendChild(d); return true; })()`;
const hasCard = (id) => `!!document.querySelector("#${id} + .bilingual-zh")`;

async function main() {
  await new Promise((r) => server.listen(PORT, "127.0.0.1", r));
  helpersBefore = chromeHelperPids();

  chrome = spawn(
    CHROME,
    ["--headless=new", `--remote-debugging-port=${CDP_PORT}`, `--user-data-dir=${PROFILE}`, "--no-first-run", "--no-default-browser-check", "--disable-gpu", "--disable-extensions", "--disable-crash-reporter", "--noerrdialogs", `http://127.0.0.1:${PORT}/page.html`],
    { stdio: "ignore" }
  );
  await waitFor(async () => (await fetch(`http://127.0.0.1:${CDP_PORT}/json/version`)).ok, "chrome cdp endpoint", 15000);

  // 网关地址是 daemon 唯一要从外部知道的事:指向本脚本(/translate 与 /config 都由它扮演)
  daemon = spawn(process.execPath, ["daemon.js"], { cwd: ORCA, env: { ...process.env, TCN_GATEWAY_URL: `http://127.0.0.1:${PORT}` }, stdio: ["ignore", "pipe", "pipe"] });
  for (const s of [daemon.stdout, daemon.stderr]) {
    s.on("data", (d) => {
      const text = d.toString();
      daemonLog.push(text);
      process.stdout.write(`  [daemon] ${text.trimEnd()}\n`);
    });
  }
  const exited = new Promise((r) => daemon.on("exit", (code) => r(code)));
  await waitFor(() => (async () => (client = await connect()))(), "page target", 15000);
  const { ev } = client;

  step("A. daemon 注入 + 首轮扫描");
  await waitFor(() => ev("!!(window.__BSC__ && window.__BSC__.v)"), "__BSC__ injected", 15000);
  await waitFor(async () => (await ev(CARD_COUNT)) === 3, "3 cards", 15000);
  const snap = await ev(`(() => {
    const cards = [...document.querySelectorAll(".bilingual-zh")];
    return {
      styleCount: document.querySelectorAll("#bsc-style").length,
      barCount: document.querySelectorAll(".bsc-bar").length,
      active: document.querySelector(".bsc-bar button.active")?.textContent,
      mode: window.__BSC__.mode,
      targets: cards.map((c) => c.__bscTarget.id || c.__bscTarget.className).sort(),
      afterTarget: cards.every((c) => c.__bscTarget.nextElementSibling === c),
      prefixed: cards.every((c) => c.textContent.startsWith("[译] ")),
      border: getComputedStyle(cards[0]).borderLeft,
      zhCard: ${hasCard("zh1")},
      shortCard: ${hasCard("short")},
      nestedCard: ${hasCard("nested")},
      codeCard: !!document.querySelector("pre + .bilingual-zh"),
      codepCard: ${hasCard("codep")},
      compCard: ${hasCard("comp")},
      lateCard: ${hasCard("late")},
      cvCard: ${hasCard("cv")},
    };
  })()`);
  assert.deepStrictEqual(snap.targets, ["en1", "li1", "thought-block"], "cards only for translatable outermost targets");
  assert.strictEqual(snap.styleCount, 1, "one style tag");
  assert.strictEqual(snap.barCount, 1, "one bar");
  // 没手选过:工具条高亮「自动」,实际模式 = 网关配置 display.mode(bilingual → bi);且不往 localStorage 写(保持跟随配置)
  assert.strictEqual(snap.active, "自动", "no manual pick → 自动 highlighted (follows gateway display.mode)");
  assert.strictEqual(snap.mode, "bi", "config mode bilingual → bi");
  assert.strictEqual(await ev(`localStorage.getItem("bsc-mode")`), null, "auto mode does not persist a manual pick");
  assert.ok(snap.afterTarget && snap.prefixed, "card sits right after target with [译] prefix");
  assert.strictEqual(snap.border, "3px solid rgb(139, 92, 246)", "purple 3px left border");
  assert.ok(!snap.zhCard && !snap.shortCard && !snap.nestedCard && !snap.codeCard && !snap.codepCard && !snap.compCard, "zh / short / nested / code / code-content / composer skipped");
  assert.ok(!snap.lateCard && !snap.cvCard, "not-yet-rendered content (closed details / off-screen) translated lazily");
  console.log("  ok", JSON.stringify(snap));

  step("A2. toggle 补扫:details 打开后才翻译里面的内容");
  await ev(`document.querySelector("details").open = true; true`);
  await waitFor(() => ev(hasCard("late")), "late card after toggle", 15000);

  step("A3. scroll 补扫:content-visibility:auto 的屏外内容滚入视口后翻译");
  await ev(`document.getElementById("cv").scrollIntoView(); true`);
  await waitFor(() => ev(hasCard("cv")), "cv card after scroll", 15000);

  step("B. MutationObserver + 逐元素防抖:流式分片只发 1 次请求");
  // 真实翻译模式下分片要有可译的自然语言(纯标识符不会被翻译,卡片不会出现)
  const STREAM_HEAD = REAL_TRANSLATE_URL ? "STREAM start the daemon keeps watching this paragraph while" : "STREAM start";
  const STREAM_TAIL = REAL_TRANSLATE_URL ? " it grows longer " : " chunk";
  await ev(append("stream", STREAM_HEAD));
  await ev(`(() => { const p = document.getElementById("stream"); let n = 0; const t = setInterval(() => { p.textContent += "${STREAM_TAIL}" + (++n); if (n >= 8) clearInterval(t); }, 200); return true; })()`);
  await waitFor(async () => requests.some((t) => t.startsWith("STREAM start")), "stream translated", 15000);
  if (REAL_TRANSLATE_URL) {
    await waitFor(() => ev(hasCard("stream")), "stream card inserted (real translation)", 20000); // 真实翻译 2-3s,不能按假译文固定等
  } else {
    await sleep(1500);
  }
  assert.strictEqual(requests.filter((t) => t.startsWith("STREAM start")).length, 1, "translated exactly once, after text stopped changing");
  assert.ok(await ev(hasCard("stream")), "stream card inserted");

  step("C. 文本变化 -> 原地更新卡片");
  const beforeC = await ev(CARD_COUNT);
  await ev(`document.getElementById("en1").textContent = "Updated English sentence that is still long enough to be translated properly."; true`);
  // 假译文含原文片段;真实译文只要求卡片换了内容且仍是译文(非空、含汉字)
  await waitFor(
    () => ev(REAL_TRANSLATE_URL
      ? `(() => { const t = document.querySelector("#en1 + .bilingual-zh")?.textContent ?? ""; return /Updated English/.test(t) === false && /[\\u4e00-\\u9fff]/.test(t); })()`
      : `document.querySelector("#en1 + .bilingual-zh")?.textContent.includes("Updated Eng")`),
    "card text updated",
  );
  assert.strictEqual(await ev(CARD_COUNT), beforeC, "no extra card");

  if (REAL_TRANSLATE_URL) {
    step("D. 新段落 -> 真实内核译文入卡");
    await ev(append("fail", "The daemon reconnects on its own after the browser restarts the page."));
    await waitFor(() => ev(hasCard("fail")), "card for the new paragraph", 20000);
    assert.ok(await ev(`(() => { const t = document.querySelector("#fail + .bilingual-zh")?.textContent ?? ""; return !t.includes("daemon reconnects") && /[\\u4e00-\\u9fff]/.test(t); })()`), "card holds a real translation");
  } else {
    step("D. zh 为空 -> 不插卡;下次 rescan(click)重试一次后成功");
    await ev(append("fail", "FAILONCE paragraph that the mock translator rejects the very first time."));
    await waitFor(() => requests.some((t) => t.startsWith("FAILONCE")), "first attempt");
    await sleep(800);
    assert.ok(!(await ev(hasCard("fail"))), "no card while zh is null");
    await ev(`document.body.click(); true`);
    await waitFor(() => ev(hasCard("fail")), "card after retry", 15000);
    assert.strictEqual(requests.filter((t) => t.startsWith("FAILONCE")).length, 2, "exactly one retry");
  }

  step("E. 模式切换 zh / off / bi");
  await ev(`window.__BSC__.setMode("zh"); true`);
  const zh = await ev(`(() => ({
    hidden: [...document.querySelectorAll(".bilingual-zh")].filter((c) => c.__bscTarget.classList.contains("bsc-hidden-zh-src")).length,
    cards: ${CARD_COUNT},
    stored: localStorage.getItem("bsc-mode"),
    active: document.querySelector(".bsc-bar button.active")?.textContent,
    display: getComputedStyle(document.getElementById("en1")).display,
  }))()`);
  assert.ok(zh.hidden === zh.cards && zh.cards > 0, "all translated sources hidden");
  assert.strictEqual(zh.stored, "zh");
  assert.strictEqual(zh.active, "仅看译文");
  assert.strictEqual(zh.display, "none");
  await ev(append("zhnew", "A paragraph appended while zh mode is active should be hidden right away."));
  await waitFor(() => ev(hasCard("zhnew")), "card in zh mode", 15000);
  assert.ok(await ev(`document.getElementById("zhnew").classList.contains("bsc-hidden-zh-src")`), "new source hidden immediately");
  await ev(`window.__BSC__.setMode("off"); true`);
  const off = await ev(`(() => ({
    hiddenLeft: document.querySelectorAll(".bsc-hidden-zh-src").length,
    cardDisplay: getComputedStyle(document.querySelector(".bilingual-zh")).display,
    active: document.querySelector(".bsc-bar button.active")?.textContent,
    srcDisplay: getComputedStyle(document.getElementById("en1")).display,
  }))()`);
  assert.strictEqual(off.hiddenLeft, 0, "sources visible again");
  assert.strictEqual(off.cardDisplay, "none", "cards hidden");
  assert.strictEqual(off.active, "已关闭");
  assert.notStrictEqual(off.srcDisplay, "none");
  await ev(append("offp", "A paragraph appended while mode is off must not be translated at all."));
  await sleep(2500);
  assert.ok(!(await ev(hasCard("offp"))), "no scanning in off mode");
  await ev(`window.__BSC__.setMode("bi"); true`);
  await waitFor(() => ev(hasCard("offp")), "scan resumes after switching back to bi", 15000);
  assert.notStrictEqual(await ev(`getComputedStyle(document.querySelector(".bilingual-zh")).display`), "none");

  step("E2. 「自动」= 跟随网关配置:手选优先于配置;点自动清掉手选并回到配置模式");
  await ev(`window.__BSC__.setMode("off"); true`); // 手选 off
  assert.strictEqual(await ev(`localStorage.getItem("bsc-mode")`), "off", "manual pick is persisted");
  await ev(`window.__BSC__.setMode("auto"); true`);
  assert.strictEqual(await ev(`localStorage.getItem("bsc-mode")`), null, "自动 clears the manual pick");
  assert.strictEqual(await ev(`window.__BSC__.mode`), "bi", "自动 → back to the config mode");
  assert.strictEqual(await ev(`document.querySelector(".bsc-bar button.active")?.textContent`), "自动");
  await waitFor(() => ev(hasCard("offp")), "cards come back in auto (config = bilingual)", 15000);
  assert.strictEqual(await ev(`document.documentElement.dataset.bscStyle`), "card", "data-bsc-style follows display.style");

  step("E3. 快速跳转:卡片上的「↑ 原文」跳回原文并高亮;zh 模式下原文临时可见");
  const tools = await ev(`(() => {
    const card = document.querySelector("#en1 + .bilingual-zh") || [...document.querySelectorAll(".bilingual-zh")].find((c) => c.__bscTarget.id === "en1");
    return { count: document.querySelectorAll(".bsc-card-tools").length, labels: card ? [...card.querySelectorAll(".bsc-card-tools button")].map((b) => b.textContent) : [], body: card?.querySelector(".bsc-card-body")?.textContent?.startsWith("[译] ") };
  })()`);
  assert.ok(tools.count >= 3, `every card has a tools row (${tools.count})`);
  assert.deepStrictEqual(tools.labels, ["↑ 原文", "⧉"], "jump + copy buttons");
  assert.ok(tools.body, "translation text lives in .bsc-card-body (buttons are separate nodes)");
  await ev(`window.__BSC__.setMode("zh"); true`);
  const jumped = await ev(`(async () => {
    const card = [...document.querySelectorAll(".bilingual-zh")].find((c) => c.__bscTarget.id === "en1");
    const target = card.__bscTarget;
    card.querySelector(".bsc-card-tools button").click(); // 第 1 次点击:zh 模式下原文 display:none(getBoundingClientRect 全 0),先让它可见
    await new Promise((r) => setTimeout(r, 120));
    const spacer = document.createElement("div"); // 测试页不够高:临时撑高,才能把原文滚出视野(否则「跳回去」无从验证)
    spacer.id = "bsc-e3-spacer";
    spacer.style.cssText = "height:160vh";
    document.body.prepend(spacer);
    window.scrollTo(0, 0);
    await new Promise((r) => setTimeout(r, 80));
    const before = target.getBoundingClientRect().top;
    card.querySelector(".bsc-card-tools button").click(); // 第 2 次点击:原文在上方视野外,这次才是真正的「跳回去」
    const inView = () => { const q = target.getBoundingClientRect(); return q.top >= 0 && q.bottom <= window.innerHeight; };
    for (let i = 0; i < 80 && !inView(); i++) await new Promise((r) => setTimeout(r, 50)); // scrollIntoView 是 smooth(异步动画):等到它真正滚进视口,而不是猜一个时长
    const r = target.getBoundingClientRect();
    spacer.remove();
    return { hiddenNow: target.classList.contains("bsc-hidden-zh-src"), flashing: target.classList.contains("bsc-flash"), before, inView: r.top >= 0 && r.bottom <= window.innerHeight, vh: window.innerHeight };
  })()`);
  assert.ok(jumped.before >= jumped.vh, `source was out of view before the jump (top=${jumped.before}, viewport ${jumped.vh})`);
  assert.strictEqual(jumped.hiddenNow, false, "source made visible when jumping to it in zh mode");
  assert.strictEqual(jumped.flashing, true, "source flashed");
  assert.strictEqual(jumped.inView, true, "jump scrolled the source back into the viewport");
  await ev(`window.__BSC__.setMode("auto"); true`);
  await waitFor(() => ev(`!document.getElementById("en1").classList.contains("bsc-flash")`), "flash class stays on until re-jump is fine", 10).catch(() => {});

  step("F. 原文元素被删 -> 孤儿卡片清理");
  const before = await ev(CARD_COUNT);
  await ev(`document.getElementById("li1").remove(); true`);
  await waitFor(async () => (await ev(CARD_COUNT)) < before, "orphan card removed");
  assert.strictEqual(await ev(`[...document.querySelectorAll(".bilingual-zh")].filter((c) => !c.__bscTarget.isConnected).length`), 0);

  step("G. 页面重载 -> 心跳发现 __BSC__ 丢失并重注入;模式从 localStorage 恢复");
  if (REAL_TRANSLATE_URL) await settleCards(ev);
  await ev(`window.__BSC__.setMode("zh"); true`);
  const logBeforeReload = daemonLog.length; // 只看重载之后新增的日志,早先的 injected 不算
  await ev(`setTimeout(() => location.reload(), 10); true`);
  await waitFor(() => ev("!window.__BSC__"), "page reloaded (__BSC__ gone)", 15000); // 先确认真的重载了
  await waitFor(() => ev("!!(window.__BSC__ && window.__BSC__.v)"), "re-injected after reload", 15000);
  assert.strictEqual(await ev("window.__BSC__.mode"), "zh", "mode persisted");
  // Chrome 会恢复滚动位置,#cv 可能已在视口内,所以只断言下限;折叠的 details 内容仍不翻
  await waitFor(async () => (await ev(CARD_COUNT)) >= 3, "cards after reload", 15000);
  if (REAL_TRANSLATE_URL) await settleCards(ev); // 重载会重建页面(F 步删掉的元素也回来),不比数量,只等译文落定
  const after = await ev(`(() => ({ cards: ${CARD_COUNT}, hidden: [...document.querySelectorAll(".bilingual-zh")].filter((c) => c.__bscTarget.classList.contains("bsc-hidden-zh-src")).length, late: ${hasCard("late")} }))()`);
  assert.strictEqual(after.hidden, after.cards, "zh mode applied to every re-created card");
  assert.ok(!after.late, "closed details still skipped after reload");
  // 恢复有两条发现路径:轮询(每 poll_interval_s 一次)和心跳(每 5s)。页面重载后谁先到不确定 ——
  // 断言不能绑死任何一条:心跳路径记 "(reinject)",轮询路径记 "target gone" 之后的 "injected"。
  // 只认其一,另一条先到时就假失败(CI 上两种都发生过)。这里要求重载后出现过重注入,路径不限。
  const tail = daemonLog.slice(logBeforeReload).join("\n");
  assert.ok(/injected .*\((reinject)\)|target gone[\s\S]*injected /.test(tail), "daemon re-injected after reload (poll or heartbeat)");
  await ev(`window.__BSC__.setMode("bi"); true`);

  step("H. 热重载 inject.js -> 重注入,不重复卡片 / 样式 / 工具条");
  const n = await ev(CARD_COUNT);
  const now = new Date();
  fs.utimesSync(INJECT, now, now);
  await waitFor(() => daemonLog.join("").includes("reloaded inject.js"), "daemon hot reload", 15000);
  await sleep(500);
  const hot = await ev(`({ cards: ${CARD_COUNT}, bars: document.querySelectorAll(".bsc-bar").length, styles: document.querySelectorAll("#bsc-style").length })`);
  assert.deepStrictEqual(hot, { cards: n, bars: 1, styles: 1 });
  await ev(`document.body.click(); true`);
  await sleep(1800);
  assert.strictEqual(await ev(CARD_COUNT), n, "still no duplicates after a rescan");

  step("I. 退出");
  daemon.kill("SIGINT");
  const code = await exited;
  assert.strictEqual(code, 0);
  console.log("  daemon exit code 0");
  console.log("\nBROWSER-CHECK OK");
}

main()
  .catch(async (err) => {
    console.error("\nBROWSER-CHECK FAILED:", err);
    if (client) {
      try {
        const diag = await client.ev(`(async () => ({
          readyState: document.readyState,
          bsc: !!window.__BSC__,
          mode: window.__BSC__?.mode,
          reinject: window.__BSC_REINJECT__,
          cfg: window.__BSCFG__,
          cards: ${CARD_COUNT},
          targets: [...document.querySelectorAll('[data-native-chat-message-id] p, [class*="group/reasoning"]')].map((el) => [el.id || el.tagName, (el.innerText || "").trim().length]),
          probe: await fetch("/translate", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ text: "probe" }) }).then((r) => r.status, (e) => "ERR " + e.message),
        }))()`);
        console.error("DIAG:", JSON.stringify(diag));
      } catch (e) {
        console.error("DIAG unavailable:", e.message);
      }
    }
    console.error("REQUESTS:", JSON.stringify(requests));
    process.exitCode = 1;
  })
  .finally(async () => {
    // 先 SIGTERM 并等它真正退出:SIGKILL 只杀主进程,会把 crashpad 子进程丢成孤儿
    const stop = async (child) => {
      if (!child || child.exitCode !== null) return;
      child.kill("SIGTERM");
      await Promise.race([new Promise((r) => child.once("exit", r)), sleep(5000)]);
      if (child.exitCode === null) child.kill("SIGKILL");
    };
    await stop(daemon);
    if (client) client.close();
    await stop(chrome);
    server.close();
    await sleep(1500);
    // 只结束本次运行新带来的 Chrome 辅助进程(crashpad / updater)
    for (const pid of chromeHelperPids()) {
      if (!helpersBefore.has(pid)) {
        try {
          process.kill(pid, "SIGTERM");
        } catch {}
      }
    }
    fs.rmSync(PROFILE, { recursive: true, force: true });
    fs.rmSync(LOG_DIR, { recursive: true, force: true });
  });
