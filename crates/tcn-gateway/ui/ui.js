/* tcn 管理界面:数据 + 渲染。无构建、无依赖。
   所有数据来自网关:/status /plugins /scripts /records /config /translate。
   设置页的控件按 /config 里的 registry 自动长出来:加一个配置项不用改这里。 */

const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => [...r.querySelectorAll(s)];
const el = (tag, attrs = {}, ...kids) => {
  const n = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v == null) continue;
    if (k === "class") n.className = v;
    else if (k === "text") n.textContent = v;
    else if (k.startsWith("on")) n.addEventListener(k.slice(2), v);
    else n.setAttribute(k, v);
  }
  for (const k of kids.flat()) if (k != null) n.append(k.nodeType ? k : document.createTextNode(k));
  return n;
};

async function api(path, opts) {
  const r = await fetch(path, opts);
  const body = r.status === 204 ? null : await r.json().catch(() => null);
  if (!r.ok) throw new Error((body && body.error) || `${r.status}`);
  return body;
}

const state = { status: null, plugins: null, scripts: null, records: null, config: null, registry: null, last: null, view: "overview" };

// ── 工具 ──────────────────────────────────────────
const fmtInt = (n) => (n == null ? "—" : Number(n).toLocaleString("en-US"));
const fmtMs = (ms) => {
  if (ms == null) return "—";
  return ms >= 1000 ? `${(ms / 1000).toFixed(ms >= 10000 ? 0 : 1)} s` : `${Math.round(ms)} ms`;
};
const fmtUp = (s) => {
  if (s == null) return "—";
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60);
  return h ? `up ${h}h ${m}m` : `up ${m}m`;
};
const ago = (ts) => {
  const d = Date.now() / 1000 - ts;
  if (d < 60) return `${Math.max(0, Math.round(d))} 秒`;
  if (d < 3600) return `${Math.round(d / 60)} 分钟`;
  return `${(d / 3600).toFixed(1)} 小时`;
};
const hms = (ts) => new Date(ts * 1000).toTimeString().slice(0, 8);
// 按指针路径取值:/policy/min_chars → config.policy.min_chars
const at = (obj, pointer) => pointer.split("/").slice(1).reduce((o, k) => (o == null ? undefined : o[k]), obj);

// ── 导航(选中形状、侧栏拖宽、布局换位在 nav.js) ────
function nav(view) {
  state.view = view;
  $$(".view").forEach((v) => { v.hidden = v.id !== `view-${view}`; });
  navMark(view);
  if (view === "records") loadRecords();
  if (view === "settings") loadConfig();
  if (view === "plugins") loadPlugins();
}
$$("[data-view]").forEach((b) => b.addEventListener("click", () => nav(b.dataset.view)));
$("#refresh").addEventListener("click", async () => {
  const b = $("#refresh");
  b.classList.add("spin");
  try { await refreshAll(true); } finally { b.classList.remove("spin"); }
});

function badge(id, n, warn) {
  const b = $("#" + id);
  if (!n) { b.hidden = true; return; }
  b.hidden = false; b.textContent = n; b.classList.toggle("warn", !!warn);
}

// ── 概览 ──────────────────────────────────────────
function spark(el_, values, { hi = 4 } = {}) {
  el_.replaceChildren();
  if (!values.length) { el_.append(el("i", { style: "height:4px" })); return; }
  const max = Math.max(...values, 1);
  values.slice(-12).forEach((v, i, arr) => {
    const isHi = i >= arr.length - hi;
    el_.append(el("i", { class: isHi ? "hi" : "", style: `height:${Math.max(6, Math.round((v / max) * 100))}%` }));
  });
}

