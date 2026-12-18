#!/usr/bin/env bash
# Hermes 插件端到端检查:真实 Hermes TUI(隔离的 HERMES_HOME)+ 假上游出英文 + 真实翻译内核。
# 零模型成本;翻译走真实免登录通道(联网)。断言:回答后出现译文卡片、代码块不进译文、译文不进模型历史。
#
# 用法:checks/hermes-demo.sh [准备沙箱时额外等待秒数]
# 环境:BSC_HERMES 指定 hermes 可执行文件;BSC_HERMES_HOME 指定已准备好的沙箱 home(默认 .work/hermes-demo/home)。
# 首次会在沙箱里复制一份 Hermes 运行时(约 1.4G,2 分钟左右),并在沙箱里启用插件、授予 conversation.cards。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
PY="$ROOT/.venv/bin/python"
HERMES="${BSC_HERMES:-$(command -v hermes || true)}"
command -v tmux >/dev/null || { echo "tmux not found: brew install tmux"; exit 2; }
[ -n "$HERMES" ] || { echo "hermes not found in PATH (set BSC_HERMES)"; exit 2; }
[ -x "$PY" ] || { echo "missing $PY: run uv sync"; exit 2; }

HOME_DIR="${BSC_HERMES_HOME:-$ROOT/.work/hermes-demo/home}"
OUT="$ROOT/.work/hermes-demo"
SESSION=bsc-hermes-demo
KPORT="${BSC_KERNEL_PORT:-18087}"  # 18087:与 omp-display.sh 的 18086 错开
UPORT=19096
mkdir -p "$OUT"
rm -f "$OUT"/*.log "$OUT"/requests.log 2>/dev/null || true

cleanup() {
	tmux kill-session -t "$SESSION" 2>/dev/null || true
	tmux kill-session -t "$SESSION-grant" 2>/dev/null || true
	for p in ${KERNEL_PID:-} ${UPSTREAM_PID:-}; do kill "$p" 2>/dev/null || true; done
	for port in "$KPORT" "$UPORT"; do for p in $(lsof -nP -t -iTCP:$port -sTCP:LISTEN 2>/dev/null); do kill "$p" 2>/dev/null || true; done; done
	# Hermes 的 gateway 是 TUI 另起的子进程,TUI 退出后它还会 idle 一会儿;不清掉,下一次运行会因「已有 gateway」拒绝启动。
	# 只认沙箱 home 起的那个(按命令行形态 + 不属于用户自己的 supervised gateway)。绝不用 `hermes gateway stop`:
	# HERMES_HOME 隔离不了 gateway 的控制通道,那条命令看到的是用户真实的 gateway。
	for p in $(pgrep -f 'hermes_cli.main --profile default gateway run --quiet --idle-exit' 2>/dev/null); do kill "$p" 2>/dev/null || true; done
}
trap cleanup EXIT

# ---- 假上游(OpenAI 兼容,固定英文回复;与 omp-demo.sh 共用同一份源码,用环境变量错开端口和日志)与翻译内核 ----
BSC_FAKE_UPSTREAM_PORT="$UPORT" BSC_REQUESTS_LOG="$OUT/requests.log" "$PY" checks/omp-demo/fake-upstream.py >"$OUT/upstream.log" 2>&1 &
UPSTREAM_PID=$!
sed -e "/^gateway:/,/^policy:/ s/^  port: .*/  port: $KPORT/" -e "s#^  cache_path: .*#  cache_path: $OUT/cache.db#" config.yaml >"$OUT/config-kernel.yaml"
BSC_CONFIG="$OUT/config-kernel.yaml" "$PY" -m bsc_gateway.server >"$OUT/kernel.log" 2>&1 &
KERNEL_PID=$!
for _ in $(seq 1 60); do
	curl -sf -m 1 "http://127.0.0.1:$KPORT/healthz" >/dev/null 2>&1 && curl -sf -m 1 "http://127.0.0.1:$UPORT/v1/models" >/dev/null 2>&1 && break
	sleep 0.25
done
curl -sf -m 1 "http://127.0.0.1:$KPORT/healthz" >/dev/null || { echo "[FAIL] 内核没起来(见 $OUT/kernel.log)"; exit 1; }

# ---- 沙箱:首次准备运行时,启用插件并授予能力(都只写沙箱 home) ----
if [[ ! -f "$HOME_DIR/config.yaml" ]]; then
	mkdir -p "$HOME_DIR/plugins"
	cp -R packages/hermes-bilingual "$HOME_DIR/plugins/hermes-bilingual"
	echo "[hermes-demo] 首次:在沙箱里准备 Hermes 运行时(约 2 分钟)…"
	HERMES_HOME="$HOME_DIR" timeout 600 "$HERMES" plugins list >/dev/null 2>&1 || { echo "[FAIL] 沙箱准备失败"; exit 1; }
fi
rm -r "$HOME_DIR/plugins/hermes-bilingual" 2>/dev/null; cp -R packages/hermes-bilingual "$HOME_DIR/plugins/hermes-bilingual"
if ! grep -q 'conversation.cards' "$HOME_DIR/config.yaml" 2>/dev/null; then
	tmux new-session -d -s "$SESSION-grant" -x 120 -y 45 "HERMES_HOME='$HOME_DIR' '$HERMES' plugins enable hermes-bilingual 2>&1; sleep 30"
	# 能力只能在交互终端授予(fail closed)。提示什么时候弹出取决于 Hermes 冷启动快慢:等它真的出现再答 y
	for _ in $(seq 1 180); do
		tmux capture-pane -t "$SESSION-grant" -p 2>/dev/null | grep -q -i 'grant' && break
		sleep 1
	done
	tmux send-keys -t "$SESSION-grant" y Enter 2>/dev/null || true
	for _ in $(seq 1 20); do
		grep -q 'conversation.cards' "$HOME_DIR/config.yaml" 2>/dev/null && break
		sleep 0.5
	done
	tmux kill-session -t "$SESSION-grant" 2>/dev/null || true
