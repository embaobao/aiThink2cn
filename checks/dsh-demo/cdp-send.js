/** 向已打开的 dsh web 页面发一句话:聚焦输入框 → 真实键盘输入 → 回车。
 *  用法: node cdp-send.js <ws-url> <selector> <text>
 * 用 CDP Input 域派发真实按键,不改 DOM。
 */
const [wsUrl, selector, text] = process.argv.slice(2);
const ws = new WebSocket(wsUrl);
let seq = 0;
const pending = new Map();
const send = (method, params = {}) => new Promise((resolve, reject) => {
  const id = ++seq;
  pending.set(id, { resolve, reject });
  ws.send(JSON.stringify({ id, method, params }));
});
ws.onmessage = (ev) => {
  const msg = JSON.parse(ev.data);
  if (msg.id && pending.has(msg.id)) {
    const p = pending.get(msg.id); pending.delete(msg.id);
    msg.error ? p.reject(new Error(JSON.stringify(msg.error))) : p.resolve(msg.result);
  }
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
ws.onopen = async () => {
  try {
    const focus = await send("Runtime.evaluate", { expression: `(() => { const el = document.querySelector(${JSON.stringify(selector)}); if (!el) return null; el.focus(); const r = el.getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2 }; })()`, returnByValue: true });
    const box = focus.result.value;
    if (!box) { console.log("NO_ELEMENT"); process.exit(2); }
    await send("Input.dispatchMouseEvent", { type: "mousePressed", x: box.x, y: box.y, button: "left", clickCount: 1 });
    await send("Input.dispatchMouseEvent", { type: "mouseReleased", x: box.x, y: box.y, button: "left", clickCount: 1 });
    await sleep(200);
    await send("Input.insertText", { text });
    await sleep(300);
    await send("Input.dispatchKeyEvent", { type: "keyDown", key: "Enter", code: "Enter", windowsVirtualKeyCode: 13, nativeVirtualKeyCode: 13 });
    await send("Input.dispatchKeyEvent", { type: "keyUp", key: "Enter", code: "Enter", windowsVirtualKeyCode: 13, nativeVirtualKeyCode: 13 });
    console.log("SENT");
    process.exit(0);
  } catch (e) { console.log("ERR " + e.message); process.exit(1); }
};
ws.onerror = () => { console.log("WS error"); process.exit(3); };
setTimeout(() => { console.log("timeout"); process.exit(4); }, 15000);
