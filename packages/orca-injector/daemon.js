#!/usr/bin/env node
"use strict";

// Bilingual-Sidecar / orca-injector daemon
// 通过 CDP 发现各宿主(Orca / WorkBuddy)的 page target,注入 inject.js 并保活:
// 逐个端点轮询 /json,按 url 认出宿主(带 host 注入);心跳发现页面重载后在同一 socket 上重注入;
// watchFile 热重载脚本与配置。

const fs = require("fs");
const path = require("path");
const WebSocket = require("ws");
const yaml = require("js-yaml");

const CONFIG_PATH = process.env.BSC_CONFIG || path.resolve(__dirname, "..", "..", "config.yaml");
const INJECT_PATH = path.resolve(__dirname, "inject.js");
const HEARTBEAT_MS = 5000;
// 心跳顺带取走页面的日志队列(inject.js 没有文件系统,它的事件经这里回到 daemon 落盘)
const HEARTBEAT_EXPR = "(() => { const q = (window.__BSC_LOG__ || []).splice(0); return { alive: !!(window.__BSC__ && window.__BSC__.v), log: q }; })()";
const POLL_TIMEOUT_MS = 3000;
const RELOAD_DEBOUNCE_MS = 300;

// 与根 config.yaml 的缺省值一致;只取本模块用到的 section,按 section 浅合并
const DEFAULTS = {
  orca: { cdp_url: "http://127.0.0.1:9222", poll_interval_s: 2 },
  // CDP 端点清单:逐个轮询 /json,url 命中 url_match(正则)的 page target 注入并带上 host = name
  // (WorkBuddy 的端口来自启动时的 WORKBUDDY_REMOTE_DEBUGGING_PORT)。inject.hosts 没配时用这份默认,
  // 其中 orca 一项跟随旧的 orca.cdp_url:只配了 orca.cdp_url 的单目标配置照常可用
  inject: {
    hosts: [
      { name: "orca", cdp_url: "http://127.0.0.1:9222", url_match: "." },
      { name: "workbuddy", cdp_url: "http://127.0.0.1:9333", url_match: "." },
    ],
  },
  gateway: { host: "127.0.0.1", port: 18080 },
  log: { dir: "logs", level: "info", max_bytes: 2000000, backup_count: 5 },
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
let LOG = { dir: null, level: "info", maxBytes: DEFAULTS.log.max_bytes, backupCount: DEFAULTS.log.backup_count };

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

function loadConfig() {
  let file = {};
  try {
    file = yaml.load(fs.readFileSync(CONFIG_PATH, "utf8")) || {};
  } catch (err) {
    log(`config unreadable (${err.message}), using defaults`);
  }
  const lc = { ...DEFAULTS.log, ...(file.log || {}) };
  LOG.level = LEVELS.includes(String(lc.level).toLowerCase()) ? String(lc.level).toLowerCase() : "info";
  LOG.maxBytes = Number(lc.max_bytes) || DEFAULTS.log.max_bytes;
  LOG.backupCount = Number(lc.backup_count) || 0;
  // 相对路径相对 config.yaml 所在目录(与 Python 侧一致)
  LOG.dir = path.isAbsolute(String(lc.dir)) ? String(lc.dir) : path.resolve(path.dirname(path.resolve(CONFIG_PATH)), String(lc.dir));
  try {
    fs.mkdirSync(LOG.dir, { recursive: true });
  } catch (err) {
    process.stderr.write(`daemon: cannot create log dir ${LOG.dir}: ${err.message}\n`);
    LOG.dir = null;
  }
  const orca = { ...DEFAULTS.orca, ...file.orca };
  const listed = file.inject && Array.isArray(file.inject.hosts) && file.inject.hosts.length ? file.inject.hosts : DEFAULTS.inject.hosts.map((h) => (h.name === "orca" ? { ...h, cdp_url: orca.cdp_url } : h));
  const hosts = [];
  for (const h of listed) {
    // 正则在加载时编译:留到轮询里才抛就是未处理的 rejection,整个 daemon 会退出
    if (!h || !h.name || !h.cdp_url) {
      logAt("warning", `inject.hosts: entry needs name and cdp_url, skipped: ${JSON.stringify(h)}`);
      continue;
    }
    try {
      hosts.push({ name: String(h.name), cdp_url: String(h.cdp_url), url_match: new RegExp(h.url_match ?? "."), down: false });
    } catch (err) {
      logAt("warning", `inject.hosts ${h.name}: bad url_match ${JSON.stringify(h.url_match)} (${err.message}), skipped`);
    }
  }
  return {
    orca,
    hosts,
    gateway: { ...DEFAULTS.gateway, ...file.gateway },
    log: lc,
  };
}

// 页面里 fetch 的目标:网关地址。0.0.0.0 / :: 这类监听地址要换成回环地址
function gatewayBase() {
  const { host, port } = cfg.gateway;
  const h = !host || host === "0.0.0.0" || host === "::" ? "127.0.0.1" : host;
  return `http://${h.includes(":") ? `[${h}]` : h}:${port}`;
}

function pollMs() {
  // 下限 200ms:防止误配成 0 把 /json 打爆
  return Math.max(200, Number(cfg.orca.poll_interval_s) * 1000 || DEFAULTS.orca.poll_interval_s * 1000);
}

let cfg = loadConfig();
let translateUrl = `${gatewayBase()}/translate`;
let remote = structuredClone(FALLBACK_CONFIG); // 网关 /config 下发的部分(policy + display);取不到用默认值
let version = -1; // 网关的配置版本号:变了(用户改了 config.yaml)就重注入页面,新显示设置立即生效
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

// 向网关要配置(策略 + 显示:规则只在内核定义一次,页面脚本不再各写一套)。
// 取不到就用默认值并记一条 warning:页面照样注入,内核侧的判定会兜底。
// 返回 true = 网关配置版本变了(调用方据此重注入页面)。
async function loadPolicy() {
  try {
    const headers = {};
    if (version >= 0) headers["If-None-Match"] = `"${version}"`; // 没变就是 304:心跳里每次都调,不能每次都重拉
    const r = await fetch(`${gatewayBase()}/config`, { headers, signal: AbortSignal.timeout(3000) });
    // 304 必须在 ok 之前判:fetch 对 304 的 r.ok 是 false(ok = 200–299),否则每个心跳都会把它当成失败记一条假警告
    if (r.status === 304) return false;
    if (!r.ok) throw new Error(`http ${r.status}`);
    const j = await r.json();
    remote = { policy: { ...FALLBACK_CONFIG.policy, ...(j.policy || {}) }, display: { ...FALLBACK_CONFIG.display, ...(j.display || {}) }, links: { ...FALLBACK_CONFIG.links, ...(j.links || {}) } };
    const changed = typeof j.version === "number" && j.version !== version;
    version = typeof j.version === "number" ? j.version : version;
    logAt("debug", "config.loaded", { version, display: remote.display });
    if (changed) log(`gateway config changed (version ${version})`);
    return changed;
  } catch (err) {
    logAt("warning", `config fetch failed: ${err.message} (using defaults)`, remote.policy);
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
    log(`connected ${t.id} ${t.url}`, { host: t.host });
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
        log(`target ${info.id} ${info.url}`, { host, title: info.title });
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
  if (await loadPolicy()) {
    for (const t of targets.values()) {
      if (t.ws?.readyState !== WebSocket.OPEN) continue;
      inject(t, true).catch((err) => log(`reinject (config changed) failed ${t.id}: ${err.message}`, { host: t.host }));
    }
  }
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

function reloadAll(reason) {
  const prevUrl = translateUrl;
  const prevRemote = JSON.stringify(remote);
  cfg = loadConfig();
  translateUrl = `${gatewayBase()}/translate`;
  clearInterval(pollTimer);
  pollTimer = setInterval(poll, pollMs());
  loadPolicy().then(() => {
    log(`reloaded ${reason}: translateUrl ${translateUrl}, poll every ${pollMs() / 1000}s, hosts ${cfg.hosts.map((h) => h.name).join(",")}`);
    // 只改了与本模块无关的配置项时不必重注入,免得页面闪一下
    if (!reason.includes("inject.js") && translateUrl === prevUrl && JSON.stringify(remote) === prevRemote) return;
    for (const t of targets.values()) {
      if (t.ws?.readyState !== WebSocket.OPEN) continue;
      inject(t, true).catch((err) => log(`reinject failed ${t.id}: ${err.message}`, { host: t.host }));
    }
  });
}

let reloadTimer = null;
const reloadReasons = new Set(); // 去抖窗口内的变更原因都留着:inject.js 与 config.yaml 同时改时不能只剩后者
function scheduleReload(reason) {
  reloadReasons.add(reason);
  clearTimeout(reloadTimer);
  reloadTimer = setTimeout(() => {
    const reasons = [...reloadReasons];
    reloadReasons.clear();
    reloadAll(reasons.join(" + "));
  }, RELOAD_DEBOUNCE_MS);
}
// watchFile 用 stat 轮询,编辑器"原子替换"式的保存也能感知
for (const [file, reason] of [[INJECT_PATH, "inject.js"], [CONFIG_PATH, "config.yaml"]]) {
  fs.watchFile(file, { interval: 500 }, (cur, prev) => {
    if (cur.mtimeMs !== prev.mtimeMs) scheduleReload(reason);
  });
}

function shutdown() {
  log("exit");
  for (const t of targets.values()) if (t.ws) t.ws.close();
  process.exit(0);
}
process.on("SIGINT", shutdown);
process.on("SIGTERM", shutdown);

log(`start: cdp ${cfg.hosts.map((h) => `${h.name}=${h.cdp_url}`).join(" ")}, gateway ${gatewayBase()}, config ${CONFIG_PATH}`);
loadPolicy();
poll();
pollTimer = setInterval(poll, pollMs());
setInterval(heartbeat, HEARTBEAT_MS);
