#!/usr/bin/env python3
"""checks/install-wizard.py — 安装向导的全流程检查(装 → 幂等 → 卸载),全部在沙箱 HOME 里跑,不碰真实用户目录。

它守住的是几类真实出现过的 bug:重跑重复登记、卸载「说完成却没做」、dry-run 假报完成、
比对用 json.dumps 字符串导致永远匹配不上。需要本机有 claude / dsh 命令(没有则跳过对应宿主)。
用法:python3 checks/install-wizard.py
"""
from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PY = sys.executable
INSTALL = ROOT / "scripts" / "install.py"
SB = ROOT / ".work" / "install-wizard"
REAL = [Path.home() / ".codex" / "hooks.json", Path.home() / ".claude" / "plugins" / "installed_plugins.json"]

passed = 0
failed = 0


def check(name: str, cond: object, detail: object = "") -> None:
	global passed, failed
	if cond:
		passed += 1
		print(f"[PASS] {name}")
	else:
		failed += 1
		print(f"[FAIL] {name} — {str(detail)[:200]}")


def snapshot(paths: list[Path]) -> list[tuple[str, int, int]]:
	out = []
	for p in paths:
		if p.exists():
			st = p.stat()
			out.append((str(p), int(st.st_mtime), st.st_size))
	return out


def run(args: list[str], env: dict[str, str]) -> subprocess.CompletedProcess:
	return subprocess.run([PY, str(INSTALL), *args], env=env, capture_output=True, text=True, timeout=240)


