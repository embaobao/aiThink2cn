#!/usr/bin/env bash
# Codex `Stop` 钩子端到端检查:真实 Codex TUI(隔离的 CODEX_HOME)+ 假 Responses API 出英文 + 真实翻译内核。
# 零模型成本;翻译走真实免登录通道(联网)。
# 断言:回答后出现「↳ Hook · 译文」、代码块不进译文、译文没进模型历史、也没进落盘会话记录。
#
# 用法:checks/codex-demo.sh
# 环境:BSC_CODEX 指定 codex 可执行文件(默认自动找 ChatGPT 内置的那个:PATH 上的 npm 版可能缺平台依赖跑不起来)。
# 钩子信任:沙箱里用 --dangerously-bypass-hook-trust 跳过(只作用于本次沙箱进程,不替用户信任任何东西)。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
PY="$ROOT/.venv/bin/python"
command -v tmux >/dev/null || { echo "tmux not found: brew install tmux"; exit 2; }
[ -x "$PY" ] || { echo "missing $PY: run uv sync"; exit 2; }
if [[ -z "${BSC_CODEX:-}" ]]; then
	for c in "/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex" "$HOME/.hermes/node/bin/codex"; do
		[[ -x "$c" ]] && { BSC_CODEX="$c"; break; }
	done
fi
[[ -n "${BSC_CODEX:-}" && -x "$BSC_CODEX" ]] || { echo "codex not found (set BSC_CODEX to a working codex binary)"; exit 2; }

OUT="$ROOT/.work/codex-demo"
HOME_DIR="${BSC_CODEX_HOME:-$OUT/home}"
SESSION=bsc-codex-demo
KPORT="${BSC_KERNEL_PORT:-18088}"
UPORT=19098
mkdir -p "$OUT" "$HOME_DIR"
rm -f "$OUT"/requests.log "$OUT"/tui.txt "$OUT"/tui.err

cleanup() {
	tmux kill-session -t "$SESSION" 2>/dev/null || true
	for p in ${KERNEL_PID:-} ${UPSTREAM_PID:-}; do kill "$p" 2>/dev/null || true; done
	for port in "$KPORT" "$UPORT"; do for p in $(lsof -nP -t -iTCP:$port -sTCP:LISTEN 2>/dev/null); do kill "$p" 2>/dev/null || true; done; done
}
trap cleanup EXIT

# ---- 假 Responses API(Codex 0.177+ 只讲这个协议)与翻译内核 ----
BSC_REQUESTS_LOG="$OUT/requests.log" "$PY" checks/codex-demo/fake-responses.py >"$OUT/upstream.log" 2>&1 &
UPSTREAM_PID=$!
sed -e "/^gateway:/,/^policy:/ s/^  port: .*/  port: $KPORT/" -e "s#^  cache_path: .*#  cache_path: $OUT/cache.db#" config.yaml >"$OUT/config-kernel.yaml"
BSC_CONFIG="$OUT/config-kernel.yaml" "$PY" -m bsc_gateway.server >"$OUT/kernel.log" 2>&1 &
KERNEL_PID=$!
for _ in $(seq 1 60); do
	curl -sf -m 1 "http://127.0.0.1:$KPORT/healthz" >/dev/null 2>&1 && curl -sf -m 1 "http://127.0.0.1:$UPORT/v1/models" >/dev/null 2>&1 && break
	sleep 0.25
done
curl -sf -m 1 "http://127.0.0.1:$KPORT/healthz" >/dev/null || { echo "[FAIL] 内核没起来(见 $OUT/kernel.log)"; exit 1; }

# ---- 沙箱 CODEX_HOME:模型端点指向假上游,登记钩子 ----
cat >"$HOME_DIR/config.toml" <<EOF
# 沙箱专用:指向本地假 Responses API。只在 CODEX_HOME 指向本目录时生效。
model = "mock"
model_provider = "bsc-demo"

