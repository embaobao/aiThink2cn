#!/usr/bin/env bash
# omp 显示配置 / 快速跳转端到端检查:真实 omp TUI + 假上游 + 真实翻译内核。
# 每组用例 = 一份 display/links 配置 + 一段带链接的回答;断言在 checks/omp-display-assert.py(shell 里不内嵌 Python)。
# 依赖 checks/omp-demo.sh 先通过(同一套隔离 omp 配置目录)。翻译打外网(免登录公共翻译)。
# 用法:checks/omp-display.sh
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
PY="$ROOT/.venv/bin/python"
OUT="$ROOT/.work/omp-display"
mkdir -p "$OUT"
GW=18086
UP=19095  # 必须与 checks/omp-demo/agent/models.yml 的 baseUrl 一致,否则 omp 连的是别的上游
EXTRA='See https://github.com/embaobao/aiThink2cn/pull/7 for the details, and issue #42 tracks the rest in packages/omp-bilingual/index.ts:12.'
fail=0
kill_port() { for p in $(lsof -nP -iTCP:"$1" -sTCP:LISTEN -t 2>/dev/null | sort -u); do kill "$p" 2>/dev/null || true; done; }
cleanup() {
	kill_port "$GW"; kill_port "$UP"
	tmux kill-session -t bsc-omp-demo 2>/dev/null || true
}
trap cleanup EXIT

run_case() { # run_case <用例名> <display 行内 yaml> <links 行内 yaml> <环境变量 KEY=VAL,...>
	local case="$1" disp="$2" links="$3" envs="$4"
	kill_port "$GW"; kill_port "$UP"; tmux kill-session -t bsc-omp-demo 2>/dev/null
	sleep 0.3
	cat >"$OUT/config-$case.yaml" <<YAML
gateway: {host: 127.0.0.1, port: $GW}
policy: {min_chars: 6, min_words: 2, han_run: 4, word_run: 3}
display: {$disp}
links: {$links}
translator: {cache_path: $OUT/cache.db, free: true}
log: {dir: $OUT/logs, console: false}
YAML
	BSC_CONFIG="$OUT/config-$case.yaml" "$PY" -m bsc_gateway.server >"$OUT/kernel-$case.log" 2>&1 &
	BSC_FAKE_UPSTREAM_PORT=$UP BSC_REQUESTS_LOG="$OUT/requests.log" BSC_FAKE_EXTRA_PARA="$EXTRA" "$PY" checks/omp-demo/fake-upstream.py >"$OUT/upstream-$case.log" 2>&1 &
	for _ in $(seq 1 50); do curl -sf -m 1 "127.0.0.1:$GW/healthz" >/dev/null 2>&1 && curl -sf -m 1 "127.0.0.1:$UP/v1/models" >/dev/null 2>&1 && break; sleep 0.2; done
	BSC_EXT_ENV="$envs" BSC_KERNEL_PORT=$GW timeout 130 "$PY" checks/omp-demo/demo.py "wait:8,key:Escape,wait:1,type:hi,key:Enter,wait:30,capture:$case" >"$OUT/run-$case.log" 2>&1 || { echo "[FAIL] $case: 驱动退出非零(见 $OUT/run-$case.log)"; fail=1; }
	cp ".work/omp-demo/capture-$case.txt" "$OUT/capture-$case.txt" 2>/dev/null
	cp ".work/omp-demo/capture-$case.ansi" "$OUT/capture-$case.ansi" 2>/dev/null
	"$PY" checks/omp-display-assert.py "$case" "$case" "$OUT/capture-$case.txt" "$OUT/capture-$case.ansi" || fail=1
}

run_case card 'mode: bilingual, style: card, translate_code: false' 'enabled: true, providers: [url, issue]' 'BSC_REPO_URL=https://github.com/embaobao/aiThink2cn'
run_case compact 'mode: bilingual, style: compact, translate_code: true' 'enabled: false' ''
run_case zhonly 'mode: zh_only, style: inline' 'enabled: false' ''
run_case off 'mode: "off"' 'enabled: false' ''
run_case nothink 'mode: bilingual, style: card, translate_thinking: false' 'enabled: false' ''
run_case clip 'mode: zh_only, style: inline, max_chars: 20' 'enabled: false' ''

if [[ $fail -eq 0 ]]; then echo "OMP-DISPLAY OK"; else echo "OMP-DISPLAY FAILED"; fi
exit $fail