async function loadStatus() {
  try {
    state.status = await api("/status");
    $("#down").hidden = true;
    $("#dot").className = "dot";
  } catch (e) {
    $("#down").hidden = false;
    $("#dot").className = "dot down";
    return;
  }
  const s = state.status;
  $("#v-version").textContent = s.gateway.version;
  $("#v-proto").textContent = `protocol ${s.gateway.protocol}`;
  $("#v-uptime").textContent = fmtUp(s.gateway.uptime_s);
  const g = s.plugins;
  badge("b-plugins", g.count, !g.all_good);
  badge("b-records", s.records.count);
  badge("b-overview", s.records.count);
  const problems = g.incompatible + g.invalid;
  if (problems) { $("#dot").className = "dot degraded"; }
  $("#p-sub").textContent = `${g.ready} ready · ${g.incompatible} incompatible · ${g.invalid} invalid · ${g.disabled} disabled ·`;
  // 脚本挨着插件数:启用数不等于总数时说一句,有错标红;点一下去插件页(脚本在那一页下半)
  const sc = s.scripts || {};
  const scLink = el("button", { type: "button", class: "sc-link mono", title: "脚本:译前 / 译后改写原文和译文", onclick: () => nav("plugins") }, `脚本 ${sc.total ?? 0}`);
  if (sc.enabled != null && sc.enabled !== sc.total) scLink.append(`（${sc.enabled} 启用）`);
  if (sc.errors) scLink.append(el("b", { class: "err", text: ` ${sc.errors} 个出错` }));
  $("#p-sc").replaceChildren(scLink);
  $("#v-addr").textContent = s.gateway.addr || "";
  // 三个数:来自最近 100 条的统计
  const ov = s.overview || {};
  $("#n-total").replaceChildren(document.createTextNode(fmtInt(ov.total)));
  // 没有记录时显示「—」,不要把 null 拼成「—null」
  const setNum = (id, text, unit) => {
    const n = $(id);
    n.replaceChildren();
    if (text == null) { n.append(document.createTextNode("—")); return; }
    n.append(document.createTextNode(text));
    if (unit) n.append(el("small", { text: unit }));
  };
  setNum("#n-total", ov.total == null ? null : fmtInt(ov.total));
  setNum("#n-hit", ov.total ? `${Math.round(ov.hit_rate)}` : null, "%");
  setNum("#n-p50", ov.p50_ms == null ? null : fmtMs(ov.p50_ms));
  // 量值条:记录里最近 12 条译出条目的耗时 / 命中
  const recs = (s.recent || []);
  spark($("#s-total"), recs.map((r) => 1), { hi: 12 });
  spark($("#s-hit"), recs.map((r) => (r.cached ? 2 : 1)), { hi: 12 });
  spark($("#s-p50"), recs.filter((r) => r.ms > 0).map((r) => r.ms), { hi: 4 });
  // 脚本请求:curl / SDK 直接调接口的那些,来自同一个最近窗口;列前三个库,多的并成 +N,全名单放在 title 里
  const sr = ov.script_requests || {}, libs = sr.libraries || [];
  $("#ov-scripts").hidden = !(sr.requests > 0);
  if (sr.requests > 0) {
    $("#ov-scr-n").textContent = String(sr.requests);
    const line = libs.slice(0, 3).map((l) => `${l.name} ${l.requests}`);
    if (libs.length > 3) line.splice(2, 1, `+${libs.length - 2}`);
    $("#ov-scr-lib").textContent = line.join(" · ");
    $("#ov-scr-lib").title = libs.map((l) => `${l.name} ${l.requests}`).join(" · ");
  }
  // 读数卡:最近一条
  renderLast(s.last);
  // 引擎链:配了什么模型 + 最近 100 条里每一档的表现。数据来自 /status,不用等 /config
  renderEngineChain(ov.chain || [], ov.engines || []);
  // 设置页的「MCP 与应用」分区也看 /status:开机启动的状态由 app 改,要跟着变
  renderAppSection();
  const ms = $("#mcp-status");
  if (ms && s.mcp) ms.textContent = `运行中 · ${s.mcp.tools} 个工具`;
}

const TIER_NAMES = { openai: "自有模型", fallback: "回退模型", free: "免登录" };
const hostOf = (url) => { try { return new URL(url).host; } catch { return url; } };

function renderEngineChain(chain, engines) {
  const box = $("#ov-chain");
  box.replaceChildren();
  const any = chain.some((t) => t.configured);
  box.classList.toggle("none", chain.length > 0 && !any);
  $("#ov-chain-sub").textContent = any ? "最近 100 条" : "没有可用的引擎";
  for (const t of chain) {
    const stat = engines.find((e) => e.engine === t.engine) || { ok: 0, failed: 0, p50_ms: null };
    const name = TIER_NAMES[t.engine] || t.engine;
    // 右侧:配了的档写「模型 @ 主机」,再跟统计;没配的只写「未配置」
    const detail = !t.configured ? (t.engine === "free" ? "已关闭" : "未配置")
      : [t.engine === "free" ? "Edge → Google" : `${t.model || "model"} @ ${hostOf(t.base_url)}`,
         stat.ok + stat.failed > 0 ? `${stat.ok} ok · ${stat.failed} 失败` + (stat.p50_ms != null ? ` · ${fmtMs(stat.p50_ms)}` : "") : "还没有记录"].join("  ·  ");
    box.append(el("div", { class: `pl ${t.configured ? "" : "off"}` },
      el("span", { class: t.configured ? "st" : "st off" }),
      el("span", { class: "n", text: name }),
      el("span", { class: "m", text: detail })));
  }
}
// 分组导航条:点文字是 label 的那个分组(设置页的分组按 registry 长出来,顺序固定)
function showGroup(label) {
  const a = $$("#g-nav a").find((x) => x.textContent === label);
  if (a) a.click();
}
$("#ov-chain-set").addEventListener("click", async () => {
  nav("settings");
  await loadConfig();
  showGroup("翻译引擎");
});

function renderLast(rec) {
  const live = $("#g-live");
  if (!rec) { live.textContent = "idle"; live.className = "live mono"; return; }
  const kind = rec.outcome ? rec.outcome.kind : rec.zh ? "ok" : "skip";
  const reason = rec.outcome && rec.outcome.reason;
  live.textContent = `${ago(rec.ts)}前`;
  live.className = kind === "ok" ? "live mono" : "live mono bad";
  $("#g-src").textContent = rec.src || "—";
  const zh = $("#g-zh");
  if (kind === "ok" && rec.zh) { zh.textContent = rec.zh; zh.className = "zh"; }
  else {
    zh.textContent = kind === "skip" ? `不需要译（${reason || "—"}）` : kind === "miss" ? `没译出来（${reason || "—"}）` : "—";
    zh.className = "zh empty";
  }
  $("#g-meta").replaceChildren(
    el("span", {}, "plugin ", el("b", { text: rec.plugin || (rec.client ? `脚本 · ${rec.client}` : "—") })),
    el("span", {}, "engine ", el("b", { text: rec.engine || "—" })),
    el("span", {}, el("b", { text: String(rec.ms ?? "—") }), " ms"),
    rec.rid ? el("span", {}, "rid ", el("b", { text: rec.rid })) : null,
  );
}

// ── 插件线路图（招牌:插件 = 线路,核心 = 换乘站） ──
const STATE_LABEL = { ready: "ready", incompatible: "incompatible", invalid: "invalid", disabled: "disabled" };

