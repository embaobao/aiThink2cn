/** 在页面上用真实鼠标点击一个坐标,或点击「文本匹配」的元素。CDP Input 域,不改 DOM。
 *  用法: node cdp-click.js <ws-url> click:<x>,<y>   |  click-text:<子串>   |   dump
 *  dump: 列出可见的 button / role=button / option / menuitem 的文本与中心坐标
 */
const [wsUrl, cmd] = process.argv.slice(2);
const ws = new WebSocket(wsUrl);
let seq = 0; const pending = new Map();
const send = (method, params = {}) => new Promise((res, rej) => { const id = ++seq; pending.set(id, { res, rej }); ws.send(JSON.stringify({ id, method, params })); });
ws.onmessage = (ev) => { const m = JSON.parse(ev.data); if (m.id && pending.has(m.id)) { const p = pending.get(m.id); pending.delete(m.id); m.error ? p.rej(new Error(JSON.stringify(m.error))) : p.res(m.result); } };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const LIST = `(() => [...document.querySelectorAll('button, [role="button"], [role="option"], [role="menuitem"], [role="menuitemradio"], li')].filter(e => { const r = e.getBoundingClientRect(); return r.width > 8 && r.height > 8 && r.y >= 0 && r.y < innerHeight; }).map(e => { const r = e.getBoundingClientRect(); return { tag: e.tagName, role: e.getAttribute('role'), text: (e.innerText || e.getAttribute('aria-label') || '').replace(/\\s+/g, ' ').slice(0, 44), x: Math.round(r.x + r.width / 2), y: Math.round(r.y + r.height / 2) }; }).filter(o => o.text))()`;
async function click(x, y) {
  await send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
  await send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", clickCount: 1 });
  await send("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button: "left", clickCount: 1 });
}
ws.onopen = async () => {
  try {
    if (cmd === "dump") {
      const r = await send("Runtime.evaluate", { expression: LIST, returnByValue: true });
      for (const o of r.result.value) console.log(`${o.x},${o.y}\t${o.tag}${o.role ? "[" + o.role + "]" : ""}\t${o.text}`);
      process.exit(0);
    }
    if (cmd.startsWith("click:")) { const [x, y] = cmd.slice(6).split(",").map(Number); await click(x, y); console.log("CLICKED"); process.exit(0); }
    if (cmd.startsWith("click-text:")) {
      const needle = cmd.slice("click-text:".length);
      const r = await send("Runtime.evaluate", { expression: LIST, returnByValue: true });
      const hit = r.result.value.find((o) => o.text.includes(needle));
      if (!hit) { console.log("NOT_FOUND"); process.exit(2); }
      await click(hit.x, hit.y); console.log("CLICKED " + hit.text); process.exit(0);
    }
    console.log("bad cmd"); process.exit(1);
  } catch (e) { console.log("ERR " + e.message); process.exit(1); }
};
ws.onerror = () => { console.log("WS error"); process.exit(3); };
setTimeout(() => { console.log("timeout"); process.exit(4); }, 15000);
