/** 等 headless Chrome 的 CDP 端口就绪,打印第一个 page 的 webSocketDebuggerUrl。
 *  用法: node cdp-wait.js <cdp-port> [timeoutMs]
 *  退出码:0 = 就绪(输出 ws url);1 = 超时;2 = 出错。
 */
const [portArg, timeoutArg] = process.argv.slice(2);
const port = Number(portArg || 19226);
const timeoutMs = Number(timeoutArg || 20000);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const started = Date.now();
(async () => {
  while (Date.now() - started < timeoutMs) {
    try {
      const r = await fetch(`http://127.0.0.1:${port}/json`);
      if (r.ok) {
        const list = await r.json();
        const page = Array.isArray(list) && list.find((t) => t && t.type === "page" && t.webSocketDebuggerUrl);
        if (page) { console.log(page.webSocketDebuggerUrl); process.exit(0); }
      }
    } catch { /* 端口还没开,继续等 */ }
    await sleep(250);
  }
  console.error("cdp not ready after " + timeoutMs + "ms");
  process.exit(1);
})().catch((e) => { console.error(String(e && e.message || e)); process.exit(2); });
