/** 等 dsh 页面真正就绪:页面里的翻译插件已执行(挂上了纯函数)且输入框存在。再超时就退出 1。
 *  用法: node wait-ready.js <ws-url> [timeoutMs]
 *  退出码:0 = 就绪;1 = 超时;2 = 连接错误。
 */
const [wsUrl, timeoutArg] = process.argv.slice(2);
const timeoutMs = Number(timeoutArg || 60000);
const ws = new WebSocket(wsUrl);
let seq = 0; const pending = new Map();
const send = (method, params = {}) => new Promise((res, rej) => { const id = ++seq; pending.set(id, { res, rej }); ws.send(JSON.stringify({ id, method, params })); });
ws.onmessage = (ev) => { const m = JSON.parse(ev.data); if (m.id && pending.has(m.id)) { const p = pending.get(m.id); pending.delete(m.id); m.error ? p.rej(new Error(JSON.stringify(m.error))) : p.res(m.result); } };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const EXPR = "(() => ({ plugin: !!window.__BSC_DSH_TEST__, composer: !!document.querySelector('[contenteditable=\"true\"]'), ready: document.readyState, title: document.title }))()";
const started = Date.now();
ws.onopen = async () => {
  try {
    let last = null;
    while (Date.now() - started < timeoutMs) {
      const r = await send("Runtime.evaluate", { expression: EXPR, returnByValue: true });
      if (r.exceptionDetails) { console.log("exception: " + r.exceptionDetails.text); process.exit(2); }
      last = r.result.value;
      if (last.plugin && last.composer) { console.log("ready after " + (Date.now() - started) + "ms"); process.exit(0); }
      await sleep(300);
    }
    console.log("timeout after " + timeoutMs + "ms; last: " + JSON.stringify(last));
    process.exit(1);
  } catch (e) { console.log("error: " + e.message); process.exit(2); }
};
ws.onerror = () => { console.log("ws error"); process.exit(2); };
