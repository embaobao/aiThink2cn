#!/usr/bin/env node
"use strict";

// tcn / orca-injector daemon
// 通过 CDP 发现各宿主(Orca / WorkBuddy)的 page target,注入 inject.js 并保活:
// 逐个端点轮询 /json,按 url 认出宿主(带 host 注入);心跳发现页面重载后在同一 socket 上重注入;
// watchFile 热重载脚本。配置不读文件:除了网关地址,全部向网关的 /config 要(和其余插件一样)。

const fs = require("fs");
const path = require("path");
const WebSocket = require("ws");

// 引导信息:网关在哪。这是 daemon 唯一必须从外部知道的事 —— 其余配置都向它要。
// 兼容旧名 BSC_GATEWAY_URL;也接受完整的 /translate 地址(自动去掉后缀)。
const GATEWAY = String(process.env.TCN_GATEWAY_URL || process.env.BSC_GATEWAY_URL || "http://127.0.0.1:18080")
  .trim()
  .replace(/\/+$/, "")
  .replace(/\/translate$/, "");
const INJECT_PATH = path.resolve(__dirname, "inject.js");
const HEARTBEAT_MS = 5000;
// 心跳顺带取走页面的日志队列(inject.js 没有文件系统,它的事件经这里回到 daemon 落盘)
const HEARTBEAT_EXPR = "(() => { const q = (window.__BSC_LOG__ || []).splice(0); return { alive: !!(window.__BSC__ && window.__BSC__.v), log: q }; })()";
const POLL_TIMEOUT_MS = 3000;
const RELOAD_DEBOUNCE_MS = 300;

// 网关不在时的回退值:与网关 /config 下发的同名段同形。网关侧才是权威。
const DEFAULTS = {
  // 与网关 config 的 inject 段一致(crates/tcn-gateway/src/config.rs 的 defaults())
  inject: {
    hosts: [
      { name: "orca", cdp_url: "http://127.0.0.1:9222", url_match: "." },
      { name: "workbuddy", cdp_url: "http://127.0.0.1:9333", url_match: "." },
    ],
    poll_interval_s: 2,
    log: { dir: "logs", level: "info", max_bytes: 2000000, backup_count: 5 },
  },
};
// 网关不在时的保守默认值:与内核 DEFAULTS 一致(内核侧的判定才是权威)
const FALLBACK_CONFIG = {
  policy: { min_chars: 6, min_words: 2, han_run: 4, word_run: 3, element_min_chars: 12 },
  display: { mode: "bilingual", translate_code: false, translate_thinking: true, style: "card", max_chars: 2000 },
  links: { enabled: true, providers: ["jump"] },
};

// ---- 统一日志:与 Python 侧同构的 JSON 行(ts / level / component / rid / msg + 事件字段)----
// 文件 <log.dir>/daemon.log 按大小轮转;stderr 打简短格式(前台运行时看)。
const LEVELS = ["debug", "info", "warning", "error"];
let LOG = { dir: null, level: "info", maxBytes: DEFAULTS.inject.log.max_bytes, backupCount: DEFAULTS.inject.log.backup_count };

function logAt(level, msg, fields) {
  if (LEVELS.indexOf(level) < LEVELS.indexOf(LOG.level)) return;
  const now = new Date();
  const ts = `${now.toISOString().slice(0, 19)}.${String(now.getMilliseconds()).padStart(3, "0")}`;
  const rid = fields && fields.rid ? ` [${fields.rid}]` : "";
  const extra = Object.entries(fields || {})
    .filter(([k]) => k !== "rid")
    .map(([k, v]) => ` ${k}=${typeof v === "object" ? JSON.stringify(v) : v}`)
    .join("");
  process.stderr.write(`${ts.slice(11, 19)} ${level.toUpperCase().padEnd(7)}${rid} daemon: ${msg}${extra}\n`);
  if (!LOG.dir) return;
  try {
    rotateIfNeeded(path.join(LOG.dir, "daemon.log"));
    fs.appendFileSync(path.join(LOG.dir, "daemon.log"), JSON.stringify({ ts, level, component: "daemon", pid: process.pid, msg, ...(fields || {}) }) + "\n");
  } catch (err) {
    LOG.dir = null; // 写不了就只留 stderr,并且只报一次
    process.stderr.write(`daemon: cannot write log file, file logging disabled: ${err.message}\n`);
  }
}

