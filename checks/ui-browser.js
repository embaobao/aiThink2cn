"use strict";
// 管理界面的端到端检查:隔离网关(真实翻译,免登录通道)+ headless Chrome + 真实点击。
// 覆盖:概览(网关状态 / 宿主表 / 引导条)、显示(设置写回文件并实时反映在预览)、检索。
// 运行:node checks/ui-browser.js(需本机 Chrome;联网 —— 预览用的是真实译文)
const path = require("path");
const fs = require("fs");
const os = require("os");
const assert = require("assert");
const http = require("http");
const { spawn, execFileSync } = require("child_process");

const ROOT = path.resolve(__dirname, "..");
const PY = path.join(ROOT, ".venv", "bin", "python");
const CHROME = process.env.CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const GW = Number(process.env.BSC_UI_GW_PORT || 18094);
const CDP = Number(process.env.BSC_UI_CDP_PORT || 19334);
const OUT = path.join(ROOT, ".work", "ui-browser");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let pass = 0, fail = 0;
const check = (name, cond, detail) => { if (cond) { pass++; console.log(`[PASS] ${name}`); } else { fail++; console.log(`[FAIL] ${name}${detail ? " — " + String(detail).slice(0, 200) : ""}`); } };

function freePort(p) { try { execFileSync("bash", ["-c", `lsof -nP -iTCP:${p} -sTCP:LISTEN -t >/dev/null 2>&1`]); return false; } catch { return true; } }
function stopPort(p) { try { for (const pid of execFileSync("bash", ["-c", `lsof -nP -iTCP:${p} -sTCP:LISTEN -t`]).toString().split("\n").filter(Boolean)) process.kill(Number(pid)); } catch {} }
const httpGet = (url) => new Promise((res, rej) => http.get(url, (r) => { let b = ""; r.on("data", (c) => (b += c)); r.on("end", () => res({ status: r.statusCode, body: b })); }).on("error", rej));

function cdp(ws) {
  let seq = 0; const pending = new Map(); const events = [];
  ws.onmessage = (ev) => { const m = JSON.parse(ev.data); if (m.id && pending.has(m.id)) { const p = pending.get(m.id); pending.delete(m.id); m.error ? p.rej(new Error(JSON.stringify(m.error))) : p.res(m.result); } else if (m.method) events.push(m); };
  const send = (method, params = {}) => new Promise((res, rej) => { const id = ++seq; pending.set(id, { res, rej }); ws.send(JSON.stringify({ id, method, params })); });
  const ev = async (expression) => { const r = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }); if (r.exceptionDetails) throw new Error("page exception: " + (r.exceptionDetails.exception?.description || r.exceptionDetails.text)); return r.result.value; };
  const clickText = async (text) => {
    const box = await ev(`(() => { const vis = (e) => { const r = e.getBoundingClientRect(); return r.width > 8 && r.height > 8 && r.y >= 0 && r.y < innerHeight; }; const hit = [...document.querySelectorAll('button, a, [role="button"]')].find((e) => (e.innerText || '').replace(/\\s+/g, ' ').trim() === ${JSON.stringify(text)}) || [...document.querySelectorAll('button, a, [role="button"]')].find((e) => (e.innerText || '').replace(/\\s+/g, ' ').trim().startsWith(${JSON.stringify(text + ' ')})); if (!hit) return null; hit.scrollIntoView({ block: 'center' }); const r = hit.getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2 }; })()`);
    if (!box) throw new Error("no visible element with text: " + text);
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: box.x, y: box.y });
    await send("Input.dispatchMouseEvent", { type: "mousePressed", x: box.x, y: box.y, button: "left", clickCount: 1 });
    await send("Input.dispatchMouseEvent", { type: "mouseReleased", x: box.x, y: box.y, button: "left", clickCount: 1 });
  };
  const typeInto = async (selector, text) => {
    await ev(`(() => { const el = document.querySelector(${JSON.stringify(selector)}); if (!el) return false; el.focus(); return true; })()`);
    await send("Input.insertText", { text });
  };
  return { send, ev, clickText, typeInto, events };
}