function renderPlugins(p) {
  const box = $("#p-lines");
  box.replaceChildren();
  if (!p.plugins.length) {
    // 没有 `tcn plugin add` 这类命令:插件 = 插件目录下一个带清单的适配器目录(plugins.rs)
    box.append(el("div", { class: "empty" }, el("b", { text: "还没有插件" }), "接入方式:在插件目录里放一个带 ", el("code", { class: "mono", text: "tcn-plugin.json5" }), " 的适配器目录;目录默认是配置文件旁的 ", el("code", { class: "mono", text: "plugins/" }), ",可用 ", el("code", { class: "mono", text: "TCN_PLUGINS" }), " 改"));
    $("#p-core").replaceChildren(el("b", { text: "核心" }), document.createTextNode("还没有插件接入"));
    return;
  }
  // 汇线图:每个插件一格,两个一排;每格右缘伸出一条线,汇到中间的竖干,竖干进核心节点。
  // 七个内置插件 = 最多四排。格子固定宽度,连线用 CSS 画,不加 SVG。
  const row = (a, b) => {
    const r = el("div", { class: "pl-row" }, a);
    r.append(b || el("div", { class: "pl-slot empty-slot" }));
    return r;
  };
  const cell = (pl) => {
    const st = pl.state === "ready" ? "st" : pl.state === "disabled" ? "st off" : pl.state === "invalid" ? "st none" : "st bad";
    return el("div", { class: `pl-slot ${pl.state}` },
      el("span", { class: st }),
      el("span", { class: "n", text: pl.name }),
      el("span", { class: "m", text: `${pl.host} · ${pl.version}` }),
      pl.problem ? el("span", { class: "why", text: pl.problem }) : null,
    );
  };
  const cells = p.plugins.map(cell);
  for (let i = 0; i < cells.length; i += 2) box.append(row(cells[i], cells[i + 1]));
  const d = p.doctor;
  $("#p-core").replaceChildren(el("b", { text: "核心" }), document.createTextNode(`${d.ready} ready · ${d.incompatible} incompatible · ${d.invalid} invalid · ${d.disabled} disabled`));
}

async function loadPlugins() {
  try {
    state.plugins = await api("/plugins");
  } catch { return; }
  renderPlugins(state.plugins);
  renderPluginList(state.plugins);
  const sel = $("#r-plugin");
  const cur = sel.value;
  sel.replaceChildren(el("option", { value: "" }, "全部插件"), ...state.plugins.plugins.map((p) => el("option", { value: p.name }, p.name)), el("option", { value: "scripts" }, clientCount ? `脚本 ${clientCount}` : "脚本"));
  sel.value = cur;
  await loadScripts();
}

function renderPluginList(p) {
  const box = $("#pl-list");
  box.replaceChildren();
  $("#pl-sub").textContent = `网关 ${p.gateway.version} · protocol ${p.gateway.protocol}`;
  if (!p.plugins.length) { box.append(el("div", { class: "empty" }, el("b", { text: "还没有插件" }), "每个插件一个目录，里面一份 tcn-plugin.json5。")); return; }
  const card = el("div", { class: "lines" });
  for (const pl of p.plugins) {
    const row = el("div", { class: `pl ${pl.state === "ready" ? "" : pl.state === "disabled" ? "off" : "bad"}` },
      el("span", { class: pl.state === "ready" ? "st" : pl.state === "disabled" ? "st off" : pl.state === "invalid" ? "st none" : "st bad" }),
      el("span", { class: "n" }, pl.name, el("div", { class: "m", style: "font-weight:400", text: `${pl.dir} · host ${pl.host} · ${pl.translate_mode}` })),
      el("span", { class: "m" }, `engine ${pl.engine} · protocol ${pl.protocol}`),
    );
    // 启停:清单坏了的没有开关
    if (pl.state !== "invalid") {
      const btn = el("button", { class: "sw", text: pl.enabled ? "停用" : "启用" }, );
      btn.addEventListener("click", async () => {
        btn.disabled = true;
        try { await api(`/plugins/${encodeURIComponent(pl.name)}`, { method: "PATCH", headers: { "content-type": "application/json" }, body: JSON.stringify({ enabled: !pl.enabled }) }); }
        catch (e) { alert(`改不了：${e.message}`); }
        await loadPlugins();
      });
      row.lastChild.append(btn);
    }
    card.append(row);
    if (pl.problem) card.append(el("div", { class: "why", text: pl.problem }));
  }
  box.append(card);
}

// ── 脚本(插件页下半):<配置目录>/middleware/*.middleware.js ──
// 译前 onRequest 改写原文或跳过这一段,译后 onResponse 改写译文;脚本出错不拦翻译(fail open),错误显示在行上。
// 行上的请求在飞时整行控件禁用(scBusy);失败时提示一句,行按网关里的原状态重画,开关就退回去了。
const HOOK = { onRequest: "译前", onResponse: "译后", load: "加载" };
const scBusy = new Set();   // 请求在飞的脚本名
let scEditing = null;       // { name, text, error }:正在编辑参数的脚本,重画时留着草稿
let clientCount = 0;        // 记录筛选里「脚本」的请求数,来自 /records 的 by_client
const SC_JSON = { method: "PATCH", headers: { "content-type": "application/json" } };
// 没导出钩子(加载失败的谈不上导出了什么,不算)
const scNoHooks = (s) => !(s.error && s.error.hook === "load") && !(s.hooks || []).length;

async function loadScripts() {
  try { state.scripts = await api("/scripts"); } catch { return; }
  renderScripts();
}