function rotateIfNeeded(file) {
  let size;
  try {
    size = fs.statSync(file).size;
  } catch {
    return; // 文件还不存在
  }
  if (size < LOG.maxBytes) return;
  for (let i = LOG.backupCount - 1; i >= 1; i--) {
    if (fs.existsSync(`${file}.${i}`)) fs.renameSync(`${file}.${i}`, `${file}.${i + 1}`);
  }
  fs.renameSync(file, `${file}.1`);
  const oldest = `${file}.${LOG.backupCount + 1}`; // 超出保留数的删掉(与 Python RotatingFileHandler 的 backupCount 语义一致)
  if (LOG.backupCount > 0 && fs.existsSync(oldest)) fs.unlinkSync(oldest);
}

function log(msg, fields) {
  logAt("info", msg, fields);
}

// 页面地址进日志前去掉查询串和片段:WorkBuddy 的页面地址带着会话令牌(?wbSeedToken=…),日志是明文落盘的
const pageUrl = (url) => String(url).replace(/[?#].*$/, "");

// 日志设置:网关下发的 inject.log(缺键用默认值;网关不在时就是默认值)。
// 网关下发的是绝对路径(它已按自己的配置文件所在目录解析过);只有用内置默认值时,相对目录才相对 daemon 的工作目录
function setLog(settings) {
  const lc = { ...DEFAULTS.inject.log, ...(settings || {}) };
  LOG.level = LEVELS.includes(String(lc.level).toLowerCase()) ? String(lc.level).toLowerCase() : "info";
  LOG.maxBytes = Number(lc.max_bytes) || DEFAULTS.inject.log.max_bytes;
  LOG.backupCount = Number(lc.backup_count) || 0;
  LOG.dir = path.resolve(String(lc.dir));
  try {
    fs.mkdirSync(LOG.dir, { recursive: true });
  } catch (err) {
    process.stderr.write(`daemon: cannot create log dir ${LOG.dir}: ${err.message}\n`);
    LOG.dir = null;
  }
}

// 宿主清单:网关下发的 inject.hosts。同名同端点的宿主沿用原来的 down 状态(poll failed 只在由通转断时记一次)
function buildHosts(list, prev) {
  const hosts = [];
  for (const h of list) {
    // 正则在加载时编译:留到轮询里才抛就是未处理的 rejection,整个 daemon 会退出
    if (!h || !h.name || !h.cdp_url) {
      logAt("warning", `inject.hosts: entry needs name and cdp_url, skipped: ${JSON.stringify(h)}`);
      continue;
    }
    try {
      const old = prev.find((p) => p.name === h.name && p.cdp_url === h.cdp_url);
      hosts.push({ name: String(h.name), cdp_url: String(h.cdp_url), url_match: new RegExp(h.url_match ?? "."), down: old ? old.down : false });
    } catch (err) {
      logAt("warning", `inject.hosts ${h.name}: bad url_match ${JSON.stringify(h.url_match)} (${err.message}), skipped`);
    }
  }
  return hosts;
}

// 网关的 inject 段落地:宿主清单、轮询间隔、日志。没下发(或网关不在)时用默认清单,下一次心跳再要
function applyInject(inject) {
  const hosts = buildHosts(inject && Array.isArray(inject.hosts) && inject.hosts.length ? inject.hosts : DEFAULTS.inject.hosts, cfg.hosts);
  const interval = Number(inject && inject.poll_interval_s) || DEFAULTS.inject.poll_interval_s;
  const names = (list) => JSON.stringify(list.map((h) => [h.name, h.cdp_url]));
  const hostsChanged = names(hosts) !== names(cfg.hosts);
  setLog(inject && inject.log);
  cfg = { hosts, poll_interval_s: interval };
  clearInterval(pollTimer);
  pollTimer = setInterval(poll, pollMs());
  log("inject config applied", { hosts: hosts.map((h) => h.name).join(","), poll_s: interval });
  if (hostsChanged) poll(); // 新增的宿主不等下一个间隔
}

function pollMs() {
  // 下限 200ms:防止误配成 0 把 /json 打爆
  return Math.max(200, cfg.poll_interval_s * 1000);
}

let cfg = { hosts: buildHosts(DEFAULTS.inject.hosts, []), poll_interval_s: DEFAULTS.inject.poll_interval_s }; // 网关应答前的默认清单
const translateUrl = `${GATEWAY}/translate`;
let remote = structuredClone(FALLBACK_CONFIG); // 网关 /config 下发的部分(policy + display + links);取不到用默认值
let version = null; // 网关的配置版本号(内容哈希):变了就重注入页面,新显示设置立即生效
let pollTimer = null;
let polling = false;

const targets = new Map(); // target id -> { id, host, url, wsUrl, ws, pending, dirty }
let msgId = 0;

const SEND_TIMEOUT_MS = 5000; // 单次 CDP 调用上限:页面卡死 / 停在断点时,心跳不能挂住、pending 不能无界堆积

function send(t, method, params = {}) {
  return new Promise((resolve, reject) => {
    const id = ++msgId;
    const settle = (fn, arg) => {
      clearTimeout(timer);
      fn(arg);
    };
    const timer = setTimeout(() => {
      t.pending.delete(id);
      settle(reject, new Error(`${method} timed out after ${SEND_TIMEOUT_MS}ms`));
    }, SEND_TIMEOUT_MS);
    t.pending.set(id, { resolve: (v) => settle(resolve, v), reject: (e) => settle(reject, e) });
    try {
      t.ws.send(JSON.stringify({ id, method, params }));
    } catch (err) {
      t.pending.delete(id); // socket 刚关等同步抛错:Promise 会 reject,但表项要自己清
      settle(reject, err);
    }
  });
}

function buildExpression(t, reinject) {
  const pageCfg = { translateUrl, host: t.host, ...remote, reinject };
  const preamble = `window.__BSCFG__ = ${JSON.stringify(pageCfg)}; window.__BSC_REINJECT__ = ${reinject};`;
  // 每次注入都从磁盘读脚本:热重载后无需重启 daemon
  return `${preamble}\n${fs.readFileSync(INJECT_PATH, "utf8")}`;
}

// 向网关要配置:inject 段(宿主 / 轮询 / 日志)在这里落地;policy / display / links 原样交给页面
// (规则只在内核定义一次,页面脚本不再各写一套)。
// 取不到就用默认值并记一条 warning:页面照样注入,内核侧的判定会兜底。
// 返回 true = 网关配置版本变了(调用方据此重注入页面)。
async function fetchConfig() {
  try {
    const headers = {};
    if (version !== null) headers["If-None-Match"] = `"${version}"`; // 没变就是 304:心跳里每次都调,不能每次都重拉
    const r = await fetch(`${GATEWAY}/config`, { headers, signal: AbortSignal.timeout(3000) });
    // 304 必须在 ok 之前判:fetch 对 304 的 r.ok 是 false(ok = 200–299),否则每个心跳都会把它当成失败记一条假警告
    if (r.status === 304) return false;
    if (!r.ok) throw new Error(`http ${r.status}`);
    const j = await r.json();
    remote = { policy: { ...FALLBACK_CONFIG.policy, ...(j.policy || {}) }, display: { ...FALLBACK_CONFIG.display, ...(j.display || {}) }, links: { ...FALLBACK_CONFIG.links, ...(j.links || {}) } };
    // 网关给的版本号是内容哈希(字符串);检查里的假网关用数字 —— 按字符串比,两种都对
    const changed = j.version != null && String(j.version) !== String(version);
    if (j.version != null) version = j.version;
    logAt("debug", "config.loaded", { version, display: remote.display });
    if (!changed) return false;
    log(`gateway config changed (version ${version})`);
    applyInject(j.inject);
    return true;
  } catch (err) {
    // fetch 的网络层错误只有一句 "fetch failed",真正的原因在 err.cause(ECONNREFUSED、other side closed …)
    const cause = err.cause?.code || err.cause?.message;
    logAt("warning", `config fetch failed: ${err.message}${cause ? ` (${cause})` : ""} (using defaults)`, remote.policy);
  }
  return false;
}

async function inject(t, reinject) {
  const res = await send(t, "Runtime.evaluate", { expression: buildExpression(t, reinject), returnByValue: true });
  if (res.exceptionDetails) {
    throw new Error(res.exceptionDetails.exception?.description || res.exceptionDetails.text);
  }
  log(`injected ${t.id}${reinject ? " (reinject)" : ""} -> ${translateUrl}`, { host: t.host });
}

function connect(t) {
  t.dirty = false;
  const ws = new WebSocket(t.wsUrl, { handshakeTimeout: POLL_TIMEOUT_MS });
  t.ws = ws;
  ws.on("message", (raw) => {
    const msg = JSON.parse(raw);
    const p = msg.id && t.pending.get(msg.id);
    if (!p) return; // CDP 事件(Runtime.enable 后的 console / context 通知等)不处理
    t.pending.delete(msg.id);
    if (msg.error) p.reject(new Error(msg.error.message));
    else p.resolve(msg.result);
  });
  ws.on("open", async () => {
    log(`connected ${t.id} ${pageUrl(t.url)}`, { host: t.host });
    try {
      await send(t, "Runtime.enable");
      await inject(t, false);
    } catch (err) {
      log(`inject failed ${t.id}: ${err.message}`, { host: t.host });
    }
  });
  ws.on("error", (err) => log(`socket error ${t.id}: ${err.message}`, { host: t.host }));
  ws.on("close", () => {
    for (const p of t.pending.values()) p.reject(new Error("socket closed"));
    t.pending.clear();
    if (t.ws !== ws) return;
    t.ws = null;
    t.dirty = true; // 下一轮轮询重连
    log(`disconnected ${t.id}, will reconnect`, { host: t.host });
  });
}

async function poll() {
  if (polling) return;
  polling = true;
  try {
    const pages = [];
    const down = new Set(); // 这一轮没应答的端点:它的 target 还在不在无从知道,不动
    for (const h of cfg.hosts) {
      let list;
      try {
        const res = await fetch(`${h.cdp_url}/json`, { signal: AbortSignal.timeout(POLL_TIMEOUT_MS) });
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        list = await res.json();
        if (!Array.isArray(list)) throw new Error("/json returned non-array");
      } catch (err) {
        // 宿主没开是常态,每轮都记会把 daemon.log 刷爆(2s 一行 ≈ 每天 4 万行)
        if (!h.down) log(`poll failed: ${err.message} (will keep polling ${h.cdp_url})`, { host: h.name });
        h.down = true;
        down.add(h.name);
        continue;
      }
      if (h.down) log(`CDP back at ${h.cdp_url}`, { host: h.name });
      h.down = false;
      // 同一个端点配了多个宿主时按 hosts 顺序,先命中 url_match 的认领这个 target
      for (const tg of list) {
        if (tg.type === "page" && tg.webSocketDebuggerUrl && h.url_match.test(tg.url || "")) pages.push({ tg, host: h.name });
      }
    }

    const alive = new Set(pages.map((p) => p.tg.id));
    for (const { tg: info, host } of pages) {
      const t = targets.get(info.id);
      if (!t) {
        const fresh = { id: info.id, host, url: info.url, wsUrl: info.webSocketDebuggerUrl, ws: null, pending: new Map(), dirty: false };
        targets.set(info.id, fresh);
        log(`target ${info.id} ${pageUrl(info.url)}`, { host, title: info.title });
        connect(fresh);
      } else if (t.dirty) {
        t.url = info.url;
        t.wsUrl = info.webSocketDebuggerUrl;
        connect(t);
      }
    }
    for (const [id, t] of targets) {
      if (alive.has(id) || down.has(t.host)) continue;
      const ws = t.ws;
      t.ws = null; // close 回调据此判定是主动关闭,不算意外断线
      if (ws) ws.close();
      targets.delete(id);
      log(`target gone ${id}`, { host: t.host });
    }
  } finally {
    polling = false;
  }
}

async function heartbeat() {
  // 心跳顺带问网关「配置变了没」(带 ETag,没变是 304):变了就重注入,页面按新的显示设置重画
  if (await fetchConfig()) reinjectAll("config changed");
  for (const t of targets.values()) {
    if (t.ws?.readyState !== WebSocket.OPEN) continue;
    try {
      const res = await send(t, "Runtime.evaluate", { expression: HEARTBEAT_EXPR, returnByValue: true });
      const beat = res.result?.value || {};
      for (const ev of beat.log || []) {
        logAt(ev.level || "info", ev.msg || "page", { target: t.id, host: t.host, ...(ev.fields || {}) });
      }
      if (beat.alive) continue;
      log(`heartbeat lost on ${t.id}`, { host: t.host });
      await inject(t, true);
    } catch (err) {
      // 导航中会报 context destroyed:不动,下一次心跳再补
      logAt("warning", `heartbeat failed ${t.id}`, { host: t.host, error: err.message });
    }
  }
}

// 给所有连着的页面重注入(带 reinject 标记:页面自己清掉旧 UI 再来)
function reinjectAll(reason) {
  for (const t of targets.values()) {
    if (t.ws?.readyState !== WebSocket.OPEN) continue;
    inject(t, true).catch((err) => log(`reinject (${reason}) failed ${t.id}: ${err.message}`, { host: t.host }));
  }
}

// inject.js 改了就重注入。watchFile 用 stat 轮询,编辑器"原子替换"式的保存也能感知;去抖:一次保存可能触发两次 stat 变化
let reloadTimer = null;
fs.watchFile(INJECT_PATH, { interval: 500 }, (cur, prev) => {
  if (cur.mtimeMs === prev.mtimeMs) return;
  clearTimeout(reloadTimer);
  reloadTimer = setTimeout(() => {
    log("reloaded inject.js");
    reinjectAll("inject.js");
  }, RELOAD_DEBOUNCE_MS);
});

function shutdown() {
  log("exit");
  for (const t of targets.values()) if (t.ws) t.ws.close();
  process.exit(0);
}
process.on("SIGINT", shutdown);
process.on("SIGTERM", shutdown);

(async () => {
  // 先问一次网关再开始轮询:网关在,第一轮就用它下发的宿主清单;不在(或超时)用默认清单
  await fetchConfig();
  if (LOG.dir === null) setLog(); // 网关没应答:日志按默认设置落盘
  log(`start: gateway ${GATEWAY}, hosts ${cfg.hosts.map((h) => `${h.name}=${h.cdp_url}`).join(" ")}`);
  poll();
  // 网关应答过的话 applyInject 已经建好了定时器:再建一个会泄漏,泄漏的那个会一直按启动时的间隔轮询
  pollTimer ??= setInterval(poll, pollMs());
  setInterval(heartbeat, HEARTBEAT_MS);
})();
