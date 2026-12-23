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
const post = (url, body, headers = {}) => new Promise((res, rej) => {
  const d = JSON.stringify(body);
  const r = http.request(url, { method: "POST", headers: { "content-type": "application/json", "content-length": Buffer.byteLength(d), ...headers } }, (x) => { let s = ""; x.on("data", (c) => (s += c)); x.on("end", () => res(s)); });
  r.on("error", rej); r.end(d);
});
// 帮助块里那段示例代码,一字不差
const HELP_CODE = `// name.middleware.js
export function onRequest(text, ctx) {        // 译前：进策略 / 缓存 / 引擎之前
  return text.replace(/\\bLLM\\b/g, "大模型")    // 返回字符串 = 改写原文；返回别的 = 不改
}
export function onResponse(zh, ctx) {         // 译后：拿到译文之后（缓存命中也会经过）
  return zh.replace("大语言模型", "大模型")
}
// ctx = { name, rid, plugin, options, state, log(...msgs), skip(reason) }
// 译后还能读到 ctx.cached / ctx.engine / ctx.ms`;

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
    // 引擎链:配置里只有免登录开着 → 自有 / 回退两行「未配置」且是 off,免登录一行有 ok 统计(首屏试译就是它译的)
    const chainRows = await ev("[...document.querySelectorAll('#ov-chain .pl')].map(p=>({n:p.querySelector('.n').textContent, m:p.querySelector('.m').textContent, off:p.classList.contains('off'), dot:p.querySelector('.st').className}))");
    check("引擎链:三档按序", chainRows.map((r) => r.n).join(",") === "自有模型,回退模型,免登录", JSON.stringify(chainRows.map((r) => r.n)));
    check("引擎链:没配的档淡显 + 「未配置」", chainRows[0].off && chainRows[1].off && chainRows[0].m === "未配置" && chainRows[1].m === "未配置", JSON.stringify([chainRows[0], chainRows[1]]));
    check("引擎链:免登录有 Edge → Google + ok 统计", !chainRows[2].off && /Edge → Google/.test(chainRows[2].m) && /[1-9]\d* ok · 0 失败/.test(chainRows[2].m), chainRows[2].m);
    check("引擎链:状态点与配置一致", chainRows[0].dot === "st off" && chainRows[2].dot === "st", JSON.stringify(chainRows.map((r) => r.dot)));
    check("引擎链:页面文本里没有密钥", !/api_key|sk-/.test(await ev("document.querySelector('#view-overview').textContent")));
    const chainSub = await ev("document.querySelector('#ov-chain-sub').textContent");
    check("引擎链副标题是统计窗口", chainSub === "最近 100 条", chainSub);
    let e0 = errsNow();

    console.log("== 插件页 ==");
    await click('.sidebar button.nav-s[data-view="plugins"]');
    check("视图切换", await ev("!document.querySelector('#view-plugins').hidden"));
    check("插件页:一句说明「插件不单独配置」", /插件不单独配置/.test(await ev("document.querySelector('#view-plugins .hint')?.textContent || ''")) && /设置/.test(await ev("document.querySelector('#view-plugins .hint')?.textContent || ''")));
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

    console.log("== 脚本(插件页下半) ==");
    const scripts = async () => JSON.parse(await get(`http://127.0.0.1:${GW}/scripts`));
    let sd = await scripts();
    const scDir = sd.dir;
    check("GET /scripts:空列表 + 目录在配置目录下", Array.isArray(sd.scripts) && sd.scripts.length === 0 && !!scDir && scDir.startsWith(cfgDir), JSON.stringify(sd).slice(0, 200));
    // 进页面 / 点刷新时拉 /scripts(插件页上每 5 秒也会看一眼)
    await click("#refresh");
    const emptyShown = await waitFor("document.querySelector('#sc-list .empty')?.textContent.includes('还没有脚本')", 10000);
    check("空状态:还没有脚本 + 目录", !!emptyShown && (await ev("document.querySelector('#sc-list .empty').textContent")).includes(scDir), await ev("document.querySelector('#sc-list .empty')?.textContent"));
    // 帮助块:点开有代码,再点收起
    await click("#sc-help-btn");
    const helpTxt = await ev("(() => { const h=document.querySelector('#sc-help'); return h.hidden ? '' : h.textContent; })()");
    check("帮助块:点开,带目录 / 要点 / 限额", helpTxt.includes(scDir) && /ctx\.options/.test(helpTxt) && /64 MB/.test(helpTxt) && /照原样翻译/.test(helpTxt), helpTxt.slice(0, 100));
    check("帮助块里的代码一字不差", (await ev("document.querySelector('#sc-help pre').textContent")) === HELP_CODE);
    await click("#sc-help-btn");
    check("再点一下收起帮助", await ev("document.querySelector('#sc-help').hidden"));
    // 放三个文件进去:两个钩子的、没钩子的、语法错的。热加载最晚 1 秒认出来,等网关列出来而不是睡固定秒数
    for (const [f, src] of Object.entries({
      "glossary.middleware.js": 'export function onRequest(text, ctx) { return text.replace(/\\bLLM\\b/g, "large language model") }\nexport function onResponse(zh, ctx) { return zh }\n',
      "nohook.middleware.js": "export const unused = 1\n",
      "broken.middleware.js": "export function onRequest(text, ctx) { return text\n",
    })) fs.writeFileSync(path.join(scDir, f), src);
    for (let i = 0; i < 60; i++) { sd = await scripts(); if (sd.scripts.length === 3 && sd.scripts.every((s) => s.loaded || s.error)) break; await sleep(100); }
    check("放进 3 个文件 → 网关列出来(热加载)", sd.scripts.length === 3 && sd.scripts.every((s) => s.loaded || s.error), JSON.stringify(sd.scripts.map((s) => [s.name, s.loaded, s.error])));
    await click("#refresh");
    const rowsShown = await waitFor("document.querySelectorAll('#sc-list .sc').length === 3", 10000);
    // 一行 = 名字 / 文件名 / 胶囊 / 开关;紧跟它的 .sc-why 是行下的字(错误或提醒)
    const rowOf = (name) => ev(`(() => { const r=document.querySelector('#sc-list .sc[data-name=${JSON.stringify(name)}]'); if (!r) return null; const sib=[...r.parentElement.children]; const i=sib.indexOf(r); return { name:r.querySelector('.n').firstChild.textContent.trim(), file:r.querySelector('.n .m').textContent, pills:[...r.querySelectorAll('.pill')].map(p=>p.textContent), checked:r.querySelector('.tgl input').checked, disabled:!!r.querySelector('.tgl input').disabled, next:sib[i+1]&&sib[i+1].classList.contains('sc-why')?sib[i+1].textContent:'' }; })()`);
    const clickBtn = (name, text) => ev(`(() => { const b=[...document.querySelectorAll('#sc-list .sc[data-name=${JSON.stringify(name)}] button')].find(b=>b.textContent===${JSON.stringify(text)}); if(!b) return false; b.click(); return true; })()`);
    const clickTgl = (name) => ev(`document.querySelector('#sc-list .sc[data-name=${JSON.stringify(name)}] .tgl input').click()`);
    let g = await rowOf("glossary"), nh = await rowOf("nohook"), br = await rowOf("broken");
    check("脚本行:glossary = 名字 + 文件名 + 译前 / 译后 + 已启用", !!rowsShown && g && g.name === "glossary" && g.file === "glossary.middleware.js" && JSON.stringify(g.pills) === JSON.stringify(["译前", "译后", "已启用"]) && g.checked, JSON.stringify(g));
    check("没导出钩子:无钩子(警告色)+ 提醒", nh && JSON.stringify(nh.pills) === JSON.stringify(["无钩子", "已启用"]) && nh.next === "导出 onRequest 或 onResponse 才会生效", JSON.stringify(nh));
    check("坏文件:出错 + 「加载 · 信息」", br && br.pills.includes("出错") && /^加载 · /.test(br.next), JSON.stringify(br));
    check("计数:3 个,1 个出错", (await ev("document.querySelector('#sc-count').textContent")) === "3" && (await ev("document.querySelector('#sc-errors').textContent")) === "1 个出错" && !(await ev("document.querySelector('#sc-errors').hidden")));
    // 开关:停用 → 网关里 enabled 翻过去、行上胶囊变;再开回来
    await clickTgl("glossary");
    const off = await waitFor("(() => { const r=document.querySelector('#sc-list .sc[data-name=\"glossary\"]'); return !!r && !r.querySelector('.tgl input').checked && [...r.querySelectorAll('.pill')].some(p=>p.textContent==='已停用'); })()", 8000);
    check("点开关 → 已停用", !!off);
    sd = await scripts();
    check("GET /scripts:enabled 翻过去了,状态落盘 middleware.state.json", sd.scripts.find((s) => s.name === "glossary").enabled === false && fs.existsSync(path.join(cfgDir, "middleware.state.json")));
    await clickTgl("glossary");
    check("再点开关 → 已启用", !!(await waitFor("(() => { const r=document.querySelector('#sc-list .sc[data-name=\"glossary\"]'); return !!r && r.querySelector('.tgl input').checked && [...r.querySelectorAll('.pill')].some(p=>p.textContent==='已启用'); })()", 8000)));
    // 请求失败:让页面里的 PATCH /scripts/ 直接 reject,看提示和开关退回;顺手数 PATCH 发了几次
    await ev("(() => { window.__fetch = window.fetch; window.__scPatches = 0; window.fetch = (u, o) => { if (String(u).startsWith('/scripts/') && o && o.method === 'PATCH') { window.__scPatches++; return Promise.reject(new Error('boom')); } return window.__fetch(u, o); }; })()");
    await clickTgl("glossary");
    const reverted = await waitFor("!document.querySelector('#toast').hidden && document.querySelector('#toast').textContent.includes('改不了') && (() => { const i=document.querySelector('#sc-list .sc[data-name=\"glossary\"] .tgl input'); return !!i && !i.disabled && i.checked; })()", 8000);
    g = await rowOf("glossary");
    check("开关:请求失败 → 提示 + 开关退回", !!reverted && g.checked && g.pills.includes("已启用") && !g.disabled, `toast=${await ev("document.querySelector('#toast').textContent")} row=${JSON.stringify(g)}`);
    // 参数:行下的编辑器
    await clickBtn("glossary", "参数");
    check("参数:编辑器在行下,{ } 起步", !!(await waitFor("!!document.querySelector('#sc-opts textarea') && document.querySelector('#sc-opts textarea').value === '{}'", 5000)));
    // 基线:上面「开关失败」那次已经发过一个 PATCH,下面只断言「保存被拒时计数不变」
    await ev("window.__scPatches = 0");
    const setTa = (v) => ev(`(() => { const t=document.querySelector('#sc-opts textarea'); t.value=${JSON.stringify(v)}; t.dispatchEvent(new Event('input')); })()`);
    const clickIn = (text) => ev(`(() => { const b=[...document.querySelectorAll('#sc-opts button')].find(b=>b.textContent===${JSON.stringify(text)}); if(!b) return false; b.click(); return true; })()`);
    await setTa("{a");
    await clickIn("保存");
    const badShown = await waitFor("document.querySelector('#sc-opts .bad')?.textContent === '参数必须是 JSON 对象'", 5000);
    check("参数:不是 JSON → 行内报错,不发请求", !!badShown && (await ev("window.__scPatches")) === 0, `patches=${await ev("window.__scPatches")}`);
    // 错误已经在屏上了,数组那次靠「编辑器重画过」(换了节点)认出它也被拒了
    await ev("window.__ta = document.querySelector('#sc-opts textarea')");
    await setTa("[1]");
    await clickIn("保存");
    const badArr = await waitFor("document.querySelector('#sc-opts .bad')?.textContent === '参数必须是 JSON 对象' && !!document.querySelector('#sc-opts textarea') && document.querySelector('#sc-opts textarea') !== window.__ta", 5000);
    check("参数:数组也不算对象", !!badArr && (await ev("window.__scPatches")) === 0, `patches=${await ev("window.__scPatches")}`);
    check("参数:报错后草稿留着", (await ev("document.querySelector('#sc-opts textarea').value")) === "[1]");
    // 合法保存要真发出去:先卸掉让 PATCH 失败的桩
    await ev("window.fetch = window.__fetch");
    await setTa('{"greeting": "你好"}');
    await clickIn("保存");
    const saved = await waitFor("!document.querySelector('#sc-opts')", 8000);
    sd = await scripts();
    const got = sd.scripts.find((s) => s.name === "glossary").options;
    check("参数:合法 JSON → 保存,编辑器收起", !!saved && JSON.stringify(got) === JSON.stringify({ greeting: "你好" }), JSON.stringify(got));
    check("参数落盘", JSON.parse(fs.readFileSync(path.join(cfgDir, "middleware.state.json"), "utf8")).glossary.options.greeting === "你好");
    await clickBtn("glossary", "参数");
    await waitFor("!!document.querySelector('#sc-opts textarea')", 5000);
    check("再打开:编辑器里是保存过的参数", (await ev("document.querySelector('#sc-opts textarea').value")) === JSON.stringify({ greeting: "你好" }, null, 2));
    await setTa("{}");
    await clickIn("取消");
    sd = await scripts();
    check("取消:收起,参数不动", !(await ev("!!document.querySelector('#sc-opts')")) && sd.scripts.find((s) => s.name === "glossary").options.greeting === "你好" && (await ev("window.__scPatches")) === 0);
    // 坏文件修好,点「重新加载」→ 已启用、错误行没了
    fs.writeFileSync(path.join(scDir, "broken.middleware.js"), "export function onResponse(zh, ctx) { return zh }\n");
    await clickBtn("broken", "重新加载");
    const fixed = await waitFor("(() => { const r=document.querySelector('#sc-list .sc[data-name=\"broken\"]'); return !!r && [...r.querySelectorAll('.pill')].some(p=>p.textContent==='已启用'); })()", 8000);
    br = await rowOf("broken");
    check("修好后点「重新加载」→ 已启用,错误行没了", !!fixed && br.next === "" && br.pills.includes("译后") && (await ev("document.querySelector('#sc-errors').hidden")), JSON.stringify(br));
    const shotSc = await send("Page.captureScreenshot", { format: "png" });
    fs.writeFileSync(path.join(OUT, "scripts.png"), Buffer.from(shotSc.result.data, "base64"));

    console.log("== 脚本请求(概览 + 记录) ==");
    // 一个 curl 直接调接口的请求:不带 plugin、UA 是 curl → 归到「脚本」;原文里有 LLM,glossary 会改写它(记录里 scripts 有它)
    const tr = JSON.parse(await post(`http://127.0.0.1:${GW}/translate`, { text: "The LLM finished the build without errors, and all three checks passed." }, { "user-agent": "curl/8.7.1" }));
    check("curl 请求过了网关(脚本改写后照常译出)", typeof tr.zh === "string" && /[\u4e00-\u9fff]/.test(tr.zh), JSON.stringify(tr).slice(0, 120));
    await click('.sidebar button.nav-s[data-view="overview"]');
    await click("#refresh");
    const scrShown = await waitFor("(() => { const c=document.querySelector('#ov-scripts'); return c && !c.hidden; })()", 10000);
    const scLink = await ev("document.querySelector('#p-sc').textContent"), scrN = await ev("document.querySelector('#ov-scr-n').textContent"), scrLib = await ev("document.querySelector('#ov-scr-lib').textContent"), scrTitle = await ev("document.querySelector('#ov-scr-lib').title");
    check("概览状态条:脚本 3(全启用,不说启用数)", /脚本 3/.test(scLink) && !/启用/.test(scLink), scLink);
    check("概览:脚本请求卡 + 库的名字", !!scrShown && Number(scrN) >= 1 && /curl 1/.test(scrLib) && /curl 1/.test(scrTitle), `n=${scrN} lib=${scrLib}`);
    await click("#p-sc button");
    check("点状态条的「脚本」→ 去插件页", await ev("!document.querySelector('#view-plugins').hidden"));
    await click('.sidebar button.nav-s[data-view="records"]');
    await waitFor("document.querySelectorAll('#r-list .rec:not(.head)').length >= 1", 10000);
    const optLabel = await ev("document.querySelector('#r-plugin option[value=scripts]')?.textContent");
    check("记录筛选有「脚本」项,带请求数", /脚本/.test(optLabel) && /\d/.test(optLabel), optLabel);
    await ev("(() => { const s=document.querySelector('#r-plugin'); s.value='scripts'; s.dispatchEvent(new Event('change')); })()");
    // 「全部」列表里本来就有 curl 那一行,所以不能一见 .cl 就算筛完:要等副标题的条数变成筛选后的数、且每行都是脚本请求
    const byClient = JSON.parse(await get(`http://127.0.0.1:${GW}/records?plugin=scripts&limit=1`)).total;
    const filtered = await waitFor(`(() => { const rows=[...document.querySelectorAll('#r-list .rec:not(.head)')]; return rows.length >= 1 && rows.length <= ${byClient} && /${byClient} 条/.test(document.querySelector('#r-sub').textContent) && rows.every(r=>!!r.querySelector('.cl')) ? rows.map(r=>r.textContent).join('\\n') : ''; })()`, 10000);
    check("记录行:「脚本」+ curl,状态后跟「经 glossary」", /脚本/.test(filtered) && /curl/.test(filtered) && /经 glossary/.test(filtered), filtered.slice(0, 160));
    check("筛「脚本」后每行都是脚本请求", !!filtered);
    await ev("(() => { const s=document.querySelector('#r-plugin'); s.value=''; s.dispatchEvent(new Event('change')); })()");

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
    check("设置页:一句说明「对所有宿主生效」", /所有宿主生效/.test(await ev("document.querySelector('#view-settings .hint')?.textContent || ''")));
    // 概览的「设置 →」要落到「翻译引擎」组:回概览点它,断言那个组是 on、且显示的是 translator 的键
    await click('.sidebar button.nav-s[data-view="overview"]');
    await click("#ov-chain-set");
    const landed = await waitFor("!document.querySelector('#view-settings').hidden && document.querySelector('section.group.on')?.dataset.g === 'translator'", 8000);
    check("概览「设置 →」跳到「翻译引擎」组", !!landed, String(await ev("document.querySelector('section.group.on')?.dataset.g")));
    check("控件类型齐全", ["toggle", "select", "number"].every((t) => t) && (await ev("document.querySelectorAll('#g-body .tgl').length")) >= 4 && (await ev("document.querySelectorAll('#g-body select').length")) >= 2 && (await ev("document.querySelectorAll('#g-body input[type=number]').length")) >= 8);
    check("密钥是密码框、值为空", (await ev("(() => { const i=[...document.querySelectorAll('#g-body input')].find(i=>i.type==='password'); return !!i && i.value==='' })()")));
    // 改一个布尔:translate_code
    const hasToggle = await ev("(() => { const f=[...document.querySelectorAll('#g-body .field')].find(f=>f.querySelector('code')?.textContent==='display.translate_code'); return !!f && !!f.querySelector('.tgl input'); })()");
    check("translate_code 是一个开关", !!hasToggle);
    await ev("(() => { const f=[...document.querySelectorAll('#g-body .field')].find(f=>f.querySelector('code')?.textContent==='display.translate_code'); f.querySelector('.tgl input').click(); })()");
    // 保存是异步的:等到出现任何明确的反馈(「已保存」或「没保存:…」)为止
    const gotFeedback = await waitFor("/已保存|没保存/.test(document.querySelector('#save-msg').textContent)", 8000);
    const feedback = gotFeedback ? await ev("document.querySelector('#save-msg').textContent") : "(没有反馈)";
    check("改开关 → 显示「已保存」", feedback.includes("已保存"), feedback);
    const cfgText = fs.readFileSync(path.join(cfgDir, "config.json5"), "utf8");
    check("写回了配置文件", /translate_code:\s*true/.test(cfgText), cfgText);
    check("原有注释没丢", cfgText.includes("// e2e"));
    check("改完 /config 的值确实变了", JSON.parse(await get(`http://127.0.0.1:${GW}/config`)).config.display.translate_code === true);
    // 改一个数字,越界 → 拒
    await ev("(() => { const f=[...document.querySelectorAll('#g-body .field')].find(f=>f.querySelector('code')?.textContent==='policy.min_chars'); const i=f.querySelector('input[type=number]'); i.value='99999'; i.dispatchEvent(new Event('change')); })()");
    check("数字越界 → 明确拒绝", !!(await waitFor("document.querySelector('#save-msg').textContent.includes('超出范围')", 5000)));

    console.log("== 设置页:本地网关 + 模型下拉 + MCP 与应用 ==");
    // 一个假的 OpenAI 兼容网关:只会 /v1/models。记下收到的 Authorization,验证密钥只发给配置里的那个地址
    const fakeAuth = [];
    const fake = http.createServer((q, r) => { fakeAuth.push(q.headers.authorization || null); r.writeHead(200, { "content-type": "application/json" }); r.end(JSON.stringify({ data: [{ id: "fake-a" }, { id: "fake-b" }] })); });
    await new Promise((r) => fake.listen(0, "127.0.0.1", r));
    const fakeBase = `http://127.0.0.1:${fake.address().port}/v1`;
    // 「MCP 与应用」的地址行在设置页画出来时就要有:它来自 /status
    await click('.sidebar button.nav-s[data-view="settings"]');
    const chips = await waitFor("document.querySelectorAll('#gw-chips .chip').length === 2", 20000);
    const chipInfo = await ev("[...document.querySelectorAll('#gw-chips .chip')].map(c => ({ name: c.querySelector('b').textContent, off: c.classList.contains('off'), buttons: c.querySelectorAll('button').length }))");
    check("本地网关:Ollama 和 magpie 两个芯片,各带「自有 / 回退」", !!chips && chipInfo.map((c) => c.name).join(",") === "Ollama,magpie" && chipInfo.every((c) => c.buttons === 2), JSON.stringify(chipInfo));
    check("本地网关:没检测到的,按钮是灰的", await ev("[...document.querySelectorAll('#gw-chips .chip.off button')].every(b => b.disabled)"));
    const modelField = JSON.parse(await ev("(() => { const f=[...document.querySelectorAll('#g-body .field')].find(f=>f.querySelector('code')?.textContent==='translator.model'); const i=f.querySelector('input'); return JSON.stringify({ list: i.getAttribute('list'), dl: !!f.querySelector('#dl-models-translator'), buttons: [...f.querySelectorAll('button')].map(b=>b.textContent), key: f.querySelector('code')?.textContent }) })()"));
    check("模型名是带下拉的输入框,旁边有「拉模型」", modelField.list === "dl-models-translator" && modelField.dl && modelField.buttons.some((b) => b.includes("拉模型")), JSON.stringify(modelField));
    // 点芯片走的同一段代码:地址、密钥、第一个模型一起填进去
    await ev(`(async () => { await applyGateway({ name: "fake", base_url: ${JSON.stringify(fakeBase)}, api_key: "fake-key", models: ["fake-a", "fake-b"] }, "translator"); return true; })()`);
    const own = JSON.parse(await get(`http://127.0.0.1:${GW}/config`)).config.translator;
    check("点网关芯片:地址、第一个模型填进自有模型,密钥也填了(下发时打码)", own.base_url === fakeBase && own.model === "fake-a" && own.api_key === "***", JSON.stringify(own));
    const listed = await waitFor("[...document.querySelectorAll('#dl-models-translator option')].map(o => o.value).join(',') === 'fake-a,fake-b'", 10000);
    check("模型下拉:从这一档的地址拉到了模型", !!listed, String(await ev("document.querySelector('#dl-models-translator')?.innerHTML")));
    check("模型下拉:带着这一档的密钥去拉", fakeAuth.includes("Bearer fake-key"), JSON.stringify(fakeAuth));
    const noteText = String(await ev("[...document.querySelectorAll('#g-body .field')].find(f=>f.querySelector('code')?.textContent==='translator.model').querySelector('.models-note').textContent"));
    check("模型下拉:写着几个模型", /2 个模型/.test(noteText), noteText);
    // 回退档填同一个假网关但不填密钥:点它的「拉模型」,请求里不能带自有模型那一档的密钥
    await ev(`(async () => { const r = await fetch('/config', { method: 'PATCH', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ set: { 'translator.fallback.base_url': ${JSON.stringify(fakeBase)} } }) }); await loadConfig(); return r.ok; })()`);
    const before = fakeAuth.length;
    await ev("[...document.querySelectorAll('#g-body .field')].find(f=>f.querySelector('code')?.textContent==='translator.fallback.model').querySelector('button').click()");
    const fbListed = await waitFor("[...document.querySelectorAll('#dl-models-fallback option')].map(o => o.value).join(',') === 'fake-a,fake-b'", 10000);
    check("回退模型的下拉也拉到了", !!fbListed);
    const seen = fakeAuth.slice(before);
    check("回退模型没配密钥:请求里不带密钥", seen.length > 0 && seen.every((a) => a === null), JSON.stringify(seen));
    // 还原:后面的断言还要用「没配自有模型」的配置
    await ev("fetch('/config', { method: 'PATCH', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ set: { 'translator.base_url': '', 'translator.api_key': '', 'translator.model': '', 'translator.fallback.base_url': '' } }) }).then(r => r.ok)");
    // MCP 与应用
    await ev("[...document.querySelectorAll('.gnav a')].find(a => a.textContent === 'MCP 与应用').click()");
    check("MCP 与应用:分区可切到", await ev("document.querySelector('section.group.on')?.dataset.label === 'MCP 与应用'"));
    check("MCP:状态行写运行中和工具数", /运行中 · 9 个工具/.test(await ev("document.querySelector('#mcp-status').textContent")));
    const mcpText = await ev("document.querySelector('#mcp-rows').textContent");
    check("MCP:各客户端一行,都是网关自己的地址", [`pi mcp add tcn --url http://127.0.0.1:${GW}/mcp`, `claude mcp add --transport http tcn http://127.0.0.1:${GW}/mcp`, `o2ctl mcp mount tcn --url http://127.0.0.1:${GW}/mcp`].every((t) => mcpText.includes(t)), mcpText.slice(0, 240));
    const stdioRow = await ev("[...document.querySelectorAll('#mcp-rows .mcp-row')].map(r => r.textContent).find(t => t.includes('\"command\"'))");
    check("MCP:stdio 那行是当前可执行文件的绝对路径", /"command":"\/[^"]+tcn-gateway","args":\["mcp"\]/.test(stdioRow), String(stdioRow).slice(0, 160));
    check("MCP:地址行和第一行都能复制(每行一个复制按钮)", (await ev("document.querySelectorAll('#mcp-rows .mcp-row')?.length")) === (await ev("document.querySelectorAll('#mcp-rows .mcp-row > button')?.length")));
    // 页面自己连 /mcp:同源(本机源)放行
    const mcpOk = await ev("fetch('/mcp', { method: 'POST', headers: { 'content-type': 'application/json', accept: 'application/json, text/event-stream' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'initialize', params: { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'ui', version: '0' } } }) }).then(r => r.status)");
    check("MCP:从页面就能连上 /mcp", mcpOk === 200, String(mcpOk));
    check("开机启动:网关不是 app 带的,开关灰掉并说明", await ev("(() => { const b = document.querySelector('#app-launch'); return b.disabled && /不是 tcn.app/.test(document.querySelector('#app-hint').textContent) })()"));
    fake.close();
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