function renderScripts() {
  const d = state.scripts, list = d.scripts || [], errs = list.filter((s) => s.error).length;
  $("#sc-count").textContent = String(list.length);
  $("#sc-errors").hidden = !errs;
  $("#sc-errors").textContent = `${errs} 个出错`;
  $("#sc-help-dir").textContent = d.dir || "…";
  const box = $("#sc-list");
  box.replaceChildren();
  if (!list.length) {
    box.append(el("div", { class: "empty" }, el("b", { text: "还没有脚本。" }),
      d.dir ? ["把 ", el("code", { class: "mono", text: "*.middleware.js" }), " 放进 ", el("code", { class: "mono", text: d.dir }), ",保存后 1 秒内生效。"] : "网关没有配置脚本目录。"));
    return;
  }
  const card = el("div", { class: "lines" });
  for (const s of list) {
    card.append(scRow(s));
    // 行下的两行字:错误(加载 / 译前 / 译后 · 信息)、没导出钩子的提醒
    if (s.error) card.append(el("div", { class: "sc-why sc-err", text: `${HOOK[s.error.hook] || s.error.hook} · ${s.error.message}` }));
    if (scNoHooks(s)) card.append(el("div", { class: "sc-why why", text: "导出 onRequest 或 onResponse 才会生效" }));
    if (scEditing && scEditing.name === s.name) card.append(scEditor(s));
  }
  box.append(card);
  // 重画后光标回编辑器,但不要把页面滚走:focusing a fresh textarea scrolls it into view,把上面的脚本行推出视口
  if (scEditing) { const t = $("#sc-opts textarea"); if (t) { t.focus({ preventScroll: true }); t.setSelectionRange(t.value.length, t.value.length); } }
}

const pill = (text, cls = "") => el("span", { class: `pill ${cls}`, text });

function scRow(s) {
  const busy = scBusy.has(s.name), hooks = s.hooks || [];
  const inp = el("input", { type: "checkbox", role: "switch", "aria-label": `启用 ${s.name}`, disabled: busy || null });
  inp.checked = !!s.enabled;
  inp.addEventListener("change", () => scSend(s, `/scripts/${encodeURIComponent(s.name)}`, { ...SC_JSON, body: JSON.stringify({ enabled: inp.checked }) }, null, "改不了"));
  const btn = (text, fn) => {
    const b = el("button", { type: "button", class: "text", text, disabled: busy || null });
    b.addEventListener("click", fn);
    return b;
  };
  return el("div", { class: "pl sc", "data-name": s.name },
    el("span", { class: "n mono" }, s.name, el("div", { class: "m", text: s.file.split("/").pop() })),
    el("span", { class: "hooks" }, hooks.length ? hooks.map((h) => pill(HOOK[h] || h)) : scNoHooks(s) ? pill("无钩子", "warn") : null),
    !s.enabled ? pill("已停用") : s.error ? pill("出错", "err") : pill("已启用", "ok"),
    btn("参数", () => { scEditing = { name: s.name, text: JSON.stringify(s.options || {}, null, 2), error: "" }; renderScripts(); }),
    btn("重新加载", () => scSend(s, `/scripts/${encodeURIComponent(s.name)}/reload`, { method: "POST" }, null, "重新加载不了")),
    el("label", { class: "tgl", title: s.enabled ? "停用" : "启用" }, inp, el("i")),
  );
}

// 一个脚本行上的请求:在飞时整行禁用;失败 → 提示(fail 是「改不了」这类半句),行按原状态重画
async function scSend(s, path, opts, after, fail) {
  scBusy.add(s.name); renderScripts();
  let err = null;
  try { await api(path, opts); } catch (e) { err = e; }
  scBusy.delete(s.name);
  if (err) toast(`${fail}：${err.message}`, true);
  else if (after) after();
  await loadScripts();
}

// 参数编辑器:行下一块,JSON 对象;解析不了或不是对象就在编辑器里说,不发请求
function scEditor(s) {
  const busy = scBusy.has(s.name);
  const ta = el("textarea", { "aria-label": `${s.name} 的参数`, spellcheck: "false", disabled: busy || null });
  ta.value = scEditing.text;
  ta.addEventListener("input", () => { scEditing.text = ta.value; });
  ta.addEventListener("keydown", (e) => { if (e.key === "Escape") { scEditing = null; renderScripts(); } });
  const btn = (text, cls, fn) => {
    const b = el("button", { type: "button", class: cls, text, disabled: busy || null });
    b.addEventListener("click", fn);
    return b;
  };
  const save = () => {
    let v;
    // 草稿跟着 textarea 的 input 事件走,这里再读一次节点值:程序赋值 + dispatch 的检查路径也要能存下最新文字
    const draft = $("#sc-opts textarea")?.value ?? scEditing.text;
    scEditing.text = draft;
    try { v = JSON.parse(draft); } catch { v = null; }
    if (!v || typeof v !== "object" || Array.isArray(v)) { scEditing.error = "参数必须是 JSON 对象"; renderScripts(); return; }
    scSend(s, `/scripts/${encodeURIComponent(s.name)}`, { ...SC_JSON, body: JSON.stringify({ options: v }) }, () => { scEditing = null; }, "保存不了");
  };
  return el("div", { class: "sc-opts", id: "sc-opts" },
    ta,
    el("div", { class: "bad", role: "alert", text: scEditing.error }),
    el("div", { class: "bar" }, el("span", { text: "脚本里用 ctx.options 读到它。保存后立即生效。" }),
      btn("取消", "text", () => { scEditing = null; renderScripts(); }),
      btn("保存", "text primary", save)),
  );
}

