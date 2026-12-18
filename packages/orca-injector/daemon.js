#!/usr/bin/env node
"use strict";

// Bilingual-Sidecar / orca-injector daemon
// 通过 CDP 发现 Orca 的 page target,注入 inject.js 并保活:
// 轮询 /json 增删连接;心跳发现页面重载后在同一 socket 上重注入;watchFile 热重载脚本与配置。

const fs = require("fs");
const path = require("path");
const WebSocket = require("ws");
const yaml = require("js-yaml");

const CONFIG_PATH = process.env.BSC_CONFIG || path.resolve(__dirname, "..", "..", "config.yaml");
const INJECT_PATH = path.resolve(__dirname, "inject.js");
const HEARTBEAT_MS = 5000;
const HEARTBEAT_EXPR = "window.__BSC__ && window.__BSC__.v";
const POLL_TIMEOUT_MS = 3000;
const RELOAD_DEBOUNCE_MS = 300;

// 与根 config.yaml 的缺省值一致;只取本模块用到的两个 section,按 section 浅合并
const DEFAULTS = {
  orca: { cdp_url: "http://127.0.0.1:9222", poll_interval_s: 2 },
  proxy: { host: "0.0.0.0", port: 18080 },
};

function log(msg) {
  console.log(`[bsc-daemon] ${new Date().toISOString()} ${msg}`);
}

function loadConfig() {
  let file = {};
  try {
    file = yaml.load(fs.readFileSync(CONFIG_PATH, "utf8")) || {};
  } catch (err) {
    log(`config unreadable (${err.message}), using defaults`);
  }
  return {
    orca: { ...DEFAULTS.orca, ...file.orca },
    proxy: { ...DEFAULTS.proxy, ...file.proxy },
  };
}

// 页面里 fetch 的目标:0.0.0.0 / :: 这类监听地址要换成回环地址
function deriveTranslateUrl({ host, port }) {
  const h = !host || host === "0.0.0.0" || host === "::" ? "127.0.0.1" : host;
  return `http://${h.includes(":") ? `[${h}]` : h}:${port}/translate`;
}

function pollMs() {
  // 下限 200ms:防止误配成 0 把 /json 打爆
  return Math.max(200, Number(cfg.orca.poll_interval_s) * 1000 || DEFAULTS.orca.poll_interval_s * 1000);
}

let cfg = loadConfig();
let translateUrl = deriveTranslateUrl(cfg.proxy);
let pollTimer = null;
let polling = false;
let pollDown = false; // 上一轮轮询是否失败:只在状态翻转时记日志

const targets = new Map(); // target id -> { id, url, wsUrl, ws, pending, dirty }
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

function buildExpression(reinject) {
  const preamble = `window.__BSCFG__ = { translateUrl: ${JSON.stringify(translateUrl)}, reinject: ${reinject} }; window.__BSC_REINJECT__ = ${reinject};`;
  // 每次注入都从磁盘读脚本:热重载后无需重启 daemon
  return `${preamble}\n${fs.readFileSync(INJECT_PATH, "utf8")}`;
}

async function inject(t, reinject) {
  const res = await send(t, "Runtime.evaluate", { expression: buildExpression(reinject), returnByValue: true });
  if (res.exceptionDetails) {
    throw new Error(res.exceptionDetails.exception?.description || res.exceptionDetails.text);
  }
  log(`injected ${t.id}${reinject ? " (reinject)" : ""} -> ${translateUrl}`);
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
    log(`connected ${t.id} ${t.url}`);
    try {
      await send(t, "Runtime.enable");
      await inject(t, false);
    } catch (err) {
      log(`inject failed ${t.id}: ${err.message}`);
    }
  });
  ws.on("error", (err) => log(`socket error ${t.id}: ${err.message}`));
  ws.on("close", () => {
    for (const p of t.pending.values()) p.reject(new Error("socket closed"));
    t.pending.clear();
    if (t.ws !== ws) return;
    t.ws = null;
    t.dirty = true; // 下一轮轮询重连
    log(`disconnected ${t.id}, will reconnect`);
  });
}

async function poll() {
  if (polling) return;
  polling = true;
  let list;
  try {
    const res = await fetch(`${cfg.orca.cdp_url}/json`, { signal: AbortSignal.timeout(POLL_TIMEOUT_MS) });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    list = await res.json();
    if (!Array.isArray(list)) throw new Error("/json returned non-array");
  } catch (err) {
    polling = false;
    // Orca 没开是常态,每轮都记会把 daemon.log 刷爆(2s 一行 ≈ 每天 4 万行)
    if (!pollDown) log(`poll failed: ${err.message} (will keep polling ${cfg.orca.cdp_url})`);
    pollDown = true;
    return;
  }
  polling = false;
  if (pollDown) log(`CDP back at ${cfg.orca.cdp_url}`);
  pollDown = false;

  const pages = list.filter((tg) => tg.type === "page" && tg.webSocketDebuggerUrl);
  const alive = new Set(pages.map((tg) => tg.id));
  for (const info of pages) {
    const t = targets.get(info.id);
    if (!t) {
      const fresh = { id: info.id, url: info.url, wsUrl: info.webSocketDebuggerUrl, ws: null, pending: new Map(), dirty: false };
      targets.set(info.id, fresh);
      log(`target ${info.id} ${info.url}`);
      connect(fresh);
    } else if (t.dirty) {
      t.url = info.url;
      t.wsUrl = info.webSocketDebuggerUrl;
      connect(t);
    }
  }
  for (const [id, t] of targets) {
    if (alive.has(id)) continue;
    const ws = t.ws;
    t.ws = null; // close 回调据此判定是主动关闭,不算意外断线
    if (ws) ws.close();
    targets.delete(id);
    log(`target gone ${id}`);
  }
}

async function heartbeat() {
  for (const t of targets.values()) {
    if (t.ws?.readyState !== WebSocket.OPEN) continue;
    try {
      const res = await send(t, "Runtime.evaluate", { expression: HEARTBEAT_EXPR, returnByValue: true });
      if (res.result?.value) continue;
      log(`heartbeat lost on ${t.id}`);
      await inject(t, true);
    } catch (err) {
      // 导航中会报 context destroyed:不动,下一次心跳再补
      log(`heartbeat failed ${t.id}: ${err.message}`);
    }
  }
}

function reloadAll(reason) {
  const prevUrl = translateUrl;
  cfg = loadConfig();
  translateUrl = deriveTranslateUrl(cfg.proxy);
  clearInterval(pollTimer);
  pollTimer = setInterval(poll, pollMs());
  log(`reloaded ${reason}: translateUrl ${translateUrl}, poll every ${pollMs() / 1000}s`);
  // 只改了与本模块无关的配置项(如 translator.*)时不必重注入,免得页面闪一下
  if (!reason.includes("inject.js") && translateUrl === prevUrl) return;
  for (const t of targets.values()) {
    if (t.ws?.readyState !== WebSocket.OPEN) continue;
    inject(t, true).catch((err) => log(`reinject failed ${t.id}: ${err.message}`));
  }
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

log(`start: cdp ${cfg.orca.cdp_url}, translate ${translateUrl}, config ${CONFIG_PATH}`);
poll();
pollTimer = setInterval(poll, pollMs());
setInterval(heartbeat, HEARTBEAT_MS);
