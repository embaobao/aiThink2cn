#!/usr/bin/env bash
# tcn 一键启动:翻译网关(Rust 二进制 tcn-gateway,默认 :18080)+ 页面注入 daemon(Orca / WorkBuddy)。
# 适配器(omp / Hermes / Codex / Claude / dsh / Orca)各自装进宿主,启动后只向网关要配置、调 /translate。
# 配置是仓库根的 config.json5:没有就用网关内置的默认值;要改就先生成带注释的完整版:
#   ./target/release/tcn-gateway --write-defaults config.json5
# 两个进程的日志直接打在终端(daemon 另写 logs/daemon.log)。Ctrl+C 优雅退出。
set -euo pipefail
cd "$(dirname "$0")"
ROOT="$PWD"
GW="$ROOT/target/release/tcn-gateway"

# --- 首跑依赖:Rust 工具链(release 构建)+ npm workspaces(根 node_modules,daemon 要用 ws)---
if [[ ! -x "$GW" ]]; then
  echo "[start] 首跑:cargo build --release -p tcn-gateway ..."
  cargo build --release -p tcn-gateway
fi
if [[ ! -d "$ROOT/node_modules" ]]; then
  echo "[start] 首跑:npm install(workspaces)..."
  npm install --no-audit --no-fund
fi

# 网关端口 = 配置文件里的 gateway.port(文件里只有这一个 port),没有配置文件就是默认的 18080。
# 配置是 JSON5(带注释、尾逗号),shell 里不解析:只取第一个 `port: <数字>`
PORT=18080
CFG="${TCN_CONFIG:-$ROOT/config.json5}"   # 与网关认同一个变量(相对路径相对仓库根:上面已经 cd 进来了)
if [[ -f "$CFG" ]]; then
  PORT="$(node -e 'const m = require("fs").readFileSync(process.argv[1], "utf8").match(/\bport\s*:\s*(\d+)/); if (m) console.log(m[1])' "$CFG")"
  [[ -n "$PORT" ]] || PORT=18080
fi
# daemon 唯一要从外部知道的是网关地址(其余配置它向网关要);用户显式给了地址就不动
export TCN_GATEWAY_URL="${TCN_GATEWAY_URL:-http://127.0.0.1:$PORT}"

PIDS=()
"$GW" &
PIDS+=($!)
node packages/orca-injector/daemon.js &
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

for _ in $(seq 1 50); do   # 10s
  curl -sf -m 1 "http://127.0.0.1:$PORT/healthz" >/dev/null 2>&1 && break
  # 网关进程没了(多半是端口被占)就别干等:它已经在终端上说明了原因
  kill -0 "${PIDS[0]}" 2>/dev/null || { echo "[start] 网关没起来(见上面的输出)" >&2; exit 1; }
  sleep 0.2
done
if ! curl -sf -m 1 "http://127.0.0.1:$PORT/healthz" >/dev/null 2>&1; then
  echo "[start] 网关 10 秒内没就绪" >&2
  exit 1
fi

# 页面注入型宿主(Orca / WorkBuddy)要开调试端口:逐个确认端口真的开放(Electron 可主动屏蔽该参数),
# 没开的给出它自己的启动命令。清单来自网关下发的 inject.hosts(daemon 轮询的就是这一份)。
# bash 3.2(macOS 自带)没有关联数组:用 case 给出各宿主的启动命令
launch_cmd() {
  case "$1" in
    orca) echo 'open -a "Orca" --args --remote-debugging-port=9222' ;;
    workbuddy) echo 'WORKBUDDY_REMOTE_DEBUGGING_PORT=9333 open -a WorkBuddy' ;;
    *) echo '见 packages/orca-injector/README.md' ;;
  esac
}
while IFS=$'\t' read -r NAME URL; do
  [[ -z "$NAME" ]] && continue
  CDP_OK=
  for _ in 1 2 3 4 5 6 7 8 9 10; do   # 5s:daemon 自己会持续轮询,这里只是尽早提示;没装的宿主不该让人干等
    curl -sf -m 1 "$URL/json" >/dev/null 2>&1 && { CDP_OK=1; break; }
    sleep 0.5
  done
  if [[ -z "$CDP_OK" ]]; then
    echo "[start] 提示:$NAME 的调试端口未开放(5s 内无响应):$URL" >&2
    echo "[start]       完全退出 $NAME 后带调试参数冷启动:$(launch_cmd "$NAME")" >&2
    echo "[start]       (daemon 会持续轮询,应用起来后自动注入)" >&2
  fi
done < <(curl -sf -m 3 "http://127.0.0.1:$PORT/config" 2>/dev/null | node -e 'let s = ""; process.stdin.on("data", (d) => (s += d)).on("end", () => { try { for (const h of JSON.parse(s).inject.hosts) console.log(h.name + "\t" + h.cdp_url); } catch {} })')

echo "[start] gateway :$PORT 就绪(适配器只需知道这个地址:环境变量 TCN_GATEWAY_URL,默认 http://127.0.0.1:$PORT)"
echo "[start] ui      : http://127.0.0.1:$PORT/ui(管理界面:状态、插件、记录检索、试译、显示设置)"
echo "[start] install : python3 scripts/install.py(列出各助手的安装计划;加 --yes 才动手)"
echo "[start] orca    : open -a \"Orca\" --args --remote-debugging-port=9222"
echo "[start] workbuddy: WORKBUDDY_REMOTE_DEBUGGING_PORT=9333 open -a WorkBuddy"
echo "[start] omp     : omp install packages/omp-bilingual(一次),之后直接 omp"
echo "[start] hermes  : packages/hermes-bilingual/README.md"
echo "[start] codex   : packages/codex-bilingual/README.md"
echo "[start] claude  : packages/claude-bilingual/README.md"
echo "[start] dsh     : dsh plugin --profile <name> add packages/dsh-bilingual(详见 packages/dsh-bilingual/README.md)"
wait "${PIDS[@]}"