$("#sc-help-btn").addEventListener("click", () => {
  const open = $("#sc-help").hidden;
  $("#sc-help").hidden = !open;
  $("#sc-help-btn").setAttribute("aria-expanded", String(open));
});

// 轻提示:和「网关不在」那条横幅同一副样子,固定在底部,2.4 秒后收起;横幅在时就站到它上面
let toastTimer;
function toast(msg, err) {
  const t = $("#toast");
  t.textContent = msg;
  t.className = `down toast${err ? " err" : ""}`;
  t.style.bottom = $("#down").hidden ? "" : "66px";
  t.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { t.hidden = true; }, 2400);
}

// ── 记录 ──────────────────────────────────────────
function recRow(r) {
  const kind = r.outcome ? r.outcome.kind : r.zh ? "ok" : "skip";
  const reason = r.outcome && r.outcome.reason;
  // 脚本请求(curl / SDK 直接调接口):插件那一格写「脚本」+ 库的名字;经过的脚本跟在状态后面
  return el("div", { class: "rec" + (kind === "miss" ? " f" : "") },
    el("span", { text: hms(r.ts) }),
    r.client ? el("span", { class: "cl", title: "脚本请求" }, pill("脚本"), el("i", { text: r.client })) : el("span", { text: r.plugin }),
    el("span", { class: "e", text: r.engine || "—" }),
    el("span", { class: "r", text: String(r.ms ?? "—") }),
    el("span", { class: "src", text: r.src || (r.src_head ? r.src_head + "…" : "—") }),
    el("span", { class: "zh", text: r.zh || (kind === "skip" ? `— 不需要译（${reason || ""}）` : kind === "miss" ? `— 没译出来（${reason || ""}）` : "—") }),
    el("span", { class: `st${kind === "miss" ? " miss" : kind === "skip" ? " skip" : ""}` }, kind, ...(r.scripts || []).map((n) => el("span", { class: "chip mono", text: `经 ${n}` }))),
  );
}

function recHead() {
  return el("div", { class: "rec head" },
    ...["时间", "插件", "引擎", "毫秒", "原文", "译文", "状态"].map((t) => el("span", { class: t === "毫秒" ? "r" : "", text: t })),
  );
}

async function loadRecords() {
  const q = $("#r-q").value.trim(), plugin = $("#r-plugin").value, limit = $("#r-limit").value;
  const box = $("#r-list");
  try {
    const data = q
      ? await api(`/records/search?q=${encodeURIComponent(q)}&limit=${limit}`)
      : await api(`/records?plugin=${encodeURIComponent(plugin)}&limit=${limit}&with_text=1`);
    const list = data.hits || data.records || [];
    if (data.unavailable) { box.replaceChildren(el("div", { class: "empty" }, el("b", { text: "记录不可用" }), data.unavailable)); return; }
    // 「脚本」那一项的请求数:by_client 是全量统计,不随筛选变
    if (Array.isArray(data.by_client)) {
      clientCount = data.by_client.reduce((n, c) => n + (c.requests || 0), 0);
      const o = $("#r-plugin option[value=scripts]");
      if (o) o.textContent = clientCount ? `脚本 ${clientCount}` : "脚本";
    }
    box.replaceChildren();
    if (!list.length) { box.append(el("div", { class: "empty" }, el("b", { text: q ? "没有匹配" : "还没有记录" }), q ? "换个关键词试试。" : "翻译一句之后这里会出现。")); return; }
    box.append(recHead(), ...list.map((r) => recRow(r)));
    $("#r-sub").textContent = q ? `${list.length} 条匹配` : `${data.total ?? list.length} 条`;
    state.last = list[0];
    renderLast(state.last);
  } catch (e) {
    box.replaceChildren(el("div", { class: "empty" }, el("b", { text: "读取失败" }), e.message));
  }
}
let rTimer;
$("#r-q").addEventListener("input", () => { clearTimeout(rTimer); rTimer = setTimeout(loadRecords, 250); });
$("#r-plugin").addEventListener("change", loadRecords);
$("#r-limit").addEventListener("change", loadRecords);

// ── 翻译:试译 + 引擎链 ────────────────────────────
async function tryTranslate(text) {
  $("#t-src").textContent = text;
  const zh = $("#t-zh");
  zh.textContent = "…"; zh.className = "zh empty";
  $("#t-meta").replaceChildren();
  try {
    const v = await api("/translate", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ plugin: "tcn-ui", text, rid: `ui-${Date.now() % 100000}` }) });
    if (v.zh) { zh.textContent = v.zh; zh.className = "zh"; }
    else { zh.textContent = v.skip ? `不需要译（${v.skip}）` : v.miss ? `没译出来（${v.miss}）` : "—"; }
    const meta = $("#t-meta");
    meta.append(el("span", {}, "engine ", el("b", { text: v.engine || "—" })), el("span", {}, el("b", { text: String(v.ms ?? 0) }), " ms"));
    if (v.cached) meta.append(el("span", { text: "cached" }));
    for (const a of v.attempts || []) meta.append(el("span", { class: "mono", text: `${a.engine} ${a.result} ${a.ms}ms` }));
    renderChain(v.attempts || []);
  } catch (e) {
    zh.textContent = `失败：${e.message}`;
  }
  await refreshAll(false);
}

