/** 从 dsh 页面读出断言要的事实,输出一行 JSON。shell 只做简单比较 —— 不在 shell 里内嵌 JS 表达式。
 *  用法: node facts.js <ws-url>
 */
const [wsUrl] = process.argv.slice(2);
const ws = new WebSocket(wsUrl);
let seq = 0; const pending = new Map();
const send = (method, params = {}) => new Promise((res, rej) => { const id = ++seq; pending.set(id, { res, rej }); ws.send(JSON.stringify({ id, method, params })); });
ws.onmessage = (ev) => { const m = JSON.parse(ev.data); if (m.id && pending.has(m.id)) { const p = pending.get(m.id); pending.delete(m.id); m.error ? p.rej(new Error(JSON.stringify(m.error))) : p.res(m.result); } };
const EXPR = `(() => {
  const cards = [...document.querySelectorAll('[data-bsc="card"]')];
  return {
    cards: cards.length,
    pending: document.querySelectorAll('[data-bsc="pending"]').length,
    actions: document.querySelectorAll('[data-bsc="action"]').length,
    tags: cards.map((c) => c.dataset.bscTag),
    hanInCards: cards.some((c) => /[\\u4e00-\\u9fff]/.test(c.innerText)),
    paras: cards.flatMap((c) => [...c.querySelectorAll('[data-bsc-kind]')].map((p) => ({ kind: p.dataset.bscKind, text: p.innerText }))),
    pureFns: !!window.__BSC_DSH_TEST__,
    gateway: window.__DSH_BSC_GATEWAY__ || null,
    bodyText: document.body.innerText,
  };
})()`;
ws.onopen = async () => {
  try {
    const r = await send("Runtime.evaluate", { expression: EXPR, returnByValue: true });
    if (r.exceptionDetails) { console.log(JSON.stringify({ error: String(r.exceptionDetails.text) })); process.exit(1); }
    console.log(JSON.stringify(r.result.value));
    process.exit(0);
  } catch (e) { console.log(JSON.stringify({ error: e.message })); process.exit(1); }
};
ws.onerror = () => { console.log(JSON.stringify({ error: "ws" })); process.exit(2); };
setTimeout(() => { console.log(JSON.stringify({ error: "timeout" })); process.exit(3); }, 15000);
