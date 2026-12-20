/**
 * Bilingual-Sidecar · dsh(DeepSeek Harness)插件 — 浏览器半
 *
 * 在助手回复下方显示中文译文。纯显示:只读会话快照、只调翻译网关,不写会话、不碰模型输入。
 *
 * 形态(按 dsh 的插槽契约,运行时实测):
 *   conversation.chat.turnTail           list 插槽,回合完成后一块译文卡(默认)
 *   conversation.chat.assistant-actions  list 插槽,每条已定稿回复一个「译」按钮,点了才展开
 * 两个都是 list:多个插件各占一个 id,互不冲突。正文与思考取自会话快照里 kind=assistant-step 的节点
 * (走 useChat → locations.getTurn(turn) → nodes.get(key)),不替换任何官方渲染器。
 *
 * 不做的事(有意):内建的消息渲染器不对外导出,「在正文每段下面内联译文」必须顶掉官方渲染器,不做。
 *
 * 安装(本地目录,link 形态,改源码即生效):
 *   dsh plugin --profile <name> add /path/to/packages/dsh-bilingual
 *   然后把 packages/dsh-bilingual/cordis.patch.yml 里的 insert 条目并进该 profile 的 cordis.patch.yml
 * 配置:只认翻译网关 — 地址由 Node 半(index.js)经 dsh 的 index 注入表发成页面全局 __DSH_BSC_GATEWAY__,
 *   来自环境变量 BSC_GATEWAY_URL;dsh 启动时没设就是默认的 http://127.0.0.1:18080。
 *   策略与显示设置启动时向网关 GET /config 取。
 */