function renderChain(attempts) {
  const box = $("#t-chain");
  box.replaceChildren();
  const c = state.config ? state.config.translator : null;
  const tiers = [
    ["自有模型", c && c.base_url ? `${c.model || "model"} @ ${c.base_url}` : "未配置", "openai"],
    ["回退模型", c && c.fallback.base_url ? `${c.fallback.model} @ ${c.fallback.base_url}` : "未配置", "fallback"],
    ["免登录", c && c.free ? "Edge → Google" : "已关闭", "free"],
  ];
  for (const [name, detail, key] of tiers) {
    const a = attempts.find((x) => x.engine === key);
    const st = a ? (a.result === "ok" ? "st" : "st bad") : "st off";
    const m = a ? `${a.result} · ${a.ms} ms` : detail;
    box.append(el("div", { class: `pl ${a && a.result !== "ok" ? "bad" : ""}` }, el("span", { class: st }), el("span", { class: "n", text: name }), el("span", { class: "m", text: m })));
  }
}
let tTimer;
$("#t-in").addEventListener("input", (e) => { clearTimeout(tTimer); tTimer = setTimeout(() => tryTranslate(e.target.value.trim() || DEFAULT_SAMPLE), 350); });
const DEFAULT_SAMPLE = "The build finished without errors, and all three checks passed.";

// ── 设置:按 registry 自动长出来 ───────────────────
async function loadConfig() {
  try {
    const d = await api("/config");
    state.config = d.config; state.registry = d.registry;
  } catch (e) {
    $("#g-body").replaceChildren(el("div", { class: "empty" }, el("b", { text: "读不到配置" }), e.message));
    return;
  }
  renderSettings();
  renderChain([]);
}

function renderSettings() {
  const navBox = $("#g-nav"), body = $("#g-body");
  navBox.replaceChildren(); body.replaceChildren();
  const groups = state.registry.groups;
  const byGroup = {};
  for (const e of state.registry.entries) (byGroup[e.group] ||= []).push(e);
  let first = true;
  for (const [gid, glabel] of groups) {
    const a = el("a", { text: glabel, class: first ? "on" : "" });
    a.addEventListener("click", () => { $$(".gnav a").forEach((x) => x.classList.remove("on")); a.classList.add("on"); $$("section.group", body).forEach((s) => s.classList.toggle("on", s.dataset.label === glabel)); });
    navBox.append(a);
    const sec = el("section", { class: `group ${first ? "on" : ""}`, "data-g": gid, "data-label": glabel });
    // 翻译引擎:字段前面放本地网关的检测(Ollama / magpie),点一下填地址和密钥,模型在下面的下拉里选
    if (gid === "translator") sec.append(localGatewayPicker());
    for (const entry of byGroup[gid] || []) sec.append(field(entry));
    body.append(sec);
    first = false;
  }
  // 注册表之外的两样:MCP 服务(地址 + 各客户端的接法)和开机启动
  navBox.append(groupNav("MCP 与应用"));
  body.append(mcpAndAppSection());
  renderAppSection();
}

// 分组导航里的一项;点了只显示它那一组
function groupNav(label) {
  const a = el("a", { text: label });
  a.addEventListener("click", () => { $$(".gnav a").forEach((x) => x.classList.remove("on")); a.classList.add("on"); $$("section.group", $("#g-body")).forEach((s) => s.classList.toggle("on", s.dataset.label === label)); });
  return a;
}

// ── 本地网关(设置 › 翻译引擎) ──────────────────────

let gwBusy = false;
function localGatewayPicker() {
  const box = el("div", { class: "field" },
    el("div", { class: "t" }, el("label", { text: "本地网关" }),
      el("small", { text: "自动检测本机的 Ollama 和 magpie。点「自有」或「回退」把地址(和密钥)填进那一档,模型从下面的下拉框里选。" })),
    el("div", { class: "c gw-chips", id: "gw-chips" }, el("span", { class: "models-note", text: "检测中…" })),
  );
  void discoverGateways();
  return box;
}

async function discoverGateways() {
  let found;
  try { found = (await api("/engines/discover")).local || []; }
  catch (e) {
    // 调用它的时候这块还没挂到页面上,所以要等请求回来再找
    $("#gw-chips")?.replaceChildren(el("span", { class: "models-note", text: `检测失败:${e.message}` }));
    return;
  }
  const box = $("#gw-chips");
  if (!box) return; // 用户已经离开设置页
  box.replaceChildren(...found.map((g) => {
    const chip = el("span", { class: `chip ${g.up ? "" : "off"}`, title: g.up ? `${g.base_url} · ${g.models.length} 个模型 · ${g.ms} ms` : `${g.base_url} · 没在运行` },
      el("i", { class: g.up ? "st" : "st off" }),
      el("b", { text: g.name }),
      g.up ? el("em", { text: `${g.models.length} 个模型` }) : el("em", { text: "没检测到" }));
    // 填进哪一档:自有模型 / 回退模型。地址、密钥(要的话)、第一个模型一起写,写完就能用;模型再从下拉里换
    for (const [tier, label] of [["translator", "自有"], ["fallback", "回退"]]) {
      const b = el("button", { type: "button", class: "sc-link", text: label, title: `把 ${g.name} 设为${label === "自有" ? "自有模型" : "回退模型"}`, disabled: !g.up || gwBusy });
      b.addEventListener("click", () => applyGateway(g, tier));
      chip.append(b);
    }
    return chip;
  }));
}

