/* Bilingual-Sidecar 管理界面 — 数据层。全部数据来自网关的 /status /config /translate /search /cache,没有假数据。 */
(function () {
  "use strict";
  const $ = (s, r) => (r || document).querySelector(s);
  const $$ = (s, r) => [...(r || document).querySelectorAll(s)];
  const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
  const ago = (s) => (s < 60 ? `${Math.max(0, Math.round(s))} 秒前` : s < 3600 ? `${Math.round(s / 60)} 分钟前` : s < 86400 ? `${Math.round(s / 3600)} 小时前` : `${Math.round(s / 86400)} 天前`);
  const api = async (path, opt) => {
    const r = await fetch(path, opt);
    const j = await r.json().catch(() => ({}));
    if (!r.ok) throw new Error(j.error || `http ${r.status}`);
    return j;
  };

  /* ---------- 配置项说明(与 config.yaml 里的注释同义;改设置时同步) ---------- */
  const FIELDS = [
    { key: "mode", title: "显示模式", desc: "原文下面跟译文,还是只看译文。", type: "seg", options: [["bilingual", "双语对照"], ["zh_only", "仅看译文"], ["off", "关闭"]] },
    { key: "style", title: "译文样式", desc: "卡片的观感。紧凑最省空间。", type: "seg", options: [["card", "卡片"], ["inline", "紧贴"], ["compact", "单行"]] },
    { key: "translate_code", title: "代码块里的注释", desc: "开了只译代码块里独立的注释行,代码本身逐字不动。", type: "toggle" },
    { key: "translate_thinking", title: "思考过程", desc: "模型的推理内容也翻译。", type: "toggle" },
    { key: "max_chars", title: "单条上限", desc: "超出截断并加省略号。", type: "number", min: 50, max: 20000, step: 50 },
    { key: "dsh_form", title: "DeepSeek Harness 的形态", desc: "它只能追加、不能内联:回合尾部一块卡,或每条回复一个「译」按钮。", type: "seg", options: [["card", "卡片"], ["button", "按钮"], ["both", "都要"], ["off", "关闭"]] },
  ];

  const state = { status: null, cfg: null, etag: "" };

  /* ---------- 视图切换 ---------- */
  $$("#nav button").forEach((b) => b.addEventListener("click", () => show(b.dataset.view)));
  function show(name) {
    $$("#nav button").forEach((b) => b.classList.toggle("active", b.dataset.view === name));
    $$(".view").forEach((v) => v.classList.toggle("active", v.id === "view-" + name));
    if (name === "search") $("#q").focus();
    history.replaceState(null, "", "#" + name);
  }

  /* ---------- 概览 ---------- */
  async function loadStatus() {
    try {
      state.status = await api("/status");
    } catch (e) {
      $("#gw-dot").className = "dot off";
      $("#gw-text").textContent = "网关没有响应";
      $("#banner").innerHTML = `<div class="err-banner">连不上翻译网关。在仓库目录运行 <code>./start.sh</code>,再刷新这个页面。</div>`;
      return;
    }
    $("#banner").innerHTML = "";
    $("#gw-dot").className = "dot on";
    $("#gw-text").textContent = "网关在线";
    $("#ver").textContent = `v${state.status.version} · 在线`;
    renderHosts(state.status.hosts);
    $("#k-cache").textContent = state.status.cache_entries.toLocaleString();
    $("#nav-cache").textContent = state.status.cache_entries ? String(state.status.cache_entries) : "";
  }

  const KIND = { install: "插件", cdp: "页面注入" };
  function renderHosts(hosts) {
    const done = hosts.filter((h) => h.installed === true).length;
    const unknown = hosts.filter((h) => h.installed === null).length;
    const todo = hosts.filter((h) => h.installed === false);
    $("#nav-todo").textContent = todo.length ? String(todo.length) : "";
    $("#hosts-sum").textContent = `${done} / ${hosts.length} 可用${unknown ? ` · ${unknown} 个未在本机检测到` : ""}`;
    $("#hosts").innerHTML = hosts.map((h) => {
      const pill = h.installed === true ? `<span class="pill ok">可用</span>` : h.installed === false ? `<span class="pill ${h.kind === "cdp" ? "warn" : "no"}">${h.kind === "cdp" ? "未带调试端口" : "未安装"}</span>` : `<span class="pill na">未检测到</span>`;
      return `<tr><td class="name ${h.installed === true ? "done" : ""}">${esc(h.label)}</td><td style="color:var(--muted)">${KIND[h.kind] || h.kind}</td><td>${pill}</td><td class="r">${h.installed === true ? "" : `<button class="btn sm copy" data-cmd="${esc(h.hint)}">复制安装命令</button>`}</td></tr>`;
    }).join("");
    // 开始引导条:只列还没装好的,全部装好就整条消失(方向表:shown until setup is done)
    const start = todo.slice(0, 4);
    $("#start-wrap").innerHTML = start.length ? `<section class="block" style="margin-top:0"><header><h2>开始使用</h2><span class="quiet">每个助手装一次</span></header>
      <div class="card start">${start.map((h) => `<a href="#" class="copy" data-cmd="${esc(h.hint)}"><span class="arrow">→</span><div class="t">${esc(h.label)}</div><div class="d">${h.kind === "cdp" ? "带调试端口启动,译文自动注入页面" : "装上译文插件"}</div></a>`).join("")}</div></section>` : "";
    $$(".copy").forEach((b) => b.addEventListener("click", (ev) => { ev.preventDefault(); copyCmd(b); }));
  }
  async function copyCmd(btn) {
    const cmd = btn.dataset.cmd;
    try { await navigator.clipboard.writeText(cmd); } catch { prompt("复制:", cmd); return; }
    const old = btn.textContent;
    btn.textContent = "已复制";
    setTimeout(() => { btn.textContent = old; }, 1200); // 提示只在复制后临时出现:常驻的隐藏文本会被读屏器和复制粘贴读到
  }

  let testTimer = null;
  $("#btn-test").addEventListener("click", runTest);
  async function runTest() {
    const text = "The build finished without errors, and all three checks passed.";
    const out = $("#test-out");
    out.style.display = "block";
    out.innerHTML = `<div class="preview" style="border:0"><div class="src">${esc(text)}</div><div class="zh pend">翻译中…</div></div>`;
    const t0 = performance.now();
    try {
      const r = await api("/translate", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ text, rid: "ui-test" }) });
      const ms = Math.round(performance.now() - t0);
      $("#k-ms").innerHTML = `${ms}<span class="u">ms</span>`;
      $("#k-src").textContent = r.cached ? "缓存" : "免登录翻译";
      out.innerHTML = `<div class="preview" style="border:0"><div class="src">${esc(text)}</div><div class="zh">${esc(r.zh)}${r.cached ? ' <span style="color:var(--muted)">(缓存)</span>' : ""}</div></div>`;
    } catch (e) {
      $("#k-ms").innerHTML = "–";
      out.innerHTML = `<div class="preview" style="border:0"><div class="src">${esc(text)}</div><div class="zh err">翻译失败:${esc(e.message)}</div></div>`;
    }
  }

  /* ---------- 显示 ---------- */
  async function loadConfig() {
    const headers = state.etag ? { "If-None-Match": state.etag } : {};
    const r = await fetch("/config", { headers });
    if (r.status === 304 && state.cfg) return state.cfg;
    if (!r.ok) throw new Error("http " + r.status);
    state.etag = r.headers.get("ETag") || "";
    state.cfg = await r.json();
    return state.cfg;
  }

  function renderSettings() {
    const d = state.cfg.display;
    $("#settings").innerHTML = FIELDS.map((f) => {
      const v = d[f.key];
      let ctl = "";
      if (f.type === "seg") {
        ctl = `<div class="seg" role="group" data-key="${f.key}">${f.options.map(([val, lab]) => `<button aria-pressed="${String(v) === val}" data-val="${val}">${lab}</button>`).join("")}</div>`;
      } else if (f.type === "toggle") {
        ctl = `<div class="field"><div><div class="k">${v ? "已开启" : "已关闭"}</div></div><button class="tog" role="switch" aria-checked="${!!v}" data-key="${f.key}"></button></div>`;
      } else {
        ctl = `<div class="field"><div><div class="h">字符</div></div><input type="number" data-key="${f.key}" value="${v}" min="${f.min}" max="${f.max}" step="${f.step}"></div>`;
      }
      return `<div class="set-row"><div class="lbl"><h3>${f.title}</h3><p>${f.desc}</p></div><div class="panel">${ctl}</div></div>`;
    }).join("");
    $$("#settings .seg").forEach((g) => g.addEventListener("click", (ev) => {
      const b = ev.target.closest("button[data-val]");
      if (!b) return;
      $$("button", g).forEach((x) => x.setAttribute("aria-pressed", String(x === b)));
      save({ [g.dataset.key]: b.dataset.val });
    }));
    $$("#settings .tog").forEach((t) => t.addEventListener("click", () => {
      const on = t.getAttribute("aria-checked") !== "true";
      t.setAttribute("aria-checked", String(on));
      const k = $(".k", t.parentElement);
      if (k) k.textContent = on ? "已开启" : "已关闭";
      save({ [t.dataset.key]: on });
    }));
    $$("#settings input[type=number]").forEach((i) => i.addEventListener("change", () => save({ [i.dataset.key]: Number(i.value) })));
  }

  let saveTimer = null;
  async function save(patch) {
    // 改动即保存:界面是本机单人用,没有"忘了点保存"的必要;失败时在标题旁提示
    $("#save-msg")?.remove();
    try {
      await api("/config", { method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ display: patch }) });
      Object.assign(state.cfg.display, patch);
      const m = document.createElement("span");
      m.id = "save-msg"; m.className = "quiet"; m.style.marginLeft = "12px"; m.textContent = "已保存";
      $("#view-display .title").appendChild(m);
      setTimeout(() => m.remove(), 1500);
      renderPreview();
    } catch (e) {
      const m = document.createElement("span");
      m.id = "save-msg"; m.className = "quiet"; m.style.marginLeft = "12px"; m.style.color = "var(--negative)"; m.textContent = "保存失败:" + e.message;
      $("#view-display .title").appendChild(m);
    }
  }

  let previewTimer = null;
  $("#try-text").addEventListener("input", () => { clearTimeout(previewTimer); previewTimer = setTimeout(renderPreview, 500); });
  async function renderPreview() {
    const d = state.cfg.display;
    const p = $("#preview");
    p.dataset.style = d.style;
    p.classList.toggle("hide-src", d.mode === "zh_only");
    p.classList.toggle("hide-zh", d.mode === "off");
    const paras = $("#try-text").value.split(/\n\s*\n/).map((s) => s.trim()).filter(Boolean);
    p.innerHTML = paras.map((t, i) => `<div class="src">${esc(t)}</div><div class="zh pend" data-i="${i}">…</div>`).join("");
    if (d.mode === "off") return;
    try {
      const r = await api("/translate/batch", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ texts: paras, rids: paras.map((_, i) => "ui-preview." + (i + 1)) }) });
      $$(".zh", p).forEach((el, i) => {
        const z = r.items[i] && r.items[i].zh;
        el.className = "zh" + (z ? "" : " pend");
        el.textContent = z || "（按当前规则不译）";
      });
    } catch (e) {
      $$(".zh", p).forEach((el) => { el.className = "zh err"; el.textContent = "预览失败:" + e.message; });
    }
  }

  /* ---------- 检索 ---------- */
  let searchTimer = null;
  $("#q").addEventListener("input", () => { clearTimeout(searchTimer); searchTimer = setTimeout(runSearch, 250); });
  $("#btn-search").addEventListener("click", runSearch);
  $("#q").addEventListener("keydown", (e) => { if (e.key === "Enter") runSearch(); });
  async function runSearch() {
    const q = $("#q").value.trim();
    const box = $("#hits");
    if (!q) { box.innerHTML = `<div class="empty">输入关键词开始搜索</div>`; return; }
    try {
      const r = await api(`/search?q=${encodeURIComponent(q)}&n=40`);
      box.innerHTML = r.total ? r.items.map((it) => `<div class="hit"><div class="src">${esc(it.src)}</div><div class="zh">${esc(it.zh)}</div><div class="meta"><span>${ago(it.age_s)}</span></div></div>`).join("") : `<div class="empty">没有找到「${esc(q)}」</div>`;
    } catch (e) {
      box.innerHTML = `<div class="empty">搜索失败:${esc(e.message)}</div>`;
    }
  }

  /* ---------- 启动 ---------- */
  (async () => {
    const initial = (location.hash || "#overview").slice(1);
    if (["display", "search"].includes(initial)) show(initial);
    await loadStatus();
    try { await loadConfig(); renderSettings(); renderPreview(); } catch (e) { /* 网关不在:横幅已经说明了 */ }
    if (!state.status) $("#hits").innerHTML = `<div class="empty">网关不在线</div>`;
    setInterval(loadStatus, 10000);
  })();
})();
