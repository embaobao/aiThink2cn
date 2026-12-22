/* tcn 管理界面的导航动效与外壳布局,从 yetone/magpie(MIT,见 NOTICE)的 app.js 移植:
   选中形状的弹簧(navTop*)、侧栏拖宽(sideDrag)、侧栏与顶栏两种布局的换位(layoutNav / fitTop / navMorph)。
   去掉了桌面壳、i18n、触屏、手机导航、子列表这些分支。在 ui.js 之后加载,用它的 $ / el / state;
   ui.js 的 nav() 切页时调这里的 navMark()。 */

const navCalm = () => matchMedia("(prefers-reduced-motion: reduce)").matches;
const sideNav = () => document.body.classList.contains("side-nav");

// ── 当前项、顶栏路径、选中形状 ───────────────────────
// 当前页那一行由一块白片标出(.nav-top-hl):app.js markNav / renderCrumb / navTopGo
function navMark(view, glide = true) {
  const row = document.querySelector(`.nav-s[data-view="${view}"]`);
  for (const b of document.querySelectorAll(".nav-s[data-view]")) {
    const on = b === row;
    b.classList.toggle("cur", on);
    if (on) b.setAttribute("aria-current", "page"); else b.removeAttribute("aria-current");
  }
  renderCrumb(row);
  navTopGo(row, glide);
}
// 顶栏说读者在哪:「分组 / 页面」(app.js renderCrumb);设置在侧栏脚上,没有分组
function renderCrumb(row) {
  const parts = [];
  if (row) {
    let gl = row.previousElementSibling;
    while (gl && !gl.matches(".nav-gl")) gl = gl.previousElementSibling;
    if (gl) parts.push(el("span", { text: gl.textContent }), el("i", { text: "/" }));
    parts.push(el("b", { text: row.querySelector("span").textContent }));
  }
  $("#crumb").replaceChildren(...parts);
}

// 选中形状用弹簧从一行滑到另一行(app.js navTop*):SwiftUI 的参数,有一点回弹。
// 一帧分四个小步,任何帧率下弹簧都真
const NAV_SPRING = { response: 0.42, damping: 0.84 }; // 秒、分数
const NAV_EASE = "cubic-bezier(.32, .72, 0, 1)";
const navTop = { row: null, y: 0, h: 0, vy: 0, vh: 0, at: 0, raf: 0, seen: false };
const rowTop = (row) => row.getBoundingClientRect().top - $("#side").getBoundingClientRect().top;
function navTopDraw(hl) {
  hl.style.transform = `translateY(${navTop.y}px)`;
  hl.style.height = navTop.h + "px";
}
function navTopPut(hl, row) {
  Object.assign(navTop, { y: rowTop(row), h: row.offsetHeight, vy: 0, vh: 0 });
  navTopDraw(hl);
}
// navTopGo 把形状送到 row;glide 为假就直接放上去
function navTopGo(row, glide) {
  const side = $("#side"), hl = side.querySelector(".nav-top-hl");
  const to = sideNav() && row ? row : null;
  side.classList.toggle("hl-on", !!to);
  // 同一行静止时,或窗口刚打开:放上去,不是送过去
  if (to && ((to === navTop.row && !navTop.raf) || !navTop.seen)) glide = false;
  navTop.row = to;
  if (!to) { cancelAnimationFrame(navTop.raf); navTop.raf = 0; hl.hidden = true; return; }
  const appearing = hl.hidden;
  hl.hidden = false;
  if (!navTop.seen) requestAnimationFrame(() => requestAnimationFrame(() => { navTop.seen = !hl.hidden; }));
  if (appearing || !glide || navCalm()) {
    cancelAnimationFrame(navTop.raf);
    navTop.raf = 0;
    navTopPut(hl, to);
    // 布局换过来后白片原位淡入
    if (appearing && glide && !navCalm()) hl.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 240, easing: NAV_EASE });
    return;
  }
  if (!navTop.raf) { navTop.at = performance.now(); navTop.raf = requestAnimationFrame(navTopStep); }
}
function navTopStep(now) {
  const hl = $("#side").querySelector(".nav-top-hl"), row = navTop.row;
  if (!hl || !row || !row.isConnected) { navTop.raf = 0; return; }
  const dt = Math.min(1 / 30, Math.max(0, (now - navTop.at) / 1000));
  navTop.at = now;
  const k = (2 * Math.PI / NAV_SPRING.response) ** 2, c = 4 * Math.PI * NAV_SPRING.damping / NAV_SPRING.response;
  const ty = rowTop(row), th = row.offsetHeight;
  for (let i = 0, d = dt / 4; i < 4; i++) {
    navTop.vy += (k * (ty - navTop.y) - c * navTop.vy) * d;
    navTop.y += navTop.vy * d;
    navTop.vh += (k * (th - navTop.h) - c * navTop.vh) * d;
    navTop.h += navTop.vh * d;
  }
  const still = Math.abs(ty - navTop.y) < 0.25 && Math.abs(navTop.vy) < 4 && Math.abs(th - navTop.h) < 0.25 && Math.abs(navTop.vh) < 4;
  if (still) { navTopPut(hl, row); navTop.raf = 0; return; }
  navTopDraw(hl);
  navTop.raf = requestAnimationFrame(navTopStep);
}

