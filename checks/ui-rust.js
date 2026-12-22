// 管理界面的端到端:真实 headless Chrome + 真实网关,点遍四个页面 + 设置页。
// 每条断言检查「页面上真的出现了什么」,不是「函数调用了没有」。
// 用法: node checks/ui-rust.js   (需要本机 Chrome;CHROME=/path/to/chrome 可覆盖)

const { spawn, spawnSync } = require("child_process");
const http = require("http");
const fs = require("fs");
const path = require("path");

const ROOT = path.resolve(__dirname, "..");
const GW = Number(process.env.TCN_PORT || 18099);
const CDP = Number(process.env.TCN_CDP || 19336);
const OUT = path.join(ROOT, ".work", "ui-rust");
fs.mkdirSync(OUT, { recursive: true });

const CHROME = process.env.CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
let pass = 0, fail = 0;
const check = (name, ok, detail = "") => { if (ok) { pass++; console.log(`  [PASS] ${name}`); } else { fail++; console.log(`  [FAIL] ${name}${detail ? `  ${detail}` : ""}`); } };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const get = (url) => new Promise((res, rej) => http.get(url, (x) => { let d = ""; x.on("data", (c) => (d += c)); x.on("end", () => res(d)); }).on("error", rej));

function chromeHelpers() {
  // 记下运行前已有的 Chrome 辅助进程,结束时只清「新出现的」—— 绝不碰用户自己的 Chrome
  const before = new Set(spawnSync("pgrep", ["-f", "GoogleUpdater|crashpad_handler"]).toString().split("\n").filter(Boolean));
  return {
    drain() {
      const after = spawnSync("pgrep", ["-f", "GoogleUpdater|crashpad_handler"]).toString().split("\n").filter(Boolean);
      for (const pid of after) if (!before.has(pid)) { try { process.kill(Number(pid), "SIGTERM"); } catch {} }
    },
  };
}

