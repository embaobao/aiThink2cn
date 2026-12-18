#!/usr/bin/env bash
# omp 扩展端到端检查:真实 omp TUI(隔离配置目录) + 假上游出英文 + 真实翻译内核(默认免登录)。
# 零模型成本;翻译会打外网(免登录公共翻译)。断言:译文出现、代码块原样、译文没进模型历史。
# 用法:checks/omp-demo.sh [抓屏步骤串,默认两轮对话];BSC_OMP 指定 omp 可执行文件。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
PY="$ROOT/.venv/bin/python"
command -v omp >/dev/null || { echo "omp not found in PATH (set BSC_OMP)"; exit 2; }
command -v tmux >/dev/null || { echo "tmux not found: brew install tmux"; exit 2; }
[ -x "$PY" ] || { echo "missing $PY: run uv sync"; exit 2; }
STEPS="${1:-wait:8,key:Escape,wait:1,type:hi,key:Enter,wait:22,capture:1,wait:2,type:and_now_check_the_browser,key:Enter,wait:24,capture:2}"
OUT="$ROOT/.work/omp-demo"
mkdir -p "$OUT"
rm -f "$OUT/requests.log"
PORT="${BSC_KERNEL_PORT:-18085}"

# 翻译网关(微内核):仓库默认配置(零配置 = 免登录翻译),只换 gateway 段的端口和缓存位置,避免和 ./start.sh 的 18080 抢
sed -e "/^gateway:/,/^policy:/ s/^  port: .*/  port: $PORT/" -e "s#^  cache_path: .*#  cache_path: $OUT/cache.db#" config.yaml >"$OUT/config-check.yaml"
BSC_CONFIG="$OUT/config-check.yaml" "$PY" -m bsc_gateway.server >"$OUT/kernel.log" 2>&1 &
KERNEL=$!
cleanup() {
	kill "$KERNEL" 2>/dev/null || true
	wait "$KERNEL" 2>/dev/null || true
	tmux kill-session -t bsc-omp-demo 2>/dev/null || true
}
trap cleanup EXIT
for _ in $(seq 1 50); do
	curl -sf -m 1 "http://127.0.0.1:$PORT/healthz" >/dev/null 2>&1 && break
	sleep 0.2
done
curl -sf -m 1 "http://127.0.0.1:$PORT/healthz" >/dev/null || { echo "FAIL kernel did not start (see $OUT/kernel.log)"; exit 1; }

BSC_KERNEL_PORT="$PORT" "$PY" checks/omp-demo/demo.py "$STEPS" >"$OUT/run.log" 2>&1 || { echo "FAIL demo driver exited non-zero"; tail -20 "$OUT/run.log"; exit 1; }
cat "$OUT/run.log"

# ---- 断言 ----
fail=0
check() { # check <描述> <python 表达式文件路径>...:用 python 跑断言,按它的退出码判定
	# 不能写 "$2":那只会按命令名解析出 PATH 上的外部命令(本机有 ~/.local/bin/q),断言形同虚设
	local desc="$1" code="$2"
	shift 2
	if "$PY" -c "$code" "$@" >/dev/null 2>&1; then echo "[PASS] $desc"; else echo "[FAIL] $desc"; fail=1; fi
}
# 正文译文是引用块(终端里显示为 ▏ [译] …);思考译文行是 │ 译 …
check "正文段落下出现 [译] 译文" 'import sys; t=open(sys.argv[1]).read(); sys.exit(not any("[译]" in l and any("\u4e00"<=c<="\u9fff" for c in l) for l in t.splitlines()))' "$OUT/capture-1.txt"
check "思考块下出现思考译文" 'import sys,re; t=open(sys.argv[1]).read(); sys.exit(not any(re.search(r"[│>] 译 ", l) and any("\u4e00"<=c<="\u9fff" for c in l) for l in t.splitlines()))' "$OUT/capture-1.txt"
check "代码块原样(keep_me_intact 未被翻译)" 'import sys; t=open(sys.argv[1]).read(); sys.exit("keep_me_intact" not in t)' "$OUT/capture-1.txt"
check "译文未进入发给模型的历史(助手消息里无汉字)" 'import json,sys; reqs=[json.loads(l) for l in open(sys.argv[1])]; han=sum(1 for r in reqs for m in r["messages"] if m["role"]=="assistant" and any("\u4e00"<=c<="\u9fff" for c in (m["content"] or ""))); sys.exit(not (len(reqs)>=2 and han==0))' "$OUT/requests.log"
check "至少两轮对话都发了请求" 'import json,sys; sys.exit(sum(1 for l in open(sys.argv[1]))<2)' "$OUT/requests.log"
check "扩展加载无报错(omp stderr 无 Failed to load)" 'import sys; t=open(sys.argv[1]).read() if __import__("os").path.exists(sys.argv[1]) else ""; sys.exit("Failed to load" in t or "error" in t.lower())' "$OUT/omp.err"
# 日志:扩展走 omp 官方通道 pi.logger(JSON 行,~/.omp/logs/omp.<日期>.<pid>.log),消息带 bsc. 前缀
OMP_LOG="$("$PY" -c '
import glob, os, sys
pids = open(sys.argv[1]).read().split()
logs = [p for p in glob.glob(os.path.expanduser("~/.omp/logs/omp.*.log")) if any(p.endswith(f".{pid}.log") for pid in pids)]
print(logs[0] if logs else "")' "$OUT/omp.pid")"
if [ -z "$OMP_LOG" ]; then
	echo "[FAIL] 找到本次 omp 的日志文件(omp.<日期>.<pid>.log)"
	fail=1
	exit $fail
fi
cp "$OMP_LOG" "$OUT/omp.log"
check "扩展日志进了 omp 官方日志(bsc.* JSON 行)" 'import json,sys; rows=[json.loads(l) for l in open(sys.argv[1]) if l.startswith("{")]; sys.exit(not any(str(r.get("message","")).startswith("bsc.loaded") for r in rows))' "$OUT/omp.log"
check "每条翻译请求都有配对结果(request ↔ ok/empty/failed,靠 rid)" '
import json, sys
rows = [json.loads(l) for l in open(sys.argv[1]) if l.startswith("{")]
msg = lambda r: str(r.get("message", ""))
reqs = {r.get("rid") for r in rows if msg(r) == "bsc.translate.request"}
ends = {r.get("rid") for r in rows if msg(r).startswith("bsc.translate.") and msg(r) != "bsc.translate.request"}
sys.exit(not (reqs and reqs <= ends))' "$OUT/omp.log"
check "请求日志带 sessionId 与 rid(可与内核日志对账)" '
import json, sys
rows = [json.loads(l) for l in open(sys.argv[1]) if l.startswith("{")]
r = [x for x in rows if x.get("message") == "bsc.translate.request"]
sys.exit(not (r and all(x.get("sessionId") and x.get("rid") for x in r)))' "$OUT/omp.log"
exit $fail
