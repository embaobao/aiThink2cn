#!/usr/bin/env bash
# 全部离线自检(一条命令;本地与 CI 共用)。不联网、不需要真实宿主;orca-browser.js 需要本机有 Chrome,omp-links.py 需要 bun(没有则跳过)。
# 用法:checks/all.sh          跑全部
#       checks/all.sh --fast  只跑不需要 Chrome 的
# 端到端检查(真实 omp / Hermes / Codex TUI,联网)不在其中:checks/*-demo.sh、checks/omp-display.sh
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
PY="$ROOT/.venv/bin/python"
command -v "$PY" >/dev/null 2>&1 || { echo "missing $PY: run uv sync"; exit 2; }
FAST=0; [[ "${1:-}" == "--fast" ]] && FAST=1
fail=0

run() { # run <名称> <命令...>
	local name="$1"; shift
	if "$@" >/tmp/bsc-check-$$.log 2>&1; then
		printf '[PASS] %-28s %s\n' "$name" "$(grep -E 'checks passed|passed$|OK$|SELFCHECK OK|BROWSER-CHECK OK' /tmp/bsc-check-$$.log | tail -1)"
	else
		fail=1; printf '[FAIL] %s\n' "$name"; tail -15 /tmp/bsc-check-$$.log | sed 's/^/       /'
	fi
}

run kit-sync       "$PY" checks/kit-sync.py
run body-coverage  "$PY" checks/body-coverage.py
run codex-hook     "$PY" checks/codex-hook.py
run hermes-plugin  "$PY" checks/hermes-plugin.py
run free-port      "$PY" checks/free-port.py
run proxy          "$PY" checks/proxy-selfcheck.py
run omp-links      "$PY" checks/omp-links.py   # 需要 PATH 里有 bun(omp 的运行时);没有则跳过
run orca-mockcdp   node checks/orca-mockcdp.js
if [[ $FAST -eq 0 ]]; then
	if command -v google-chrome >/dev/null 2>&1 || command -v chromium >/dev/null 2>&1 || [[ -x "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" ]]; then
		run orca-browser  node checks/orca-browser.js
	else
		echo "[SKIP] orca-browser               (no Chrome found; set CHROME to a binary to enable)"
	fi
fi
rm -f /tmp/bsc-check-$$.log
if [[ $fail -eq 0 ]]; then echo "ALL CHECKS PASSED"; else echo "SOME CHECKS FAILED"; fi
exit $fail