def main() -> int:
	if SB.exists():
		shutil.rmtree(SB)
	home = SB / "home"
	(home / ".dsh" / "profiles" / "demo").mkdir(parents=True)
	(home / ".dsh" / "profiles" / "demo" / "cordis.yml").write_text("[]\n")
	(home / ".dsh" / "profiles" / "demo" / "package.json").write_text(json.dumps({"name": "dsh-profile-bsc-demo", "private": True, "dependencies": {}, "dsh": {"profile": {"bundles": ["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-web-app"]}}}))
	(home / ".dsh" / "profiles" / "demo" / "pnpm-workspace.yaml").write_text("packages:\n  - .\n\nnodeLinker: hoisted\nautoInstallPeers: false\n")
	(home / ".dsh" / "profiles" / "demo" / "cordis.patch.yml").write_text("# demo\n- id: keep-me\n  name: someone-elses-plugin\n")
	# 假的 pi:只把参数记下来(真 pi 会去装包、写它自己的配置目录)。装 / 卸都该带着适配器目录的绝对路径来调它
	bin_ = SB / "bin"
	bin_.mkdir(parents=True)
	pilog = SB / "pi.log"
	(bin_ / "pi").write_text(f"#!/bin/sh\nprintf '%s\\n' \"$*\" >> {pilog}\n")
	(bin_ / "pi").chmod(0o755)
	# 假的 omp:语法照真的 omp 19.8.11 —— `omp install <路径>` 还在,顶层 `omp uninstall` 不是命令,只认 `omp plugin uninstall <name>`
	omplog = SB / "omp.log"
	# 报错文本用单引号包:双引号里嵌反引号在 dash(CI 的 /bin/sh)下是未闭合的命令替换,整个桩连语法都过不了
	(bin_ / "omp").write_text(
		f"#!/bin/sh\nprintf '%s\\n' \"$*\" >> {omplog}\n"
		"[ \"$1\" = uninstall ] && { echo 'omp uninstall: not a top-level command, use omp plugin uninstall <name>' >&2; exit 1; }\n"
		"exit 0\n"
	)
	(bin_ / "omp").chmod(0o755)
	omp_name = json.loads((ROOT / "packages" / "omp-bilingual" / "package.json").read_text())["name"]
	# 桩是 #!/bin/sh 脚本,CI 的 /bin/sh 是 dash:写完先用 dash 验一遍语法,免得本机(bash)绿、CI 红
	DASH = shutil.which("dash")
	if DASH:
		for stub in ("omp", "pi"):
			r = subprocess.run([DASH, "-n", str(bin_ / stub)], capture_output=True, text=True)
			check(f"桩 {stub} 过 dash 语法检查", r.returncode == 0, r.stderr.strip())
	else:
		print("[SKIP] 桩的 dash 语法检查 (PATH 里没有 dash;CI 的 /bin/sh 是 dash)")
	before = snapshot(REAL)
	env = {**os.environ, "HOME": str(home), "DSH_HOME": str(home / ".dsh"), "CODEX_HOME": str(home / ".codex"), "CLAUDE_CONFIG_DIR": str(home / ".claude"), "PATH": f"{bin_}{os.pathsep}{os.environ.get('PATH', '')}"}
	have = {c: shutil.which(c) is not None for c in ("claude", "dsh")}
	hosts = ["codex", "pi", "omp"] + (["dsh"] if have["dsh"] else []) + (["claude"] if have["claude"] else [])
	if not have["dsh"]:
		print("[SKIP] dsh (no dsh command)")
	if not have["claude"]:
		print("[SKIP] claude (no claude command)")
	hooks = home / ".codex" / "hooks.json"
	patch = home / ".dsh" / "profiles" / "demo" / "cordis.patch.yml"

	# ---- dry-run:什么都不能动 ----
	r = run(["codex"], env)
	check("dry-run exit 0", r.returncode == 0, r.stderr)
	check("dry-run 不写文件", not (home / ".codex").exists())
	check("dry-run 明说还没动文件", "还没动任何文件" in r.stdout and "完成:" not in r.stdout, r.stdout[-120:])
	r = run(["pi"], env)
	check("pi:dry-run 不调 pi", r.returncode == 0 and not pilog.exists(), r.stdout[-200:])

	# ---- 装 ----
	r = run(["--yes", *hosts], env)
	check("安装 exit 0", r.returncode == 0, r.stdout[-300:] + r.stderr[-200:])
	check("Codex:两个文件都复制了", (home / ".codex" / "bsc-bilingual" / "stop_hook.py").exists() and (home / ".codex" / "bsc-bilingual" / "_bsc_kit.py").exists())
	check("Codex:登记了 1 条 Stop 钩子", len(json.loads(hooks.read_text())["hooks"]["Stop"]) == 1)
	check("pi:调的是 pi install <适配器目录的绝对路径>", pilog.exists() and f"install {ROOT / 'packages' / 'omp-bilingual'}" in pilog.read_text(), pilog.read_text() if pilog.exists() else "(没调)")
	check("omp:调的是 omp install <适配器目录的绝对路径>", omplog.exists() and f"install {ROOT / 'packages' / 'omp-bilingual'}" in omplog.read_text(), omplog.read_text() if omplog.exists() else "(没调)")
	if have["dsh"]:
		check("dsh:激活条目 1 条,别人的条目还在", patch.read_text().count("tcn-dsh-bilingual") == 1 and "someone-elses-plugin" in patch.read_text())
		check("dsh:改之前备份了", (patch.parent / "cordis.patch.yml.bsc-bak").exists())
	if have["claude"]:
		lst = subprocess.run(["claude", "plugin", "list"], env=env, capture_output=True, text=True, timeout=60).stdout
		check("Claude:插件已登记", "tcn@tcn" in lst, lst[:120])

	# ---- 幂等 ----
	r = run(["--yes", *hosts], env)
	check("重跑 exit 0", r.returncode == 0, r.stdout[-200:])
	check("Codex:重跑不重复登记", len(json.loads(hooks.read_text())["hooks"]["Stop"]) == 1, hooks.read_text())
	if have["dsh"]:
		check("dsh:重跑不重复激活", patch.read_text().count("tcn-dsh-bilingual") == 1)

	# ---- dry-run 卸载:不能假报完成 ----
	r = run(["--uninstall", *hosts], env)
	check("dry-run 卸载不假报完成", "完成:" not in r.stdout and "还没动任何文件" in r.stdout, r.stdout[-120:])
	check("dry-run 卸载什么都没删", (home / ".codex" / "bsc-bilingual").exists())

	# ---- 真卸载 ----
	r = run(["--yes", "--uninstall", *hosts], env)
	check("卸载 exit 0", r.returncode == 0, r.stdout[-300:] + r.stderr[-200:])
	check("Codex:目录删了", not (home / ".codex" / "bsc-bilingual").exists())
	check("pi:卸载调的是 pi remove <同一个目录>", f"remove {ROOT / 'packages' / 'omp-bilingual'}" in pilog.read_text(), pilog.read_text())
	check(f"omp:卸载调的是 omp plugin uninstall {omp_name}(package.json 里的 name)", f"plugin uninstall {omp_name}" in omplog.read_text(), omplog.read_text())
	check("omp:没调已经不是命令的顶层 omp uninstall", not any(line.startswith("uninstall ") for line in omplog.read_text().splitlines()), omplog.read_text())
	check("Codex:登记项删了", len(json.loads(hooks.read_text())["hooks"]["Stop"]) == 0, hooks.read_text())
	if have["dsh"]:
		check("dsh:激活条目删了,别人的条目还在", "tcn-dsh-bilingual" not in patch.read_text() and "someone-elses-plugin" in patch.read_text(), patch.read_text())
	if have["claude"]:
		lst = subprocess.run(["claude", "plugin", "list"], env=env, capture_output=True, text=True, timeout=60).stdout
		check("Claude:插件已注销", "tcn@tcn" not in lst, lst[:120])

	# ---- 真实用户目录一个字节没动 ----
	check("真实的 ~/.codex 与 ~/.claude 未被改动", snapshot(REAL) == before)
	shutil.rmtree(SB, ignore_errors=True)
	print(f"\n{passed}/{passed + failed} checks passed")
	return 1 if failed else 0


if __name__ == "__main__":
	sys.exit(main())