async function main() {
  fs.mkdirSync(OUT, { recursive: true });
  for (const p of [GW, CDP]) if (!freePort(p)) { console.error(`port ${p} busy; refusing to run`); process.exit(3); }
  // 隔离配置:仓库 config.yaml 的副本,端口 / 日志 / 缓存都指向 .work
  const cfg = path.join(OUT, "config.yaml");
  let yaml = fs.readFileSync(path.join(ROOT, "config.yaml"), "utf8");
  yaml = yaml.replace(/^  port: 18080$/m, `  port: ${GW}`).replace(/^  dir: logs.*$/m, `  dir: ${OUT}/logs`).replace(/^  cache_path: .*/m, `  cache_path: ${OUT}/cache.db`);
  fs.writeFileSync(cfg, yaml);
  const commentsBefore = yaml.split("\n").filter((l) => l.includes("#")).length;
  const gw = spawn(PY, ["-m", "bsc_gateway.server"], { cwd: ROOT, env: { ...process.env, BSC_CONFIG: cfg }, stdio: ["ignore", "pipe", "pipe"] });
  const gwLog = fs.createWriteStream(path.join(OUT, "gw.log")); gw.stdout.pipe(gwLog); gw.stderr.pipe(gwLog);
  for (let i = 0; i < 60; i++) { try { if ((await httpGet(`http://127.0.0.1:${GW}/healthz`)).status === 200) break; } catch {} await sleep(250); }
  const helpersBefore = new Set(execFileSync("bash", ["-c", "pgrep -f 'GoogleUpdater|Google Chrome.app/Contents/Frameworks/Google Chrome Framework.*crashpad_handler' || true"]).toString().split("\n").filter(Boolean));
  const profile = path.join(OUT, `chrome-${process.pid}`); fs.mkdirSync(profile, { recursive: true });
  const chrome = spawn(CHROME, ["--headless=new", `--remote-debugging-port=${CDP}`, "--window-size=1440,900", `--user-data-dir=${profile}`, "--no-first-run", "--no-default-browser-check", "--disable-crash-reporter", "--disable-background-networking", `http://127.0.0.1:${GW}/ui`], { stdio: ["ignore", "pipe", "pipe"] });
  const chromeLog = fs.createWriteStream(path.join(OUT, "chrome.log")); chrome.stdout.pipe(chromeLog); chrome.stderr.pipe(chromeLog);
  let ws;
  try {
    let wsUrl = "";
    for (let i = 0; i < 80 && !wsUrl; i++) { try { const list = JSON.parse((await httpGet(`http://127.0.0.1:${CDP}/json`)).body); wsUrl = (list.find((t) => t.type === "page" && t.webSocketDebuggerUrl) || {}).webSocketDebuggerUrl || ""; } catch {} if (!wsUrl) await sleep(250); }
    check("Chrome CDP ready", !!wsUrl);
    if (!wsUrl) return finish();
    ws = new WebSocket(wsUrl);
    await new Promise((res, rej) => { ws.onopen = res; ws.onerror = () => rej(new Error("ws")); });
    const { ev, clickText, typeInto } = cdp(ws);
    // 等页面真正渲染出来再读:机器忙时 1.5s 不够,#gw-text 还是 null,第一句就读 .innerText 会抛异常
    for (let i = 0; i < 80; i++) { if (await ev(`!!document.querySelector('#gw-text')`)) break; await sleep(250); }
    check("界面加载出网关状态行", await ev(`!!document.querySelector('#gw-text')`));
    // 页面里收集 JS 异常:任何未捕获错误都算失败
    await ev(`(() => { window.__bscErrs = []; addEventListener('error', (e) => __bscErrs.push(String(e.message))); addEventListener('unhandledrejection', (e) => __bscErrs.push('rej: ' + String(e.reason && e.reason.message || e.reason))); return 1; })()`);

    // ---------- 概览 ----------
    for (let i = 0; i < 40; i++) { if (await ev(`(document.querySelector('#gw-text') || {}).innerText`) !== "连接中…") break; await sleep(250); }
    const ov = await ev(`(() => ({ gw: document.querySelector('#gw-text').innerText, dot: document.querySelector('#gw-dot').className, rows: document.querySelectorAll('table.hosts tbody tr').length, start: document.querySelectorAll('.start a').length, todo: document.querySelector('#nav-todo').innerText, cache: document.querySelector('#k-cache').innerText, banner: document.querySelector('.err-banner') ? document.querySelector('.err-banner').innerText : null, h1: document.querySelector('.view.active h1').innerText }))()`);
    check("概览:网关在线(唯一的色相给状态点)", ov.gw === "网关在线" && ov.dot === "dot on", JSON.stringify(ov));
    check("概览:列出全部 7 个宿主", ov.rows === 7, String(ov.rows));
    check("概览:开始引导条只列未装好的(≤ 4)", ov.start >= 1 && ov.start <= 4, String(ov.start));
    check("概览:导航上标着待办数", /^\d+$/.test(ov.todo) && Number(ov.todo) >= 1, ov.todo);
    check("概览:没有错误横幅", ov.banner === null, String(ov.banner));
    const copyLabel = await ev(`(() => { const b = document.querySelector('button.copy'); const t = b.innerText; return t; })()`);
    check("概览:安装命令按钮不带常驻的隐藏提示文字", copyLabel === "复制安装命令", copyLabel);
    await clickText("试译一句");
    for (let i = 0; i < 60; i++) { if (await ev(`!!document.querySelector('#test-out .zh:not(.pend)')`)) break; await sleep(500); }
    const test = await ev(`(() => { const z = document.querySelector('#test-out .zh'); return { zh: z ? z.innerText : null, err: !!document.querySelector('#test-out .err'), ms: document.querySelector('#k-ms').innerText }; })()`);
    check("概览:试译出真实中文", !!test.zh && /[\u4e00-\u9fff]/.test(test.zh) && !test.err, JSON.stringify(test));
    check("概览:试译耗时是真实测量", /^\d+ms$/.test(test.ms), test.ms);

    // ---------- 显示 ----------
    await clickText("显示"); await sleep(1200);
    const d0 = await ev(`(() => { const p = document.querySelector('#preview'); return { h1: document.querySelector('.view.active h1').innerText, fields: document.querySelectorAll('#settings .set-row').length, zh: [...p.querySelectorAll('.zh')].map((z) => z.innerText), style: p.dataset.style }; })()`);
    check("显示:6 项设置", d0.fields === 6, String(d0.fields));
    for (let i = 0; i < 40 && d0.zh.some((t) => t === "…"); i++) { await sleep(500); d0.zh = await ev(`[...document.querySelectorAll('#preview .zh')].map((z) => z.innerText)`); }
    check("显示:预览是真实译文", d0.zh.length >= 2 && d0.zh.every((t) => /[\u4e00-\u9fff]/.test(t)), JSON.stringify(d0.zh));
    await clickText("仅看译文"); await sleep(1200);
    const dz = await ev(`(() => { const p = document.querySelector('#preview'); return { hideSrc: p.classList.contains('hide-src'), srcVisible: [...p.querySelectorAll('.src')].some((s) => s.offsetParent !== null) }; })()`);
    check("显示:仅看译文 → 预览里原文消失", dz.hideSrc && !dz.srcVisible, JSON.stringify(dz));
    check("显示:仅看译文 → 写进了配置文件(带引号)", /^  mode: "zh_only"/m.test(fs.readFileSync(cfg, "utf8")));
    await clickText("单行"); await sleep(1200);
    const dc = await ev(`(() => { const p = document.querySelector('#preview'); const z = p.querySelector('.zh'); return { style: p.dataset.style, nowrap: getComputedStyle(z).whiteSpace, prefix: z.innerText.slice(0, 2) }; })()`);
    check("显示:单行 → 预览变 nowrap", dc.style === "compact" && dc.nowrap === "nowrap", JSON.stringify(dc));
    check("显示:单行 → 写进了配置文件", /^  style: "compact"/m.test(fs.readFileSync(cfg, "utf8")));
    // 还原,并验证注释还在
    await ev(`fetch('/config', { method: 'PUT', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ display: { mode: 'bilingual', style: 'card' } }) }).then((r) => r.status)`);
    await sleep(1500);
    const after = fs.readFileSync(cfg, "utf8");
    const commentsAfter = after.split("\n").filter((l) => l.includes("#")).length;
    check("显示:两次写回后配置文件的注释一条不少", commentsAfter === commentsBefore, `${commentsBefore} -> ${commentsAfter}`);

    // ---------- 检索 ----------
    await clickText("检索"); await sleep(600);
    await typeInto("#q", "browser"); await sleep(2500);
    const s1 = await ev(`(() => ({ q: document.querySelector('#q').value, hits: [...document.querySelectorAll('#hits .hit')].map((h) => ({ src: h.querySelector('.src').innerText, zh: h.querySelector('.zh').innerText })), empty: document.querySelector('#hits .empty') ? document.querySelector('#hits .empty').innerText : null }))()`);
    check("检索:英文关键词命中原文", s1.q === "browser" && s1.hits.length >= 1 && s1.hits.some((h) => /browser/i.test(h.src)), JSON.stringify(s1).slice(0, 220));
    await ev(`(() => { const i = document.querySelector('#q'); i.value = ''; i.dispatchEvent(new Event('input', { bubbles: true })); return 1; })()`);
    await typeInto("#q", "浏览器"); await sleep(2500);
    const s2 = await ev(`[...document.querySelectorAll('#hits .hit')].map((h) => h.querySelector('.zh').innerText)`);
    check("检索:中文关键词命中译文", s2.length >= 1 && s2.some((z) => z.includes("浏览器")), JSON.stringify(s2));
    await ev(`(() => { const i = document.querySelector('#q'); i.value = ''; i.dispatchEvent(new Event('input', { bubbles: true })); return 1; })()`);
    await typeInto("#q", "zzqqxx-no-such-word"); await sleep(2000);
    const s3 = await ev(`document.querySelector('#hits').innerText`);
    check("检索:没有命中时如实说明", /没有找到/.test(s3), s3.slice(0, 80));

    const errs = await ev(`window.__bscErrs`);
    check("全程没有未捕获的 JS 异常", errs.length === 0, JSON.stringify(errs));
  } catch (e) {
    check("检查流程无异常", false, e.stack || e.message);
  } finally {
    finish();
  }
  function finish() {
    try { ws && ws.close(); } catch {}
    try { chrome.kill("SIGTERM"); } catch {}
    try { gw.kill("SIGTERM"); } catch {}
    setTimeout(() => {
      // 按「本次新增」差集清理 Chrome 的辅助进程(不碰用户自己的 Chrome)
      try {
        for (const p of execFileSync("bash", ["-c", "pgrep -f 'GoogleUpdater|Google Chrome.app/Contents/Frameworks/Google Chrome Framework.*crashpad_handler' || true"]).toString().split("\n").filter(Boolean)) if (!helpersBefore.has(p)) { try { process.kill(Number(p)); } catch {} }
      } catch {}
      console.log(`UI-BROWSER ${fail ? "FAILED" : "OK"}  (${pass} passed, ${fail} failed)`);
      process.exit(fail ? 1 : 0);
    }, 800);
  }
}
main();