[model_providers.bsc-demo]
name = "BSC Demo (fake Responses API)"
base_url = "http://127.0.0.1:$UPORT/v1"
wire_api = "responses"
EOF
mkdir -p "$HOME_DIR/bsc-bilingual"
cp packages/codex-bilingual/stop_hook.py "$HOME_DIR/bsc-bilingual/stop_hook.py"
cp packages/codex-bilingual/_bsc_kit.py "$HOME_DIR/bsc-bilingual/_bsc_kit.py" # 钩子 import 同目录的 _bsc_kit:少这个文件钩子一启动就 ModuleNotFoundError(被兜底静默接住,表现为"没有译文")
cp packages/codex-bilingual/hooks.json "$HOME_DIR/hooks.json"
# 部署完整性:钩子 import 同目录的 _bsc_kit。少一个文件时钩子会被自己的兜底静默接住,表现为"没有译文"而不是报错,
# 所以在这里显式挡住(端到端检查要测的必须是能跑起来的部署)
for f in stop_hook.py _bsc_kit.py; do
	[[ -f "$HOME_DIR/bsc-bilingual/$f" ]] || { echo "[FAIL] 沙箱钩子目录缺 $HOME_DIR/bsc-bilingual/$f"; exit 1; }
done
BSC_GATEWAY_URL="http://127.0.0.1:1" "$PY" -c 'import importlib.util,sys; spec=importlib.util.spec_from_file_location("h", sys.argv[1]); m=importlib.util.module_from_spec(spec); spec.loader.exec_module(m); sys.exit(0 if hasattr(m, "kit") else 1)' "$HOME_DIR/bsc-bilingual/stop_hook.py" \
	|| { echo "[FAIL] 沙箱里的钩子 import 不到 _bsc_kit(见 README 的安装步骤:两个文件要一起拷)"; exit 1; }

# ---- 真实 TUI:发一句,等回答 + 钩子 ----
# 全新沙箱还没有 sessions 目录:find 会非零退出,pipefail 下整条管道失败、set -e 直接退出。目录不存在就是 0 个。
SESSIONS_BEFORE=0
[[ -d "$HOME_DIR/sessions" ]] && SESSIONS_BEFORE=$(find "$HOME_DIR/sessions" -name 'rollout-*.jsonl' | wc -l | tr -d ' ')
tmux kill-session -t "$SESSION" 2>/dev/null || true
tmux new-session -d -s "$SESSION" -x 120 -y 45 -c "$OUT" "CODEX_HOME='$HOME_DIR' BSC_CODEX_HOOK='$HOME_DIR/bsc-bilingual/stop_hook.py' BSC_GATEWAY_URL='http://127.0.0.1:$KPORT' TERM=xterm-256color '$BSC_CODEX' --dangerously-bypass-hook-trust -s read-only 2>'$OUT/tui.err'; sleep 900"
sleep 6
# 全新 home 首次启动会弹「Trust this folder?」(决定保存在沙箱里);之后才是输入框
tmux capture-pane -p -t "$SESSION" | grep -q 'Trust and continue' && { tmux send-keys -t "$SESSION" Enter; sleep 5; }
tmux send-keys -t "$SESSION" -l "say hi"; sleep 0.5; tmux send-keys -t "$SESSION" Enter
for _ in $(seq 1 40); do
	sleep 1
	tmux capture-pane -p -t "$SESSION" >"$OUT/tui.txt"
	grep -q '↳ Hook ·' "$OUT/tui.txt" && break
done
sleep 1
tmux capture-pane -p -t "$SESSION" >"$OUT/tui.txt"
echo "===== TUI ====="; sed '/^[[:space:]]*$/d' "$OUT/tui.txt" | tail -22 | cut -c1-116
"$PY" checks/codex-demo/inspect-session.py "$HOME_DIR/sessions" "$SESSIONS_BEFORE" >"$OUT/session-check.txt" 2>&1 || true
echo "===== session transcript ====="; cat "$OUT/session-check.txt" | cut -c1-140

# ---- 断言(实现在 checks/codex-demo/assert.py:shell 里不内嵌 Python) ----
"$PY" checks/codex-demo/assert.py "$OUT" "$HOME_DIR/sessions" "$SESSIONS_BEFORE" "$KPORT"
