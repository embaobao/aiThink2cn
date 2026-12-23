#!/usr/bin/env bash
# 全部离线自检(一条命令;本地与 CI 共用)。不联网、不需要真实宿主。
# 需要:Rust 工具链(cargo fmt / clippy / test)、node(dsh-kit 要 node ≥22)、python3(适配器钩子的检查,只用标准库);
# 可选:Chrome(orca-browser.js / inject-sel.py)、bun(omp-links.py)—— 没有则跳过对应检查。
# 用法:checks/all.sh          跑全部
#       checks/all.sh --fast  只跑不需要 Chrome 的
# 端到端检查(真实 omp / Hermes / Codex / dsh,联网)不在其中:checks/*-demo.sh、checks/omp-display.sh、checks/ui-rust.js
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
FAST=0; [[ "${1:-}" == "--fast" ]] && FAST=1
fail=0
SCRATCH="$ROOT/.work/checks"; mkdir -p "$SCRATCH"   # 临时日志放仓库内(不碰 /tmp)
LOG="$SCRATCH/all-$$.log"

run() { # run <名称> <命令...>
	local name="$1"; shift
	if "$@" >"$LOG" 2>&1; then
		local detail
		detail="$(grep -E 'checks passed|passed$|OK$|SELFCHECK OK|BROWSER-CHECK OK' "$LOG" | tail -1)"
		# cargo 的输出是每个测试套件一行「N passed」,加起来才是总数
		[[ "$name" == "cargo-test" ]] && detail="$(grep -oE '[0-9]+ passed' "$LOG" | awk '{ s += $1 } END { print s " tests passed" }')"
		printf '[PASS] %-16s %s\n' "$name" "$detail"
	else
		fail=1; printf '[FAIL] %s\n' "$name"; tail -15 "$LOG" | sed 's/^/       /'
	fi
}

run cargo-fmt      cargo fmt --all -- --check
run cargo-clippy   cargo clippy --workspace --all-targets -- -D warnings
run cargo-test     cargo test --workspace
run kit-sync       python3 checks/kit-sync.py
run dsh-kit        node checks/dsh-demo/kit-test.js packages/dsh-bilingual/client.js
run codex-hook     python3 checks/codex-hook.py
run claude-hook    python3 checks/claude-hook.py
run kit-selftest   python3 checks/kit-sync.py --selftest
run install-wizard python3 checks/install-wizard.py  # 安装向导:装 → 幂等 → 卸载(沙箱 HOME;没有 claude / dsh 命令则跳过对应宿主)
run hermes-plugin  python3 checks/hermes-plugin.py
run omp-links      python3 checks/omp-links.py   # 需要 PATH 里有 bun(omp 的运行时);没有则跳过
run orca-mockcdp   node checks/orca-mockcdp.js
run docs           python3 checks/docs.py   # 文档事实:README / 安装指南 / SKILL 里的链接、宿主名、MCP 工具名、配置键与仓库一致
if [[ "$(uname -s)" == "Darwin" ]] && { command -v swiftc >/dev/null 2>&1 || xcrun -f swiftc >/dev/null 2>&1; }; then
	run tcn-app        python3 checks/tcn-app.py   # macOS 菜单栏应用:构建 tcn.app → 拉起 → 子进程归属 → 退出清理
else
	echo "[SKIP] tcn-app        (需要 macOS + swiftc)"
fi
if [[ $FAST -eq 0 ]]; then
	run inject-sel    python3 checks/inject-sel.py   # Orca + WorkBuddy 选择器(真实 Chrome,假页面)
	if command -v google-chrome >/dev/null 2>&1 || command -v chromium >/dev/null 2>&1 || [[ -x "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" ]]; then
		run orca-browser  node checks/orca-browser.js
	else
		echo "[SKIP] orca-browser    (no Chrome found; set CHROME to a binary to enable)"
	fi
fi
rm -f "$LOG"
if [[ $fail -eq 0 ]]; then echo "ALL CHECKS PASSED"; else echo "SOME CHECKS FAILED"; fi
exit $fail
