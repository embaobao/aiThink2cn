/** 在已打开的 dsh web 页面里执行一段表达式，打印结果（CDP Runtime.evaluate）。
 *  用法: node cdp-eval.js <ws-url> <expr> [await-promise]
 */
const [wsUrl, expr, awaitFlag] = process.argv.slice(2);
const ws = new WebSocket(wsUrl);
const done = (code, msg) => { console.log(msg); process.exit(code); };
ws.onopen = () => {
  ws.send(JSON.stringify({
    id: 1, method: "Runtime.evaluate",
    params: { expression: expr, awaitPromise: awaitFlag === "await", returnByValue: true },
  }));
};
ws.onmessage = (ev) => {
  const msg = JSON.parse(ev.data);
  if (msg.id !== 1) return;
  if (msg.result?.exceptionDetails) done(1, "EXCEPTION: " + JSON.stringify(msg.result.exceptionDetails, null, 1));
  done(0, JSON.stringify(msg.result?.result?.value, null, 1));
};
ws.onerror = (e) => done(2, "WS error " + e.message);
setTimeout(() => done(3, "timeout"), 15000);
