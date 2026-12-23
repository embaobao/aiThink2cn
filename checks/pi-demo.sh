#!/usr/bin/env bash
# pi 插件端到端检查:真实 pi TUI(隔离 agent 目录)+ 假上游出英文 + 真实翻译内核(默认免登录)。
# 零模型成本;翻译会打外网(免登录公共翻译)。断言在 checks/pi-demo/assert.py。
# 用法:checks/pi-demo.sh;BSC_PI 指定 pi 可执行文件。需要 tmux。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
. "$ROOT/checks/lib.sh"  # start_gateway / stop_gateway:Rust 网关
PI_BIN="${BSC_PI:-$(command -v pi || true)}"
[ -n "$PI_BIN" ] || { echo "pi not found in PATH (set BSC_PI)"; exit 2; }
command -v tmux >/dev/null || { echo "tmux not found: brew install tmux"; exit 2; }
OUT="$ROOT/.work/pi-demo"
SESSION=tcn-pi-demo
KPORT="${BSC_KERNEL_PORT:-18090}"  # 18090:与 omp-demo(18085)、omp-display(18086)、hermes(18087)、codex(18088)、dsh(18089)错开
UPORT=19097                         # 上游同理:omp 19095、hermes 19096、codex 19098
mkdir -p "$OUT"

cleanup() {
	tmux kill-session -t "$SESSION" 2>/dev/null || true
	for p in ${UPSTREAM_PID:-}; do kill "$p" 2>/dev/null || true; done
	for p in $(lsof -nP -t -iTCP:$UPORT -sTCP:LISTEN 2>/dev/null); do kill "$p" 2>/dev/null || true; done
}

# 网关:只换端口和缓存位置;插件目录用仓库自带的,这样 pi 这条线路是登记过的(断言要查归属)
start_gateway "$OUT" "$KPORT" "$ROOT/plugins" || exit 1
# 假上游:复用 omp-demo 的那份(OpenAI 兼容 SSE,把收到的请求记进 requests.log)
BSC_FAKE_UPSTREAM_PORT=$UPORT BSC_REQUESTS_LOG="$OUT/requests.log" python3 checks/omp-demo/fake-upstream.py >"$OUT/upstream.log" 2>&1 &
UPSTREAM_PID=$!

TCN_GATEWAY_URL="http://127.0.0.1:$KPORT" BSC_FAKE_UPSTREAM_PORT=$UPORT BSC_PI="$PI_BIN" \
	python3 checks/pi-demo/demo.py >"$OUT/run.log" 2>&1 || { echo "FAIL demo driver exited non-zero"; tail -20 "$OUT/run.log"; exit 1; }
cat "$OUT/run.log"

python3 checks/pi-demo/assert.py "$OUT" "$KPORT"