async function applyGateway(g, tier) {
  const prefix = tier === "fallback" ? "translator.fallback" : "translator";
  gwBusy = true;
  try {
    const d = await api("/config", { method: "PATCH", headers: { "content-type": "application/json" },
      body: JSON.stringify({ set: { [`${prefix}.base_url`]: g.base_url, [`${prefix}.api_key`]: g.api_key ?? "", [`${prefix}.model`]: g.models[0] ?? "" } }) });
    state.config = d.config;
    flash(`已把 ${g.name} 填进${tier === "fallback" ? "回退模型" : "自有模型"},模型可以在下面换`);
  } catch (e) { flash(`没填上:${e.message}`, true); }
  gwBusy = false;
  modelCache.delete(tier === "fallback" ? "fallback" : "translator");
  renderSettings();
  await refreshAll(false);
}

// ── 模型下拉:填了本机网关的地址,就从它的 /models 拉模型名 ──────────

const isLocalUrl = (url) => { try { const h = new URL(url).hostname.replace(/^\[|\]$/g, ""); return h === "localhost" || h === "::1" || /^127\./.test(h); } catch { return false; } };

/** `tier` → { base_url, models }。地址变了就重新拉;没变用缓存(设置页每 5 秒会重画)。 */
const modelCache = new Map();

/** 给「模型名」这个输入框加下拉和刷新按钮。只认本机地址:远程的 API 自己填模型名。 */
function enhanceModelField(node, tier) {
  const c = node.querySelector(".c");
  const inp = c.querySelector("input");
  const listId = `dl-models-${tier}`;
  inp.setAttribute("list", listId);
  const dl = el("datalist", { id: listId });
  const note = el("span", { class: "models-note" });
  const btn = el("button", { type: "button", class: "sc-link", text: "↻ 拉模型", title: "从这一档的网关地址拉模型列表(只认本机地址)" });
  btn.addEventListener("click", () => { modelCache.delete(tier); void loadModels(tier, c, dl, note, btn); });
  c.append(dl, note, btn);
  void loadModels(tier, c, dl, note, btn);
}

function tierBaseUrl(tier) {
  const t = state.config?.translator || {};
  return String(tier === "fallback" ? t.fallback?.base_url : t.base_url ?? "").trim();
}

async function loadModels(tier, c, dl, note, btn) {
  const url = tierBaseUrl(tier);
  const render = (r) => {
    if (!c.isConnected) return;
    dl.replaceChildren(...(r.models || []).map((m) => el("option", { value: m })));
    note.textContent = r.error === "not_running" ? "网关没在运行" : r.error === "needs_key" ? "要先填密钥" : r.error === "no_models" ? "网关没给出模型" : r.error && r.error !== "not_local" ? String(r.error) : `${(r.models || []).length} 个模型`;
    note.title = r.error === "not_local" ? "只认本机地址;远程的 API 直接填模型名" : "";
  };
  if (!url) { render({ models: [] }); note.textContent = ""; return; }
  // 和网关同一规则:只拉本机地址,远程的 API 自己填模型名
  if (!isLocalUrl(url)) { render({ models: [], error: "not_local" }); return; }
  const hit = modelCache.get(tier);
  if (hit && hit.url === url) { render(hit); return; }
  btn.disabled = true;
  try {
    const r = await api(`/engines/models?url=${encodeURIComponent(url)}&key=${tier}`);
    if (!c.isConnected) return;
    modelCache.set(tier, { url, models: r.models, error: r.error });
    render(r);
  } catch (e) {
    render({ models: [], error: e.message });
  }
  btn.disabled = false;
}

// ── MCP 与应用(注册表之外的分区) ──────────────────

function mcpAndAppSection() {
  const sec = el("section", { class: "group", "data-label": "MCP 与应用" });
  // 开机启动
  const launch = el("input", { type: "checkbox", "aria-label": "开机启动", disabled: true });
  launch.id = "app-launch";
  launch.addEventListener("change", () => setLaunchAtLogin(launch.checked));
  sec.append(el("div", { class: "field" },
    el("div", { class: "t" }, el("label", { text: "开机启动" }), el("small", { id: "app-hint", text: "" })),
    el("div", { class: "c" }, el("label", { class: "tgl", title: "登录时自动启动 tcn.app" }, launch, el("i"))),
  ));
  // MCP:地址 + 各客户端一行接法,agent 用它管配置
  const m = state.status?.mcp || {};
  const url = m.url || "";
  const exe = String(m.stdio || "").replace(/ mcp$/, "");
  const rows = [
    ["pi", `pi mcp add tcn --url ${url}`],
    ["Claude Code", `claude mcp add --transport http tcn ${url}`],
    ["omp", `o2ctl mcp mount tcn --url ${url}`],
    ["Cursor 等", `{"mcpServers":{"tcn":{"type":"http","url":"${url}"}}}`],
    ["只会起子进程的", `{"mcpServers":{"tcn":{"command":"${exe}","args":["mcp"]}}}`],
  ];
  sec.append(el("div", { class: "field stack" },
    el("div", { class: "t" }, el("label", { text: "MCP 服务" }),
      el("small", { id: "mcp-status", text: m.tools ? `运行中 · ${m.tools} 个工具` : "读取中…" }),
      el("code", { text: "让 agent 直接管配置:看状态、读写配置、开关插件和脚本、试译。挑你用的客户端,复制那一行。" })),
    el("div", { class: "c mcp-rows", id: "mcp-rows" },
      el("div", { class: "mcp-row" }, el("span", { text: "地址" }), el("code", { class: "mono", text: url }),
        copyButton(url)),
      ...rows.map(([who, cmd]) => el("div", { class: "mcp-row" }, el("span", { text: who }), el("code", { class: "mono", text: cmd, title: cmd }), copyButton(cmd))),
    ),
  ));
  return sec;
}