// ── 两种布局:侧栏,或顶栏里的页签(app.js layoutNav) ──
// 读者用顶栏按钮选的布局(toggleSideNav)留着,像 Mac 应用记着侧栏开没开;没选过就一直是侧栏
let navPick = "";
try { navPick = localStorage.getItem("tcn.navLayout") || ""; } catch { /* by default, then */ }
if (navPick !== "side" && navPick !== "top") navPick = "";
function layoutNav() {
  const on = navPick ? navPick === "side" : true;
  const side = $("#side"), nav = $("#nav"), brand = $(".brand"), prefs = $("#prefs"), btn = $("#sideToggle");
  document.body.classList.toggle("side-nav", on);
  side.hidden = !on;
  $("#crumb").hidden = !on;
  if (on) {
    $(".side-top").append(btn, brand);
    $(".side-scroll").append(nav);
    $(".side-foot").prepend(prefs);
  } else {
    $(".top").prepend(btn, brand);
    $("#crumb").after(nav);
    nav.append(prefs);
  }
  nav.classList.toggle("segs", !on);
  navMark(state.view, false);
  sideWidth();
  renderSideToggle();
  fitTop();
}
// 窄顶栏(app.js fitTop):先收版本行,再收名字,再把页签挤紧,最后整个品牌让位;
// 侧栏窄得放不下名字时也只留标识
function fitTop() {
  const top = $(".top"), nav = $("#nav"), actions = $(".actions"), st = $(".side-top");
  st.classList.toggle("tight", st.scrollWidth > st.clientWidth);
  top.classList.remove("spare", "tight", "cramped", "crowded");
  const fits = () => {
    const a = actions.getBoundingClientRect(), t = top.getBoundingClientRect();
    // 按钮贴着内边距;页面缩放下文字的边缘可能量出一点点,不算溢出
    if (a.right > t.right - parseFloat(getComputedStyle(top).paddingRight) + 0.5) return false;
    if (sideNav()) return true;
    const left = $("#sideToggle").getBoundingClientRect().right, n = nav.getBoundingClientRect();
    return left + 8 <= n.left && n.right + 8 <= a.left;
  };
  for (const s of sideNav() ? ["spare"] : ["spare", "tight", "cramped", "crowded"]) {
    if (fits()) return;
    top.classList.add(s);
  }
}
const topFit = new ResizeObserver(fitTop);
for (const e of [".top", ".brand", ".actions"]) topFit.observe($(e));
document.fonts?.ready.then(fitTop);
// 行在静止时挪了位,形状留在它的行上
const rowFit = new ResizeObserver(() => {
  const hl = $("#side").querySelector(".nav-top-hl");
  if (!navTop.raf && navTop.row && !hl.hidden) navTopPut(hl, navTop.row);
});
rowFit.observe($("#nav"));
rowFit.observe($(".side-foot"));

