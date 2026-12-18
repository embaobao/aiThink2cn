#!/usr/bin/env bash
# Bilingual-Sidecar 一键启动:翻译网关(微内核,:18080)+ Orca CDP 注入守护进程。
# 适配器(omp / Hermes / Codex / Orca)各自装进宿主,启动后只向网关要策略、调 /translate。
# 可选:./start.sh --with-proxy 额外起 OpenAI / Anthropic 协议的 SSE 旁路代理(:18081,给没有原生插件的 CLI 用)。
# Ctrl+C 优雅退出;日志在 logs/,SQLite 缓存库在 data/。
set -euo pipefail
cd "$(dirname "$0")"
ROOT="$PWD"
WITH_PROXY=0
[[ "${1:-}" == "--with-proxy" ]] && WITH_PROXY=1

export BSC_CONFIG="${BSC_CONFIG:-$ROOT/config.yaml}"
mkdir -p logs data

# --- 首跑依赖:uv workspace(根 .venv)+ npm workspaces(根 node_modules)---
if [[ ! -x "$ROOT/.venv/bin/python" ]]; then
  echo "[start] 首跑:uv sync(workspace 成员可编辑安装)..."
  uv sync
fi
if [[ ! -d "$ROOT/node_modules" ]]; then
  echo "[start] 首跑:npm install(workspaces)..."
  npm install --no-audit --no-fund
fi

read_cfg() { "$ROOT/.venv/bin/python" -c 'import os,yaml,sys;from pathlib import Path;print(yaml.safe_load(Path(os.environ["BSC_CONFIG"]).read_text())'"$1"')'; }
GPORT="$(read_cfg '["gateway"]["port"]')"

# 日志由各组件自己写(统一 JSON 行 + 轮转,见 config.yaml 的 log 段):网关 → logs/bsc.log,daemon → logs/daemon.log。
# 这里不重定向文件;>/dev/null 只丢掉前台 stderr 的简短格式(想前台看就去掉)。
PIDS=()
"$ROOT/.venv/bin/bsc-gateway" >/dev/null 2>&1 &
PIDS+=($!)
if [[ "$WITH_PROXY" == 1 ]]; then
  "$ROOT/.venv/bin/bsc-proxy" >/dev/null 2>&1 &
  PIDS+=($!)
fi
node packages/orca-injector/daemon.js >/dev/null 2>&1 &
PIDS+=($!)

cleanup() {
  [[ -n "${_DONE:-}" ]] && return
  _DONE=1
  trap - INT TERM EXIT
  kill "${PIDS[@]}" 2>/dev/null || true
  wait "${PIDS[@]}" 2>/dev/null || true
  echo "[start] stopped (pids: ${PIDS[*]})."
}
trap cleanup INT TERM EXIT

for _ in $(seq 1 50); do
  curl -sf "http://127.0.0.1:$GPORT/healthz" >/dev/null 2>&1 && break
  sleep 0.2
done
if ! curl -sf "http://127.0.0.1:$GPORT/healthz" >/dev/null 2>&1; then
  echo "[start] 网关未就绪;logs/bsc.log 末尾:" >&2
  tail -20 logs/bsc.log >&2
  exit 1
fi

# --- 提案 #7:确认 Orca CDP 端口真的开放(Electron 可主动屏蔽该参数)---
CDP_URL="$(read_cfg '["orca"]["cdp_url"]')"
CDP_OK=
for _ in $(seq 1 30); do
  curl -sf -m 1 "$CDP_URL/json" >/dev/null 2>&1 && { CDP_OK=1; break; }
  sleep 0.5
done
if [[ -z "$CDP_OK" ]]; then
  echo "[start] 警告:$CDP_URL 未开放(15s 内无响应)。Orca 可能未带调试参数启动," >&2
  echo "[start]       或屏蔽了该参数。请完全退出 Orca 后冷启动:" >&2
  echo "[start]       open -a \"Orca\" --args --remote-debugging-port=9222" >&2
  echo "[start]       (daemon 会持续轮询,Orca 起来后自动注入。)" >&2
fi

echo "[start] gateway :$GPORT 就绪(适配器只需知道这个地址)"
echo "[start] logs    : ./logs.sh tail(全部)/ ./logs.sh errors(只看警告以上)/ ./logs.sh rid <id>(全链路)/ ./logs.sh omp"
echo "[start] orca    : open -a \"Orca\" --args --remote-debugging-port=9222"
echo "[start] omp     : omp install packages/omp-bilingual(一次),之后直接 omp"
echo "[start] hermes  : packages/hermes-bilingual/README.md"
echo "[start] codex   : packages/codex-bilingual/README.md"
if [[ "$WITH_PROXY" == 1 ]]; then
  PPORT="$(read_cfg '["proxy"]["port"]')"
  echo "[start] proxy   : :$PPORT(SSE 旁路,OPENAI_BASE_URL=http://127.0.0.1:$PPORT omp)"
fi
wait "${PIDS[@]}"
