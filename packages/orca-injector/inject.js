(function () {
  'use strict';

  // 幂等:已注入且非强制重注入(热重载 / 心跳丢失)时直接返回,避免重复 observer 与卡片
  if (window.__BSC__ && window.__BSC__.v && !window.__BSC_REINJECT__) return;

  // DOM 锚点按宿主切换:daemon 在注入前导里下发 __BSCFG__.host(网关配置 inject.hosts[].name),
  // 拿不到(手动在控制台粘贴执行)或名字不认识时按 orca。
  // 白名单容器而非泛化 p/li:避免翻到用户输入、侧栏等不该翻的节点;嵌套时外层优先去重(pickText)。
  const COMMON_SKIP = ['.bilingual-zh', '.bsc-bar', 'script', 'style', '[contenteditable]', 'textarea', 'input', 'pre', 'code', 'kbd', 'samp'];
  const HOSTS = {
    // Orca 真实 DOM 锚点(2026-12-18 从 app.asar 1.4.312 renderer bundle 挖出):
    // 消息容器 [data-native-chat-message-id],正文容器 .markdown,推理块 class 含 group/reasoning;
    // 代码块 [data-native-chat-code-content],输入区 [data-native-chat-composer-scope] / -tray-stack。
    // 块级而非 .markdown 整块当 target:汉字门是逐 target 的,整块会把中英混排消息一刀切跳过。
    orca: {
      target: [
        '[data-native-chat-message-id] p',
        '[data-native-chat-message-id] li',
        '[data-native-chat-message-id] summary',
        '[class*="group/reasoning"]',
      ],
      skip: [...COMMON_SKIP, '[data-native-chat-code-content]', '[data-native-chat-composer-scope]', '[data-native-chat-composer-tray-stack]'],
    },
    // WorkBuddy 5.13.2 —— 未在真实页面核实:类名是从 app.asar 里读出来的静态证据,没在跑着的页面上验证过。
    // 类名是 CSS Module 哈希(_<键>_<模块哈希>_<序号>,升版本就变),所以按片段匹配:
    //   外层容器 className = `${assistantMessage} cb-assistant-message`(_assistantMessage_ttf8p_178),
    //   骨架屏 _skeletonAssistantMessage_1rwwx_44(大写 A);真实的用户消息是小写 _userMessage_ttf8p_137 /
    //   _userMessageBubble_h5v4w_8,输入区 wb-home-composer。
    // 与真实 DOM 不符时的表现是「右下角工具条在,但没有译文卡」:在 WorkBuddy 的 DevTools 里查消息容器的 class,再改这张表。
    // target 是整条消息的外层容器:正文 / 思考 / 工具调用作为一个整体送译,译文卡插在整条回答后面
    // (嵌套的 assistantMessageContent 不重复翻)。核实后应收窄到正文块(_assistantTextContent_*)。
    workbuddy: {
      target: ['[class*="AssistantMessage"]', '[class*="assistantMessage"]'],
      skip: [...COMMON_SKIP, '[class*="UserMessage"]', '[class*="userMessage"]', '[class*="UserBubble"]', '[class*="Composer"]', '[class*="composer"]'],
    },
  };
  const TRANSLATE_DELAY_MS = 1000; // 元素文本停止变化这么久后才翻译:流式输出期间不白发请求
  const RESCAN_DELAY_MS = 300; // click / toggle 后的全量补扫防抖
  const MODES = ["bi", "zh", "off"];
  // 工具条:「自动」= 跟随网关配置 display.mode;其余是手选(存 localStorage,手选优先于配置)
  const BAR = [["auto", "自动"], ["bi", "双语对照"], ["zh", "仅看译文"], ["off", "已关闭"]];
  const CONFIG_MODE = { bilingual: "bi", zh_only: "zh", off: "off" }; // 网关 display.mode → 本页面的模式

  const STYLE = `
.bilingual-zh {
  margin: 6px 0; padding: 6px 12px;
  border-left: 3px solid #8b5cf6; border-radius: 4px;
  background: #f3f4f6; color: #374151;
  font-size: 14px; line-height: 1.6;
  white-space: pre-wrap; word-break: break-word;
}
/* inline:紧贴原文,无边框无底色 */
[data-bsc-style="inline"] .bilingual-zh { border-left: 0; background: transparent; padding: 2px 0 0; }
/* compact:单行,超出省略,最省空间 */
[data-bsc-style="compact"] .bilingual-zh {
  white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
  padding: 2px 8px; font-size: 13px; opacity: 0.92;
}
@media (prefers-color-scheme: dark) {
  .bilingual-zh { background: #1f2937; color: #e5e7eb; }
}
.bsc-hidden-zh-src { display: none !important; }
.bsc-mode-off .bilingual-zh { display: none; }
.bsc-card-tools { float: right; margin-left: 8px; display: inline-flex; gap: 2px; opacity: 0.55; }
.bilingual-zh:hover .bsc-card-tools { opacity: 1; }
.bsc-card-tools button {
  border: 0; background: transparent; padding: 0 5px; cursor: pointer;
  font: 11px/1.6 -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; color: inherit;
  border-radius: 3px;
}
.bsc-card-tools button:hover { background: rgba(139, 92, 246, 0.18); }
/* 「跳到原文」时原文元素短暂高亮 */
.bsc-flash { animation: bsc-flash 1.2s ease-out; }
@keyframes bsc-flash { 0% { background-color: rgba(139, 92, 246, 0.35); outline: 2px solid #8b5cf6; } 100% { background-color: transparent; outline: 0; } }
[data-bsc-style="compact"] .bsc-card-tools { display: none; }
.bsc-bar {
  position: fixed; right: 16px; bottom: 16px; z-index: 2147483647;
  display: flex; gap: 4px; padding: 6px;
  background: rgba(17, 24, 39, 0.7); border-radius: 8px;
  font: 12px/1.4 -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
}
.bsc-bar button {
  padding: 4px 10px; border: 0; border-radius: 5px;
  background: transparent; color: #d1d5db; cursor: pointer;
}
.bsc-bar button:hover { background: rgba(255, 255, 255, 0.12); }
.bsc-bar button.active { background: #8b5cf6; color: #fff; }
`;

  // daemon 没给配置时(比如手动在控制台粘贴执行)回退到默认网关地址与默认策略
  const fg = window.__BSCFG__ || { translateUrl: "http://127.0.0.1:18080/translate", policy: {} };
  const host = Object.hasOwn(HOSTS, fg.host) ? fg.host : "orca";
  const TARGET_SEL = HOSTS[host].target.join(', ');
  const SKIP_SEL = HOSTS[host].skip.join(', ');
  // 翻译策略由网关 /config 下发(daemon 经 __BSCFG__ 带进来):判定规则只在内核定义一次。
  // 这里按 DOM 元素送译,所以用元素级阈值 element_min_chars(按钮 / 标签 / 面包屑也是短文本)
  const P = (fg.policy && typeof fg.policy === "object") ? fg.policy : {};
  const MIN_LEN = Number(P.element_min_chars) || 12;
  const MIN_WORDS = Number(P.min_words) || 2;
  const HAN_RE = new RegExp(`[\\u4e00-\\u9fff]{${Number(P.han_run) || 4},}`);
  const WORDS_RE = new RegExp(`[A-Za-z]{${Number(P.word_run) || 3},}`, "g");
  // 显示效果(网关 /config 下发):样式 / 单条上限 / 初始模式。手选过的模式优先于配置(用户点过「已关闭」,重启后不该被配置改回)
  const D = (fg.display && typeof fg.display === "object") ? fg.display : {};
  const STYLE_NAME = ["card", "inline", "compact"].includes(D.style) ? D.style : "card";
  const MAX_CHARS = Number(D.max_chars) > 0 ? Number(D.max_chars) : 2000;
  // 快速跳转:links.providers 含 "jump" 时卡片上显示「原文 / 复制」(卡片 ↔ 原文互跳);不含就不显示
  const LINKS = (fg.links && typeof fg.links === "object") ? fg.links : {};
  const PROVIDERS = Array.isArray(LINKS.providers) && LINKS.enabled !== false ? LINKS.providers : [];
  const SHOW_JUMP = PROVIDERS.includes("jump");
  // translate_code 在 Orca 里恒为不译:聊天界面的代码块由宿主自己渲染,往里塞译文卡会破坏它(见 README)
  const configMode = CONFIG_MODE[D.mode] || "bi";
  document.documentElement.dataset.bscStyle = STYLE_NAME;

  // 重注入:先拆掉旧实例的 observer / 监听 / 工具条,卡片与样式留给新实例接管
  const prev = window.__BSC__;
  if (prev && typeof prev.destroy === "function") prev.destroy();

  const picked = localStorage.getItem("bsc-mode"); // 用户手选(null = 自动)
  let mode = MODES.includes(picked) ? picked : configMode;

  const timers = new Map(); // element -> setTimeout 句柄(逐元素防抖)
  const lastText = new WeakMap(); // element -> 上次处理时的 textContent,用于变更检测
  const retried = new WeakSet(); // 译文为空且已经重试过一次的元素
  const cards = new WeakMap(); // 原文元素 -> 译文卡片
  let rescanTimer = null;
  let destroyed = false;
  let ridSeq = 0; // 请求 ID:<宿主>-<序号>,回传内核,内核日志与 daemon 日志靠它对账
  // 页面没有文件系统:事件推进这个队列,daemon 在心跳时取走并落盘(inject.js 的日志通道)
  if (!Array.isArray(window.__BSC_LOG__)) window.__BSC_LOG__ = [];
  const pageLog = (level, msg, fields) => {
    if (window.__BSC_LOG__.length < 200) window.__BSC_LOG__.push({ level, msg, fields }); // daemon 不在时也不能无限涨
  };
  if (fg.host && host !== fg.host) pageLog("warning", "page.host.unknown", { host: fg.host, fallback: "orca" });
  // 只记到路径为止:查询串里可能有会话令牌(WorkBuddy 的 ?wbSeedToken=…),这份日志会明文落盘
  pageLog("info", "page.injected", { host, url: location.href.split(/[?#]/)[0].slice(0, 120) });

  async function translate(text) {
    const rid = `${host}-${++ridSeq}`;
    const started = Date.now();
    try {
      const res = await fetch(fg.translateUrl, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ text, rid }),
      });
      if (!res.ok) throw new Error(`translate HTTP ${res.status}`);
      const body = await res.json();
      pageLog(body.zh ? "info" : "warning", body.zh ? "page.translate.ok" : "page.translate.empty", { rid, chars: text.length, ms: Date.now() - started, cached: body.cached === true });
      return body;
    } catch (err) {
      pageLog("error", "page.translate.failed", { rid, chars: text.length, ms: Date.now() - started, error: String(err.message || err) });
      throw err;
    }
  }

  // 不可翻译返回 null
  function pickText(el) {
    if (el.closest(SKIP_SEL)) return null;
    if (el.parentElement && el.parentElement.closest(TARGET_SEL)) return null; // 外层优先,嵌套时不重复翻
    // 未渲染内容(折叠的 details、content-visibility:auto 的屏外内容)innerText 为空,先跳过:
    // 等它可见后由 click / toggle / scroll 补扫再翻,省掉用户根本不看的上游调用
    // 隐藏元素(含 zh 模式下被我们藏起来的)的 innerText 退化成 textContent,所以变更检测用 textContent
    const text = (el.innerText || "").trim();
    if (text.length < MIN_LEN || HAN_RE.test(text) || (text.match(WORDS_RE) || []).length < MIN_WORDS) return null;
    return text;
  }

  function schedule(el) {
    if (mode === "off") return;
    clearTimeout(timers.get(el));
    timers.set(el, setTimeout(() => {
      timers.delete(el);
      process(el);
    }, TRANSLATE_DELAY_MS));
  }

  async function process(el) {
    if (destroyed || !el.isConnected || mode === "off") return;
    const key = el.textContent;
    if (lastText.get(el) === key) return;
    const text = pickText(el);
    if (!text) return;
    lastText.set(el, key); // 先占位,请求在途时 rescan 不会重复发
    try {
      const { zh } = await translate(text);
      if (destroyed || !el.isConnected) return;
      if (!zh) {
        // 译文为空:不插卡,下次 rescan 静默重试一次,再失败就等文本变化
        if (!retried.has(el)) {
          retried.add(el);
          lastText.delete(el);
        }
        return;
      }
      retried.delete(el);
      render(el, "[译] " + (zh.length > MAX_CHARS ? zh.slice(0, MAX_CHARS - 1) + "…" : zh));
    } catch (err) {
      // 代理不可达 / 非 2xx:没有消耗上游,不占用重试机会,下次 rescan 再试
      lastText.delete(el);
    }
  }

  function render(el, text) {
    let card = cards.get(el);
    if (!card) {
      card = document.createElement("div");
      card.className = "bilingual-zh";
      card.__bscTarget = el; // 反向索引:补扫时据此判断卡片是否已成孤儿
      cards.set(el, card);
      el.insertAdjacentElement("afterend", card);
      if (mode === "zh") el.classList.add("bsc-hidden-zh-src");
      if (SHOW_JUMP) card.appendChild(buildTools(el));
    }
    let body = card.querySelector(".bsc-card-body");
    if (!body) {
      body = document.createElement("span");
      body.className = "bsc-card-body";
      card.insertBefore(body, card.firstChild);
    }
    body.textContent = text; // textContent:译文一律当纯文本,不解析 HTML
    card.__bscBody = body;
  }

  function buildTools(target) {
    const tools = document.createElement("span");
    tools.className = "bsc-card-tools";
    const mk = (label, title, onClick) => {
      const b = document.createElement("button");
      b.type = "button";
      b.textContent = label;
      b.title = title;
      b.addEventListener("click", (e) => { e.preventDefault(); e.stopPropagation(); onClick(); });
      return b;
    };
    tools.appendChild(mk("↑ 原文", "跳到这段原文", () => {
      // zh 模式下原文被我们藏起来了:临时显示,让用户看得到跳转落点
      const wasHidden = target.classList.contains("bsc-hidden-zh-src");
      if (wasHidden) target.classList.remove("bsc-hidden-zh-src");
      target.scrollIntoView({ block: "center", behavior: "smooth" });
      target.classList.remove("bsc-flash");
      void target.offsetWidth; // 重排一下,动画才能重播
      target.classList.add("bsc-flash");
      pageLog("info", "page.jump.to_source", { chars: (target.innerText || "").length });
      if (wasHidden) setTimeout(() => { if (mode === "zh") target.classList.add("bsc-hidden-zh-src"); }, 2500);
    }));
    tools.appendChild(mk("⧉", "复制译文", async () => {
      const zh = (cards.get(target)?.__bscBody?.textContent || "").replace(/^\[译\] /, "");
      try { await navigator.clipboard.writeText(zh); pageLog("info", "page.copy.ok", { chars: zh.length }); }
      catch (err) { pageLog("warning", "page.copy.failed", { error: String(err).slice(0, 80) }); }
    }));
    return tools;
  }

  function pruneCards() {
    for (const card of document.querySelectorAll(".bilingual-zh")) {
      const target = card.__bscTarget;
      if (!target || !target.isConnected) card.remove();
    }
  }

  function scan() {
    if (mode === "off") return;
    pruneCards();
    for (const el of document.querySelectorAll(TARGET_SEL)) schedule(el);
  }

  const observer = new MutationObserver((records) => {
    for (const r of records) {
      // 变更点向上找最近的目标元素
      const node = r.target.nodeType === 1 ? r.target : r.target.parentElement;
      const hit = node && node.closest(TARGET_SEL);
      if (hit) schedule(hit);
      for (const n of r.addedNodes) {
        if (n.nodeType !== 1) continue;
        if (n.matches(TARGET_SEL)) schedule(n);
        for (const d of n.querySelectorAll(TARGET_SEL)) schedule(d);
      }
      // 原文元素被直接摘掉时卡片会留在原地成孤儿:立刻清掉;
      // 若只是被框架挪动位置,重新插入后会走 addedNodes 再补一张
      for (const n of r.removedNodes) {
        const card = n.nodeType === 1 && cards.get(n);
        if (card) {
          card.remove();
          lastText.delete(n);
        }
      }
    }
  });
  function observe() {
    observer.observe(document, { childList: true, characterData: true, subtree: true });
  }

  // 补漏:懒加载 / 虚拟列表 / 刚变为可见的内容不一定伴随可识别的 mutation,用户交互后全量重扫一遍
  function onLateLoad() {
    clearTimeout(rescanTimer);
    rescanTimer = setTimeout(scan, RESCAN_DELAY_MS);
  }
  document.addEventListener("click", onLateLoad, true);
  // toggle / scroll 不冒泡,只能捕获阶段接
  document.addEventListener("toggle", onLateLoad, true);
  document.addEventListener("scroll", onLateLoad, true);

  if (!document.getElementById("bsc-style")) {
    const style = document.createElement("style");
    style.id = "bsc-style";
    style.textContent = STYLE;
    (document.head || document.documentElement).appendChild(style);
  }

  const bar = document.createElement("div");
  bar.className = "bsc-bar";
  for (const [m, label] of BAR) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.textContent = label;
    btn.dataset.mode = m;
    btn.addEventListener("click", () => setMode(m));
    bar.appendChild(btn);
  }
  (document.body || document.documentElement).appendChild(bar);

  function setMode(next) {
    const isAuto = next === "auto";
    if (!isAuto && !MODES.includes(next)) return;
    // 「自动」= 不手选,跟随网关配置 display.mode(热重载后 daemon 重注入,新配置随之生效)
    if (isAuto) localStorage.removeItem("bsc-mode");
    else localStorage.setItem("bsc-mode", next);
    mode = isAuto ? configMode : next;
    document.documentElement.classList.toggle("bsc-mode-off", mode === "off");
    if (mode === "zh") {
      // 只藏已有译文的原文,还没译出来的保持可见
      for (const card of document.querySelectorAll(".bilingual-zh")) card.__bscTarget?.classList.add("bsc-hidden-zh-src");
    } else {
      for (const el of document.querySelectorAll(".bsc-hidden-zh-src")) el.classList.remove("bsc-hidden-zh-src");
    }
    if (mode === "off") {
      observer.disconnect();
      for (const t of timers.values()) clearTimeout(t);
      timers.clear();
    } else {
      observe();
      scan();
    }
    for (const btn of bar.querySelectorAll("button")) btn.classList.toggle("active", btn.dataset.mode === (isAuto ? "auto" : mode));
  }
  function destroy() {
    destroyed = true;
    observer.disconnect();
    clearTimeout(rescanTimer);
    for (const t of timers.values()) clearTimeout(t);
    timers.clear();
    document.removeEventListener("click", onLateLoad, true);
    document.removeEventListener("toggle", onLateLoad, true);
    document.removeEventListener("scroll", onLateLoad, true);
    bar.remove();
    document.documentElement.classList.remove("bsc-mode-off");
  }

  // 热重载后 WeakMap 已丢:用卡片自带的 __bscTarget 重建索引,避免重复插卡
  for (const card of document.querySelectorAll(".bilingual-zh")) {
    if (card.__bscTarget) cards.set(card.__bscTarget, card);
  }

  window.__BSC__ = {
    v: 1,
    get mode() {
      return mode;
    },
    scan,
    setMode,
    destroy,
  };
  // 首次启动:没手选过就走「自动」(不往 localStorage 写,保持跟随配置);有手选才恢复手选
  setMode(picked === null ? "auto" : picked);
})();