// 侧栏的宽度:拖过就用读者自己的(sideDrag),否则 ui.css 的;窄窗口里至多约占三分之一
const SIDE_MIN = 168, SIDE_MAX = 320;
let sideW = 0;
try { sideW = Math.round(+localStorage.getItem("tcn.sideWidth")) || 0; } catch { /* css's, then */ }
const sideFit = (w) => Math.round(Math.max(SIDE_MIN, Math.min(w, SIDE_MAX, innerWidth * 0.36)));
function sideWidth() {
  const edge = $("#sideEdge");
  if (sideW) document.body.style.setProperty("--side-w", sideFit(sideW) + "px");
  else document.body.style.removeProperty("--side-w");
  if (!edge || !sideNav()) return;
  const w = Math.round($("#side").getBoundingClientRect().width);
  edge.setAttribute("aria-valuenow", String(w));
  edge.setAttribute("aria-valuemin", String(SIDE_MIN));
  edge.setAttribute("aria-valuemax", String(sideFit(SIDE_MAX)));
}
function sideKeep(w) {
  sideW = sideFit(w);
  try { localStorage.setItem("tcn.sideWidth", String(sideW)); } catch { /* this time only */ }
  sideWidth();
}
// 拖它的边,边跟着指针走;拖得比最窄还窄很多,侧栏就收起来(像 Mac 应用那样),宽度留着等它回来。方向键也能移
function sideDrag(edge) {
  edge.addEventListener("pointerdown", (e) => {
    if (e.button !== 0 || !sideNav()) return;
    e.preventDefault();
    edge.setPointerCapture(e.pointerId);
    const from = $("#side").getBoundingClientRect().width - e.clientX;
    document.body.classList.add("side-drag");
    let w = 0;
    const move = (m) => {
      const want = from + m.clientX;
      // 收起来再拖开时,回到这次拖之前的宽度
      if (want < SIDE_MIN - 64) { w = 0; end(); sideWidth(); toggleSideNav(); return; }
      w = sideFit(want);
      document.body.style.setProperty("--side-w", w + "px");
    };
    const end = () => {
      edge.removeEventListener("pointermove", move);
      edge.removeEventListener("pointerup", end);
      edge.removeEventListener("pointercancel", end);
      if (edge.hasPointerCapture(e.pointerId)) edge.releasePointerCapture(e.pointerId);
      document.body.classList.remove("side-drag");
      if (w) sideKeep(w);
    };
    edge.addEventListener("pointermove", move);
    edge.addEventListener("pointerup", end);
    edge.addEventListener("pointercancel", end);
  });
  edge.addEventListener("keydown", (e) => {
    const step = e.shiftKey ? 32 : 8;
    const d = { ArrowLeft: -step, ArrowRight: step }[e.key];
    if (!d || !sideNav()) return;
    e.preventDefault();
    sideKeep($("#side").getBoundingClientRect().width + d);
  });
  addEventListener("resize", () => { if (sideW) sideWidth(); });
}
// 顶栏那个按钮,像 Mac 应用的一样;Mac 上 ⌃⌘S 也行
const SIDE_KEYS = /Mac/.test(navigator.platform) ? "⌃⌘S" : "Ctrl+Shift+S";
function renderSideToggle() {
  const b = $("#sideToggle"), label = sideNav() ? "收起侧栏" : "显示侧栏";
  b.title = `${label} (${SIDE_KEYS})`;
  b.setAttribute("aria-label", label);
  b.setAttribute("aria-pressed", String(sideNav()));
}
function toggleSideNav() {
  navPick = sideNav() ? "top" : "side";
  try { localStorage.setItem("tcn.navLayout", navPick); } catch { /* this time only */ }
  navMorph(layoutNav);
}
// 两种布局换位是一个动作(app.js navMorph):有 View Transitions 就用它,没有或要少动就直接换;超过 MORPH_MAX 的过渡被截断
const MORPH_MAX = 1500;
function navMorph(change) {
  if (navCalm() || !document.startViewTransition) { change(); return; }
  const root = document.documentElement;
  root.classList.add("nav-morph");
  const vt = document.startViewTransition(change);
  const stuck = setTimeout(() => vt.skipTransition(), MORPH_MAX);
  vt.finished.finally(() => { clearTimeout(stuck); root.classList.remove("nav-morph"); });
}

// ── 启动 ────────────────────────────────────────────
layoutNav();
$("#sideToggle").addEventListener("click", toggleSideNav);
sideDrag($("#sideEdge"));
addEventListener("keydown", (e) => {
  if (e.key.toLowerCase() !== "s" || !e.ctrlKey) return;
  if (SIDE_KEYS === "⌃⌘S" ? e.metaKey : e.shiftKey) { e.preventDefault(); toggleSideNav(); }
});