/** 纯函数:切段与预筛。挂在 window 上供离线检查直接调用,不用起 dsh。 */
const U = {};
U.splitParas = function (text, keepCode) {
  const out = [];
  let buf = [];
  let fence = null;
  let block = [];
  for (const raw of String(text || "").split("\n")) {
    const m = /^[ \t]*(`{3,}|~{3,})/.exec(raw);
    if (fence) {
      block.push(raw);
      if (m && m[1][0] === fence[0] && m[1].length >= fence.length) {
        if (keepCode) out.push(block.join("\n"));
        fence = null;
        block = [];
      }
      continue;
    }
    if (m) {
      if (buf.length && buf.some((l) => l.trim())) out.push(buf.join("\n"));
      buf = [];
      fence = m[1];
      block = [raw];
      continue;
    }
    if (!raw.trim()) {
      if (buf.length && buf.some((l) => l.trim())) out.push(buf.join("\n"));
      buf = [];
      continue;
    }
    buf.push(raw);
  }
  if (fence && block.length && keepCode) out.push(block.join("\n"));
  else if (buf.length && buf.some((l) => l.trim())) out.push(buf.join("\n"));
  return out;
};
U.applyPolicy = function (p) {
  const han = new RegExp("[\\u4e00-\\u9fff]{" + p.hanRun + ",}");
  const words = new RegExp("[A-Za-z]{" + p.wordRun + ",}", "g");
  // 围栏代码不算"要译的英文":translateCode 打开时段落里可能整段是代码,里面的英文单词是标识符不是句子
  return (s) => /^\s*(`{3,}|~{3,})/.test(s) || s.trim().length < p.minChars || han.test(s) || (s.match(words) || []).length < p.minWords;
};
U.clip = function (s, n) { return s.length > n ? s.slice(0, Math.max(1, n - 1)) + "…" : s; };
U.DEFAULTS = {
  policy: { minChars: 6, minWords: 2, hanRun: 4, wordRun: 3, requestTimeoutMs: 8000 },
  display: { mode: "bilingual", translateCode: false, translateThinking: true, maxChars: 2000 },
  // dsh 特有:显示成什么。card = 回合尾部一块;button = 每条回复一个「译」按钮;both = 两者都要
  form: "card",
};
window.__BSC_DSH_TEST__ = U;

window.__ModuleLoader__.load({
  id: "bsc-dsh-bilingual",
  factory(require) {
    const React = require("react");
    const h = React.createElement;
    const { useEffect, useState } = React;

    const GATEWAY = String(window.__DSH_BSC_GATEWAY__ || "http://127.0.0.1:18080").replace(/\/$/, "");
    const state = { policy: { ...U.DEFAULTS.policy }, display: { ...U.DEFAULTS.display }, form: U.DEFAULTS.form, version: -1, skip: U.applyPolicy(U.DEFAULTS.policy) };
    let seq = 0;
    const log = (level, msg, fields) => {
      try { console[level === "warn" ? "warn" : "log"]("[bsc.dsh] " + msg, fields || ""); } catch {}
    };

    /** 向网关要配置:带 If-None-Match,没变就 304。失败只记一条,继续用默认值。 */
    async function refreshConfig(reason) {
      try {
        const headers = {};
        if (state.version >= 0) headers["If-None-Match"] = '"' + state.version + '"';
        const r = await fetch(GATEWAY + "/config", { headers, signal: AbortSignal.timeout(3000) });
        if (r.status === 304) return;
        if (!r.ok) throw new Error("http " + r.status);
        const j = await r.json();
        const num = (v, d) => (typeof v === "number" && v > 0 ? v : d);
        Object.assign(state.policy, {
          minChars: num(j.policy && j.policy.min_chars, state.policy.minChars),
          minWords: num(j.policy && j.policy.min_words, state.policy.minWords),
          hanRun: num(j.policy && j.policy.han_run, state.policy.hanRun),
          wordRun: num(j.policy && j.policy.word_run, state.policy.wordRun),
          requestTimeoutMs: num(j.policy && j.policy.request_timeout_s, state.policy.requestTimeoutMs / 1000) * 1000,
        });
        state.skip = U.applyPolicy(state.policy);
        const d = j.display || {};
        if (d.mode === "bilingual" || d.mode === "zh_only" || d.mode === "off") state.display.mode = d.mode;
        state.display.translateCode = d.translate_code === true;
        state.display.translateThinking = d.translate_thinking !== false;
        state.display.maxChars = num(d.max_chars, state.display.maxChars);
        // YAML 把裸的 off 读成 false:两种写法都认
        const f = d.dsh_form || (d.dsh_form === false ? "off" : undefined);
        if (f === "card" || f === "button" || f === "both" || f === "off") state.form = f;
        state.version = typeof j.version === "number" ? j.version : state.version;
        log("info", "config.loaded", { gateway: GATEWAY, reason, version: state.version, form: state.form, ...state.display });
      } catch (e) {
        log("warn", "config.load_failed", { gateway: GATEWAY, reason, error: String(e && e.message || e) });
      }
    }
    void refreshConfig("startup");

    /** 从快照里找出一个回合(或一条消息)的助手文本,切成待译段。kind: text | reasoning */
    function collect(nodes, kindOf, opts) {
      const paras = [];
      const meta = [];
      for (const n of nodes) {
        if (!n || n.kind !== "assistant-step" || !n.data || n.data.status !== "settled") continue;
        for (const b of n.data.blocks || []) {
          const want = b.kind === "text" ? "text" : b.kind === "reasoning" ? "reasoning" : null;
          if (!want || kindOf.indexOf(want) < 0) continue;
          if (want === "reasoning" && !state.display.translateThinking) continue;
          for (const p of U.splitParas(b.text, state.display.translateCode)) {
            if (state.skip(p)) continue;
            paras.push(p);
            meta.push(want);
          }
        }
      }
      return { paras, meta };
    }

    /** 批量翻译:一趟网络,保序。任何一段失败(网关不在 / 超时)返回 null,调用方就不渲染。 */
    async function translateAll(paras, tag) {
      if (!paras.length) return [];
      const rids = paras.map((_, i) => "dsh-" + tag + "." + (i + 1));
      const t0 = Date.now();
      try {
        const r = await fetch(GATEWAY + "/translate/batch", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ texts: paras, rids }),
          signal: AbortSignal.timeout(state.policy.requestTimeoutMs),
        });
        if (!r.ok) throw new Error("http " + r.status);
        const j = await r.json();
        const out = (j.items || []).map((it) => (it && typeof it.zh === "string" && it.zh ? it.zh : null));
        log("info", "translate.ok", { tag, paras: paras.length, ok: out.filter(Boolean).length, ms: Date.now() - t0 });
        return out;
      } catch (e) {
        log("warn", "translate.failed", { tag, error: String(e && e.message || e), ms: Date.now() - t0 });
        return null;
      }
    }

    const STYLE_ID = "bsc-dsh-style";
    function useStyle() {
      useEffect(() => {
        if (document.getElementById(STYLE_ID)) return;
        const s = document.createElement("style");
        s.id = STYLE_ID;
        // 颜色全部取宿主主题变量,缺省时退回中性灰:不写死任何品牌色
        s.textContent = [
          ".bsc-zh{margin:8px 0 2px;padding:8px 12px;border-left:2px solid var(--border-strong,#8a8a8a);color:var(--text-secondary,#6b6b6b);font-size:13px;line-height:1.6;border-radius:0 6px 6px 0;background:var(--fill-2,rgba(127,127,127,.06))}",
          ".bsc-zh .bsc-zh-k{opacity:.55;font-size:11px;margin-right:6px;user-select:none}",
          ".bsc-zh .bsc-zh-p{margin:0 0 4px;white-space:pre-wrap;word-break:break-word}",
          ".bsc-zh .bsc-zh-p:last-child{margin-bottom:0}",
          ".bsc-act{background:none;border:0;padding:2px 8px;color:var(--text-tertiary,#8a8a8a);font-size:12px;cursor:pointer;border-radius:4px}",
          ".bsc-act:hover{color:var(--text-primary,inherit);background:var(--fill-2,rgba(127,127,127,.12))}",
        ].join("\n");
        document.head.appendChild(s);
      }, []);
    }

    /** 译文卡:props.paras 是切好的段,srcKey 变化才重译。 */
    function ZhCard({ paras, meta, tag, label }) {
      const [zh, setZh] = useState(null);
      const key = paras.join("\u0001");
      useEffect(() => {
        let alive = true;
        setZh(null);
        if (!paras.length) return;
        translateAll(paras, tag).then((r) => { if (alive) setZh(r || null); });
        return () => { alive = false; };
      }, [key]);
      useStyle();
      if (state.display.mode === "off" || !paras.length) return null;
      if (!zh) return h("div", { className: "bsc-zh", "data-bsc": "pending" }, h("span", { className: "bsc-zh-k" }, "译"), "…");
      return h("div", { className: "bsc-zh", "data-bsc": "card", "data-bsc-tag": tag },
        h("span", { className: "bsc-zh-k" }, label),
        zh.map((z, i) => z ? h("p", { className: "bsc-zh-p", key: i, "data-bsc-kind": meta[i] }, U.clip(z, state.display.maxChars)) : null));
    }

    /** 回合尾部:这一回合的全部助手文本 → 一块卡。list 插槽,不会和官方或别的插件冲突。 */
    function TurnTailCard(props) {
      const turn = props.turn && props.turn.turn;
      const { paras, meta } = props.useChat((s) => collect(
        (s.locations.getTurn(turn) || []).map((k) => s.nodes.get(k)), ["text", "reasoning"]));
      // zh_only 在 dsh 上做不到(不替换官方渲染器就藏不掉原文):按 bilingual 的效果照常显示译文卡
      if (state.form !== "card" && state.form !== "both") return null;
      return h(ZhCard, { paras, meta, tag: "turn" + turn, label: "译" });
    }

    /** 每条已定稿回复的「译」按钮:点了才译这一条。 */
    function MessageTranslateAction(props) {
      const [open, setOpen] = useState(false);
      const msgId = props.messageId;
      // owner 只给 messageId:在已物化的节点里找 finalNode.id 对得上的那一条
      const picked = props.useChat((s) => s.nodes.values().filter(
        (n) => n && n.kind === "assistant-step" && n.data && n.data.finalNode && n.data.finalNode.id === msgId));
      useStyle();
      if (state.form !== "button" && state.form !== "both") return null;
      if (!picked.length) return null;
      const c = collect(picked, ["text", "reasoning"]);
      if (!c.paras.length) return null;
      const paras = open ? c.paras : [];
      return h("span", { className: "bsc-wrap", "data-bsc": "action" },
        h("button", { className: "bsc-act", type: "button", "data-bsc": "toggle", onClick: () => setOpen(!open) }, open ? "收起译文" : "译"),
        open ? h(ZhCard, { paras, meta: c.meta, tag: "msg", label: "译" }) : null);
    }

    return {
      inject: ["slots"],
      apply(ctx) {
        ctx.slots.inject("conversation.chat.turnTail", () => ctx.slots.register(
          { name: "conversation.chat.turnTail", id: "bsc-bilingual", order: 999 }, TurnTailCard));
        ctx.slots.inject("conversation.chat.assistant-actions", () => ctx.slots.register(
          { name: "conversation.chat.assistant-actions", id: "bsc-bilingual", order: 50 }, MessageTranslateAction));
        log("info", "plugin.loaded", { gateway: GATEWAY });
      },
    };
  },
});
