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

# 页面注入型宿主(Orca / WorkBuddy)要开调试端口:逐个确认端口真的开放(Electron 可主动屏蔽该参数),
# 没开的给出它自己的启动命令。清单来自 config.yaml 的 inject.hosts(与 daemon 读同一处)。
# bash 3.2(macOS 自带)没有关联数组:用 case 给出各宿主的启动命令
launch_cmd() {
  case "$1" in
    orca) echo 'open -a "Orca" --args --remote-debugging-port=9222' ;;
    workbuddy) echo 'WORKBUDDY_REMOTE_DEBUGGING_PORT=9333 open -a WorkBuddy' ;;
    *) echo '见 packages/orca-injector/README.md' ;;
  esac
}
# 端口清单一次取回(每行 "name<TAB>url"),再逐行处理。解析 YAML 在 scripts/hosts.py 里做:
# shell 里嵌 Python 的引号在 macOS 自带的 bash 3.2 下反复出问题;这里只有一次普通调用。
HOSTS="$("$ROOT/.venv/bin/python" "$ROOT/scripts/hosts.py")"
while IFS=$'\t' read -r NAME URL; do
  [[ -z "$NAME" ]] && continue
  CDP_OK=
  for _ in 1 2 3 4 5 6 7 8 9 10; do   # 5s:daemon 自己会持续轮询,这里只是尽早提示;没装的宿主不该让人干等
    curl -sf -m 1 "$URL/json" >/dev/null 2>&1 && { CDP_OK=1; break; }
    sleep 0.5
  done
  if [[ -z "$CDP_OK" ]]; then
    echo "[start] 警告:$NAME 的调试端口未开放(5s 内无响应):$URL" >&2
    echo "[start]       请完全退出 $NAME 后带调试参数冷启动:$(launch_cmd "$NAME")" >&2
    echo "[start]       (daemon 会持续轮询,应用起来后自动注入)" >&2
  fi
done <<< "$HOSTS"

echo "[start] gateway :$GPORT 就绪(适配器只需知道这个地址)"
echo "[start] ui      : http://127.0.0.1:$GPORT/ui(管理界面:看状态、装插件、调显示效果、检索)"
echo "[start] install : python3 scripts/install.py(列出各助手的安装计划;加 --yes 才动手)"
echo "[start] logs    : ./logs.sh tail(全部)/ ./logs.sh errors(只看警告以上)/ ./logs.sh rid <id>(全链路)/ ./logs.sh omp"
echo "[start] orca    : open -a \"Orca\" --args --remote-debugging-port=9222"
echo "[start] workbuddy: WORKBUDDY_REMOTE_DEBUGGING_PORT=9333 open -a WorkBuddy"
echo "[start] omp     : omp install packages/omp-bilingual(一次),之后直接 omp"
echo "[start] hermes  : packages/hermes-bilingual/README.md"
echo "[start] codex   : packages/codex-bilingual/README.md"
echo "[start] claude  : packages/claude-bilingual/README.md"
echo "[start] dsh     : dsh plugin --profile <name> add packages/dsh-bilingual(详见 packages/dsh-bilingual/README.md)"
if [[ "$WITH_PROXY" == 1 ]]; then
  PPORT="$(read_cfg '["proxy"]["port"]')"
  echo "[start] proxy   : :$PPORT(SSE 旁路,OPENAI_BASE_URL=http://127.0.0.1:$PPORT omp)"
fi
wait "${PIDS[@]}"