fi
grep -q 'conversation.cards' "$HOME_DIR/config.yaml" || { echo "[FAIL] 沙箱里没授予 conversation.cards(见 $HOME_DIR/config.yaml)"; exit 1; }
# 沙箱的模型端点:指向假上游(沙箱配置原本没有 model 段)
if ! grep -q '^providers:' "$HOME_DIR/config.yaml"; then
	"$PY" - "$HOME_DIR/config.yaml" "$UPORT" <<'EOF'
import sys, pathlib
p = pathlib.Path(sys.argv[1]); s = p.read_text(encoding="utf-8")
block = f"""model:
  default: bsc-demo/mock
  provider: bsc-demo
  api_mode: chat_completions
providers:
  bsc-demo:
    api_key: demo
    api_mode: chat_completions
    base_url: http://127.0.0.1:{sys.argv[2]}/v1
    default_model: bsc-demo/mock
    discover_models: false
"""
p.write_text(block + s, encoding="utf-8")
EOF
fi

# ---- 真实 TUI:发一句,等回答 + 卡片 ----
tmux kill-session -t "$SESSION" 2>/dev/null || true
AGENT="$OUT/agent-this-run.log"  # 只看本次运行新增的日志行:沙箱 home 的 agent.log 是跨运行累积的
AGENT_FULL="$HOME_DIR/logs/agent.log"
AGENT_START=$(( $(wc -l <"$AGENT_FULL" 2>/dev/null || echo 0) + 1 ))
tmux new-session -d -s "$SESSION" -x 120 -y 48 -c "$OUT" "HERMES_HOME='$HOME_DIR' BSC_GATEWAY_URL='http://127.0.0.1:$KPORT' TERM=xterm-256color '$HERMES' chat 2>'$OUT/tui.err'; sleep 900"
sleep 10
# 全新 home 首次启动会弹遥测选择(默认 No thanks 已选中)与提示;回车关掉,再发提示词
tmux send-keys -t "$SESSION" Enter; sleep 2
tmux send-keys -t "$SESSION" Enter; sleep 2
tmux send-keys -t "$SESSION" -l "say hi"; sleep 0.5; tmux send-keys -t "$SESSION" Enter; sleep 1.5; tmux send-keys -t "$SESSION" Enter
slice() { tail -n +"$AGENT_START" "$AGENT_FULL" 2>/dev/null || true; }
for _ in $(seq 1 40); do
	sleep 1
	slice | grep -q 'bilingual.card.posted\|bilingual.card.skipped' && break
done
sleep 3  # 卡片入队后 TUI 要重画一次才上屏
slice >"$AGENT"
tmux capture-pane -p -t "$SESSION" >"$OUT/tui.txt"
echo "===== TUI ====="; sed '/^[[:space:]]*$/d' "$OUT/tui.txt" | tail -34 | cut -c1-118
echo "===== plugin log (this run) ====="; grep 'bilingual' "$AGENT" | tail -10 | cut -c1-170

# ---- 断言 ----
fail=0
check() { # check <描述> <python 代码> <参数...>:用 python 跑断言,按退出码判定
	local desc="$1" code="$2"; shift 2
	if "$PY" -c "$code" "$@" >/dev/null 2>&1; then echo "[PASS] $desc"; else echo "[FAIL] $desc"; fail=1; fi
}
check "卡片投递成功(post_card ok=True)" 'import sys; t=open(sys.argv[1]).read(); sys.exit(not ("bilingual.card.posted" in t and "ok=True" in t))' "$AGENT"
check "插件确实在本次运行里触发了钩子(有 translate.request)" 'import sys; sys.exit("bilingual.translate.request" not in open(sys.argv[1]).read())' "$AGENT"
check "没有 no_conversation 拒绝" 'import sys; sys.exit("no_conversation" in open(sys.argv[1]).read())' "$AGENT"
check "TUI 里出现了中文译文(回答之后有汉字行)" 'import sys; t=open(sys.argv[1]).read(); sys.exit(not any("\u4e00"<=c<="\u9fff" for c in t))' "$OUT/tui.txt"
check "译文里有回答段落的翻译(不是只有中文提示)" 'import sys,re; t=open(sys.argv[1]).read(); sys.exit(not re.search(r"[\u4e00-\u9fff]{6,}", t))' "$OUT/tui.txt"
check "发给模型的历史里助手消息无汉字" 'import json,sys; reqs=[json.loads(l) for l in open(sys.argv[1])]; han=sum(1 for r in reqs for m in r["messages"] if m["role"]=="assistant" and any("\u4e00"<=c<="\u9fff" for c in (m["content"] or ""))); sys.exit(not (reqs and han==0))' "$OUT/requests.log"
check "请求被处理(至少一次对话)" 'import sys; sys.exit(sum(1 for _ in open(sys.argv[1]))<1)' "$OUT/requests.log"
exit $fail
