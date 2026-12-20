/** 等到页面上出现译文卡(或超时)。退出码:0 = 出现了;1 = 超时;2 = 连接错误。
 *  用法: node wait-cards.js <ws-url> [timeoutMs]
 */
const [wsUrl, timeoutArg] = process.argv.slice(2);
const timeoutMs = Number(timeoutArg || 45000);
const ws = new WebSocket(wsUrl);
let seq = 0; const pending = new Map();
const send = (method, params = {}) => new Promise((res, rej) => { const id = ++seq; pending.set(id, { res, rej }); ws.send(JSON.stringify({ id, method, params })); });
ws.onmessage = (ev) => { const m = JSON.parse(ev.data); if (m.id && pending.has(m.id)) { const p = pending.get(m.id); pending.delete(m.id); m.error ? p.rej(new Error(JSON.stringify(m.error))) : p.res(m.result); } };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const EXPR = "document.querySelectorAll('[data-bsc=\"card\"]').length";
const started = Date.now();
ws.onopen = async () => {
  try {
    while (Date.now() - started < timeoutMs) {
      const r = await send("Runtime.evaluate", { expression: EXPR, returnByValue: true });
      if (r.exceptionDetails) { console.log("exception: " + r.exceptionDetails.text); process.exit(2); }
      if ((r.result.value || 0) >= 1) { console.log("card after " + (Date.now() - started) + "ms"); process.exit(0); }
      await sleep(500);
    }
    console.log("timeout after " + timeoutMs + "ms");
    process.exit(1);
  } catch (e) { console.log("error: " + e.message); process.exit(2); }
};
ws.onerror = () => { console.log("ws error"); process.exit(2); };