function copyButton(text) {
  const b = el("button", { type: "button", class: "sc-link", text: "复制", title: "复制这一行" });
  b.addEventListener("click", async () => {
    try { await navigator.clipboard.writeText(text); flash("已复制"); }
    catch { flash("复制失败:手动选中复制", true); }
  });
  return b;
}

let appBusy = false;
/** 开机启动开关的状态来自 /status 的 app:受管(app 带的网关)才能改。 */
function renderAppSection() {
  const box = $("#app-launch");
  if (!box || appBusy) return;
  const app = state.status?.app || { managed: false, launchAtLogin: null };
  box.disabled = !app.managed || app.supported === false;
  box.checked = app.launchAtLogin === true;
  $("#app-hint").textContent = !app.managed
    ? "这个网关不是 tcn.app 带起来的。打开 tcn.app 后可以在这里设;菜单栏图标里也有同一个开关。"
    : app.supported === false ? "这台机器的系统版本不支持登录项。" : "登录时自动启动 tcn.app(只在菜单栏出图标,不出窗口)。";
}

async function setLaunchAtLogin(want) {
  appBusy = true;
  $("#app-launch").disabled = true;
  try {
    await api("/app", { method: "PATCH", headers: { "content-type": "application/json" }, body: JSON.stringify({ launchAtLogin: want }) });
    // 202 只是排上了:app 在心跳里应用,最多等 8 秒看状态翻过来
    let ok = false;
    for (let i = 0; i < 40 && !ok; i++) {
      await new Promise((r) => setTimeout(r, 200));
      const st = await api("/status");
      ok = st.app?.launchAtLogin === want;
    }
    flash(ok ? (want ? "开机启动已开" : "开机启动已关") : "还没生效,稍后刷新看看", !ok);
  } catch (e) { flash(`没改成:${e.message}`, true); }
  appBusy = false;
  await loadStatus();
  renderAppSection();
}

function field(entry) {
  const cur = at(state.config, entry.pointer);
  const c = el("div", { class: "c" });
  const set = async (value) => {
    try {
      const d = await api("/config", { method: "PATCH", headers: { "content-type": "application/json" }, body: JSON.stringify({ set: { [entry.key]: value } }) });
      state.config = d.config;
      flash("已保存");
      await refreshAll(false);
      return true;
    } catch (e) { flash(`没保存：${e.message}`, true); return false; }
  };
  const k = entry.kind;
  if (entry.control === "toggle") {
    const inp = el("input", { type: "checkbox", "aria-label": entry.label });
    inp.checked = !!cur;
    inp.addEventListener("change", () => set(inp.checked));
    c.append(el("label", { class: "tgl", title: entry.help }, inp, el("i")));
  } else if (entry.control === "select") {
    const sel = el("select", { "aria-label": entry.label });
    for (const o of k.options) sel.append(el("option", { value: o.value }, o.label));
    sel.value = cur;
    sel.addEventListener("change", () => set(sel.value));
    c.append(sel);
  } else if (entry.control === "number") {
    const num = el("input", { type: "number", "aria-label": entry.label, min: k.min, max: k.max, step: k.step });
    num.value = cur;
    num.addEventListener("change", () => { const v = Number(num.value); if (v >= k.min && v <= k.max) set(v); else flash(`超出范围 ${k.min}–${k.max}`, true); });
    c.append(num);
  } else if (entry.control === "list") {
    // 字符串列表:逗号分隔的输入框,整体编辑。网关负责去空白、去重。
    const inp = el("input", { type: "text", "aria-label": entry.label, autocomplete: "off" });
    inp.value = Array.isArray(cur) ? cur.join(", ") : "";
    inp.addEventListener("change", () => { if (inp.value !== (Array.isArray(cur) ? cur.join(", ") : "")) set(inp.value); });
    c.append(inp);
  } else {
    const isSecret = entry.secret;
    const inp = el("input", { type: isSecret ? "password" : "text", "aria-label": entry.label, autocomplete: "off" });
    // 密钥显示 ***:留空不动,填了才替换
    inp.value = isSecret ? "" : cur ?? "";
    inp.placeholder = isSecret ? (cur ? "已设置（填新的才替换）" : "未设置") : "";
    inp.addEventListener("change", () => { if (inp.value !== (cur ?? "")) set(inp.value); });
    c.append(inp);
  }
  const node = el("div", { class: "field" },
    el("div", { class: "t" }, el("label", { text: entry.label }), el("small", { text: entry.help }), el("code", { text: entry.key })),
    c,
  );
  // 模型名:填了本机网关的地址就能下拉选
  if (entry.key === "translator.model") enhanceModelField(node, "translator");
  if (entry.key === "translator.fallback.model") enhanceModelField(node, "fallback");
  return node;
}

let sTimer;
function flash(msg, err) {
  const m = $("#save-msg");
  m.textContent = msg; m.className = `save mono on ${err ? "err" : ""}`;
  clearTimeout(sTimer);
  sTimer = setTimeout(() => m.classList.remove("on"), 1800);
}

// ── 刷新 ──────────────────────────────────────────
async function refreshAll(full) {
  await loadStatus();
  if (full) { await loadPlugins(); if (state.view === "records") await loadRecords(); }
  // 插件页每 5 秒看一眼脚本目录,新放进去的文件自己出现;正在编辑参数或有请求在飞时不重画
  else if (state.view === "plugins" && !scEditing && !scBusy.size) await loadScripts();
}

// 启动:先拉状态和配置,再试译一句
(async () => {
  await refreshAll(true);
  await loadConfig();
  await tryTranslate(DEFAULT_SAMPLE);
  setInterval(() => refreshAll(false), 5000);
})();