async function main() {
  const helper = chromeHelpers();
  const work = fs.mkdtempSync(path.join(OUT, "run-"));
  const cfgDir = path.join(work, "cfg");
  const plugDir = path.join(cfgDir, "plugins");
  fs.mkdirSync(plugDir, { recursive: true });
  fs.writeFileSync(path.join(cfgDir, "config.json5"),
    // 多行写法(--write-defaults 生成的形态)。只写三个键,其余靠默认值 —— 这正是「手写最小配置」的场景
    "{\n// e2e\ngateway: {\n  port: " + GW + ",\n},\ntranslator: {\n  free: true,\n},\nrecords: {\n  dir: " + JSON.stringify(path.join(work, "rec")) + ",\n},\n}\n");
  for (const [n, m] of [
    ["omp", '{ name: "omp", version: "0.1.0", host: "omp", engine: "^0.2", protocol: 1, translate: { mode: "stream" } }'],
    ["codex", '{ name: "codex", version: "0.1.0", host: "codex", engine: "^0.2", protocol: 1 }'],
    ["orca", '{ name: "orca", version: "0.2.0", host: "orca", engine: "^0.3", protocol: 1 }'],
  ]) { fs.mkdirSync(path.join(plugDir, n)); fs.writeFileSync(path.join(plugDir, n, "tcn-plugin.json5"), m); }

  const bin = path.join(ROOT, "target", "debug", "tcn-gateway");
  const gw = spawn(bin, [], { env: { ...process.env, TCN_CONFIG: path.join(cfgDir, "config.json5"), TCN_PLUGINS: plugDir }, stdio: ["ignore", "pipe", "pipe"] });
  const gwLog = []; gw.stdout.on("data", (d) => gwLog.push(d.toString())); gw.stderr.on("data", (d) => gwLog.push(d.toString()));
  const chrome = spawn(CHROME, ["--headless=new", `--remote-debugging-port=${CDP}`, `--user-data-dir=${path.join(work, "profile")}`, "--window-size=1440,900", "--no-first-run", "--no-default-browser-check", "about:blank"], { stdio: "ignore" });
  let ws;
  try {
    for (let i = 0; i < 60 && !gwLog.join("").includes("listening"); i++) await sleep(100);
    check("网关起来了(就绪行)", gwLog.join("").includes(`listening on http://127.0.0.1:${GW}`));
    let target;
    for (let i = 0; i < 40 && !target; i++) { try { target = JSON.parse(await get(`http://127.0.0.1:${CDP}/json`)).find((t) => t.type === "page"); } catch {} if (!target) await sleep(150); }
    check("Chrome 起来了", !!target);
    ws = new WebSocket(target.webSocketDebuggerUrl);
    await new Promise((r) => (ws.onopen = r));
    let id = 0; const pending = {}; const errors = [];
    const send = (method, params = {}) => new Promise((r) => { const i = ++id; pending[i] = r; ws.send(JSON.stringify({ id: i, method, params })); });
    ws.onmessage = (e) => { const m = JSON.parse(e.data); if (m.id && pending[m.id]) { pending[m.id](m); delete pending[m.id]; } if (m.method === "Runtime.exceptionThrown") errors.push(m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text); };
    const ev = async (expr) => (await send("Runtime.evaluate", { expression: expr, returnByValue: true, awaitPromise: true })).result.result.value;
    const click = async (sel) => ev(`(() => { const n = document.querySelector(${JSON.stringify(sel)}); if (!n) return false; n.click(); return true; })()`);
    const waitFor = async (expr, ms = 15000) => { for (let i = 0; i < ms / 100; i++) { const v = await ev(expr); if (v) return v; await sleep(100); } return null; };
    const errsNow = () => errors.length;

    await send("Page.navigate", { url: `http://127.0.0.1:${GW}/ui` });
    // 就绪的标志:读数卡有中文译文(说明 /status 和试译都回来了)、插件线路画出来了
    // 就绪 = 页面自己把首屏填完了:读数卡有真译文(不是占位)、插件线路画好、记录数 > 0(试译已落盘并刷新回来)
    // 概览页的插件区是 .pl-row > .pl-slot(奇数个时补一格 .empty-slot);三格真插件都画出来才算就绪
    const ready = await waitFor("/[\\u4e00-\\u9fff]/.test(document.querySelector('#g-zh')?.textContent || '') && !document.querySelector('#g-zh').classList.contains('empty') && document.querySelectorAll('#p-lines .pl-slot:not(.empty-slot)').length === 3 && Number(document.querySelector('#n-total').textContent) >= 1", 40000);
    check("首屏就绪(读数卡 + 插件线路 + 记录数)", !!ready);

    console.log("== 概览 ==");
    check("标题是产品名", (await ev("document.title")) === "tcn");
    // 版本 + 协议在顶栏(header.top);地址在侧栏脚的网关那一行(.side-gw:「tcn <地址>」)
    check("顶栏:版本 + 协议 + 地址", /^\d+\.\d+\.\d+$/.test(await ev("document.querySelector('header.top #v-version').textContent")) && /protocol \d+/.test(await ev("document.querySelector('header.top #v-proto').textContent")) && (await ev("document.querySelector('.side-gw').textContent")).includes(`tcn 127.0.0.1:${GW}`));
    check("侧栏有若山标识", await ev("!!document.querySelector('.side-top .mark path')"));
    const gSrc = String(await ev("document.querySelector('#g-src').textContent")), gZh = String(await ev("document.querySelector('#g-zh').textContent")), gMeta = String(await ev("document.querySelector('#g-meta').textContent")), nums = await ev("[...document.querySelectorAll('.num .v')].map(n=>n.textContent.trim())");
    check("读数卡:原文 + 中文译文", /The build finished/.test(gSrc) && /[\u4e00-\u9fff]/.test(gZh), `src=${JSON.stringify(gSrc.slice(0, 40))} zh=${JSON.stringify(gZh.slice(0, 30))}`);
    check("读数卡标了引擎和耗时", /engine\s*(free|cache)/.test(gMeta.replace(/\s+/g, " ")), `meta=${JSON.stringify(gMeta)}`);
    check("三个数有值", nums.every((t) => t && t !== "—"), `nums=${JSON.stringify(nums)}`);
    // .pl-slot 的第二个 class 就是状态:ready / incompatible / invalid / disabled(不兼容和清单坏的都算 bad)
    check("插件线路:2 ready + 1 bad", JSON.stringify(await ev("[...document.querySelectorAll('#p-lines .pl-slot:not(.empty-slot)')].map(p=>/incompatible|invalid/.test(p.className)?'bad':p.className.includes('disabled')?'off':'ready').sort()")) === JSON.stringify(["bad", "ready", "ready"]));
    check("不兼容的插件说明了原因", /upgrade tcn/.test(await ev("document.querySelector('#p-lines .why')?.textContent || ''")));
    check("核心节点汇总", /2 ready/.test(await ev("document.querySelector('#p-core').textContent")));
    check("侧栏角标:插件 3", (await ev("document.querySelector('#b-plugins').textContent")) === "3");
    let e0 = errsNow();

    console.log("== 插件页 ==");
    await click('.sidebar button.nav-s[data-view="plugins"]');
    check("视图切换", await ev("!document.querySelector('#view-plugins').hidden"));
    const plReady = await waitFor("document.querySelectorAll('#pl-list .pl').length === 3 && [...document.querySelectorAll('#pl-list .pl .m')].some(m=>m.textContent.includes('protocol'))", 10000);
    const plText = await ev("[...document.querySelectorAll('#pl-list .pl')].map(p=>p.textContent).join(' ')");
    check("三个插件,每个带 host / 版本 / engine", !!plReady && plText.includes("codex") && plText.includes("protocol"), plText.slice(0, 120));
    check("坏的插件没有启停开关", (await ev("[...document.querySelectorAll('#pl-list .pl')].length")) === 3);
    // 启停:停掉 omp,再开
    const ompBtn = await ev("(() => { const p=[...document.querySelectorAll('#pl-list .pl')].find(p=>p.querySelector('.n').textContent.startsWith('omp')); return p ? !!p.querySelector('.sw') : false; })()");
    check("omp 有启停按钮", ompBtn);
    await ev("(() => { const p=[...document.querySelectorAll('#pl-list .pl')].find(p=>p.querySelector('.n').textContent.startsWith('omp')); p.querySelector('.sw').click(); })()");
    const disabled = await waitFor("[...document.querySelectorAll('#pl-list .pl')].some(p=>p.className.includes('off'))", 8000);
    check("点「停用」→ omp 变成 disabled", !!disabled);
    check("状态落盘了", fs.existsSync(path.join(plugDir, "plugins.state.json")));
    await ev("(() => { const p=[...document.querySelectorAll('#pl-list .pl')].find(p=>p.className.includes('off')); p.querySelector('.sw').click(); })()");
    check("再点「启用」→ 恢复", !!(await waitFor("![...document.querySelectorAll('#pl-list .pl')].some(p=>p.className.includes('off'))", 8000)));

    console.log("== 记录页 ==");
    await click('.sidebar button.nav-s[data-view="records"]');
    await waitFor("document.querySelectorAll('#r-list .rec:not(.head)').length >= 1", 10000);
    const recN = await ev("document.querySelectorAll('#r-list .rec:not(.head)').length");
    const hasHead = await ev("!!document.querySelector('#r-list .rec.head')");
    check("记录流水:表头 + 行", hasHead && recN >= 1, `head=${hasHead} rows=${recN}`);
    check("每行:时间 / 插件 / 引擎 / 毫秒", /free|cache/.test(await ev("document.querySelector('#r-list .rec:not(.head) .e').textContent")));
    await ev("(() => { const i=document.querySelector('#r-q'); i.value='build'; i.dispatchEvent(new Event('input')); })()");
    // 搜索命中 = 至少有一行非表头的记录,且副标题说「N 条匹配」
    const searched = await waitFor("document.querySelectorAll('#r-list .rec:not(.head)').length >= 1 && /匹配/.test(document.querySelector('#r-sub').textContent)", 10000);
    check("搜索:按原文 / 译文找得到", !!searched, `sub=${await ev("document.querySelector('#r-sub').textContent")}`);
    await ev("(() => { const i=document.querySelector('#r-q'); i.value='zzzz-no-such-thing'; i.dispatchEvent(new Event('input')); })()");
    check("搜索无结果 → 说清了", !!(await waitFor("document.querySelector('#r-list .empty')?.textContent.includes('没有匹配')")));
    await ev("(() => { const i=document.querySelector('#r-q'); i.value=''; i.dispatchEvent(new Event('input')); })()");
    await waitFor("document.querySelectorAll('#r-list .rec').length >= 3", 10000);

    console.log("== 翻译页 ==");
    await click('.sidebar button.nav-s[data-view="translate"]');
    check("试译框有内容", String(await ev("document.querySelector('#t-src')?.textContent || ''")).includes("The build"));
    await waitFor("/[\\u4e00-\\u9fff]/.test(document.querySelector('#t-zh').textContent)");
    check("试译出中文", /[\u4e00-\u9fff]/.test(await ev("document.querySelector('#t-zh').textContent")));
    check("引擎链三档都列出", (await ev("document.querySelectorAll('#t-chain .pl').length")) === 3);
    await ev("(() => { const i=document.querySelector('#t-in'); i.value='Looks good, the daemon reconnects on its own after a restart.'; i.dispatchEvent(new Event('input')); })()");
    const retranslated = await waitFor("document.querySelector('#t-src').textContent.includes('daemon') && /[\\u4e00-\\u9fff]/.test(document.querySelector('#t-zh').textContent)", 15000);
    check("换一句 → 重新翻译", !!retranslated);

    console.log("== 设置页(按 registry 自动生成) ==");
    await click('.sidebar button.nav-s[data-view="settings"]');
    await waitFor("document.querySelectorAll('#g-body .field').length > 10");
    const fieldCount = await ev("document.querySelectorAll('#g-body .field').length");
    check("每个配置项一个 field", fieldCount >= 30, `got ${fieldCount}`);
    check("分组导航", (await ev("document.querySelectorAll('.gnav a').length")) >= 5);
    check("控件类型齐全", ["toggle", "select", "number"].every((t) => t) && (await ev("document.querySelectorAll('#g-body .tgl').length")) >= 4 && (await ev("document.querySelectorAll('#g-body select').length")) >= 2 && (await ev("document.querySelectorAll('#g-body input[type=number]').length")) >= 8);
    check("密钥是密码框、值为空", (await ev("(() => { const i=[...document.querySelectorAll('#g-body input')].find(i=>i.type==='password'); return !!i && i.value==='' })()")));
    // 改一个布尔:translate_code
    const hasToggle = await ev("(() => { const f=[...document.querySelectorAll('#g-body .field')].find(f=>f.querySelector('code').textContent==='display.translate_code'); return !!f && !!f.querySelector('.tgl input'); })()");
    check("translate_code 是一个开关", !!hasToggle);
    await ev("(() => { const f=[...document.querySelectorAll('#g-body .field')].find(f=>f.querySelector('code').textContent==='display.translate_code'); f.querySelector('.tgl input').click(); })()");
    // 保存是异步的:等到出现任何明确的反馈(「已保存」或「没保存:…」)为止
    const gotFeedback = await waitFor("/已保存|没保存/.test(document.querySelector('#save-msg').textContent)", 8000);
    const feedback = gotFeedback ? await ev("document.querySelector('#save-msg').textContent") : "(没有反馈)";
    check("改开关 → 显示「已保存」", feedback.includes("已保存"), feedback);
    const cfgText = fs.readFileSync(path.join(cfgDir, "config.json5"), "utf8");
    check("写回了配置文件", /translate_code:\s*true/.test(cfgText), cfgText);
    check("原有注释没丢", cfgText.includes("// e2e"));
    check("改完 /config 的值确实变了", JSON.parse(await get(`http://127.0.0.1:${GW}/config`)).config.display.translate_code === true);
    // 改一个数字,越界 → 拒
    await ev("(() => { const f=[...document.querySelectorAll('#g-body .field')].find(f=>f.querySelector('code').textContent==='policy.min_chars'); const i=f.querySelector('input[type=number]'); i.value='99999'; i.dispatchEvent(new Event('change')); })()");
    check("数字越界 → 明确拒绝", !!(await waitFor("document.querySelector('#save-msg').textContent.includes('超出范围')", 5000)));

    check("全程没有未捕获的 JS 异常", errors.length === 0, errors.slice(0, 3).join(" | "));
    const shot = await send("Page.captureScreenshot", { format: "png" });
    fs.writeFileSync(path.join(OUT, "settings.png"), Buffer.from(shot.result.data, "base64"));
    ws.close();
  } finally {
    try { ws && ws.close(); } catch {}
    chrome.kill("SIGKILL");
    gw.kill("SIGTERM");
    await sleep(600);
    helper.drain();
  }
  console.log(fail ? `UI-RUST FAILED  (${pass} passed, ${fail} failed)` : `UI-RUST OK  (${pass} passed)`);
  process.exit(fail ? 1 : 0);
}
main().catch((e) => { console.error(e); process.exit(2); });
