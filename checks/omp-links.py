#!/usr/bin/env python3
"""checks/omp-links.py — omp 插件「快速跳转」的可插拔性(离线,纯函数层)。

把 packages/omp-bilingual/index.ts 顶层定义的纯函数切出来,用 omp 的运行时(Bun)跑:
  - links.providers 列出谁,谁才生效;enabled=false 时一个都不生效
  - 每种 provider 的识别与链接目标(url / issue / path)
  - 已经是 markdown 链接的不再重复包
  - 新增一种跳转 = 往 LINK_PROVIDERS 加一项(表驱动,不用改 linkify)
真实 omp TUI 里的渲染由 checks/omp-display.sh 覆盖。
用法:.venv/bin/python checks/omp-links.py   (需要 PATH 里有 bun)
"""
from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SRC = ROOT / "packages/omp-bilingual/index.ts"
RESULTS: list[tuple[str, bool, str]] = []


def check(name: str, ok: bool, detail: str = "") -> None:
	RESULTS.append((name, ok, detail))
	print(f"[{'PASS' if ok else 'FAIL'}] {name}" + (f" — {detail}" if detail and not ok else ""))


HARNESS = r'''
// 环境变量必须在 import 之前设:REPO_URL 是 index.ts 的模块级常量,加载时就求值(omp 真实运行时由 BSC_EXT_ENV 在启动前传入)
process.env.BSC_REPO_URL = "https://github.com/acme/repo";
const src = await Bun.file(process.argv[2]).text();
const head = src.slice(0, src.indexOf("export default function")).replace(/^import .*$/gm, "");
await Bun.write(process.argv[3], head + "\nexport { linkify, links, LINK_PROVIDERS, display, layout, clip };");
const m = await import(process.argv[3]);
const out: Record<string, unknown> = {};
const setProviders = (on: boolean, list: string[]) => { m.links.enabled = on; m.links.providers = list; };
const S = "See https://example.com/a and issue #42 in packages/x/y.ts:12.";

// 1) 可插拔:列出谁谁生效
setProviders(true, ["url"]);            out.url_only = m.linkify(S);
setProviders(true, ["url", "issue"]);   out.url_issue = m.linkify(S);
setProviders(false, ["url", "issue"]);  out.disabled = m.linkify(S);
setProviders(true, []);                 out.empty = m.linkify("See https://example.com/a.");

// 2) 各 provider 的目标(REPO_URL 已设)
setProviders(true, ["url", "issue", "path"]);
out.issue_target = m.linkify("fixes #7 today").text;
out.url_target = m.linkify("go to https://example.com/docs now").text;
out.path_native = m.linkify("edit packages/x/y.ts:12 now");  // 没设 BSC_EDITOR_URL:path 不包(omp 原生就认)
process.env.BSC_EDITOR_URL = "vscode://file/tmp/";
out.path_editor = m.linkify("edit packages/x/y.ts:12 now");  // BSC_EDITOR_URL 是运行时读的
process.env.BSC_EDITOR_URL = "";

// 3) 不重复包已是链接的 URL
setProviders(true, ["url"]);            out.no_double_wrap = m.linkify("[docs](https://example.com/d)");

// 4) 表驱动
out.provider_names = m.LINK_PROVIDERS.map((p) => p.name);
m.links.providers = ["nope", "issue"];
out.unknown_plus_real = m.linkify("see #1").used;

// 5) 显示
m.display.style = "card";    out.style_card = m.layout("第一行\n第二行");
m.display.style = "inline";  out.style_inline = m.layout("第一行\n第二行");
m.display.style = "compact"; out.style_compact = m.layout("第一行\n第二行");
m.display.maxChars = 5;      out.clip = m.clip("一二三四五六七");
console.log(JSON.stringify(out));
'''


def main() -> int:
	if shutil.which("bun") is None:
		if os.environ.get("CI"):
			print("bun not found in PATH: CI must have it (oven-sh/setup-bun), refusing to pass silently", file=sys.stderr)
			return 1
		print("bun not found in PATH (omp's runtime); skipping", file=sys.stderr)
		return 0
	with tempfile.TemporaryDirectory() as d:
		harness = Path(d) / "harness.ts"
		module = Path(d) / "mod.ts"
		harness.write_text(HARNESS, encoding="utf-8")
		proc = subprocess.run(["bun", str(harness), str(SRC), str(module)], capture_output=True, text=True, timeout=60, cwd=str(ROOT))
		if proc.returncode != 0:
			print("harness failed:", proc.stderr[-800:], file=sys.stderr)
			return 2
		o = json.loads(proc.stdout.strip().splitlines()[-1])

	print("=== 可插拔:列出谁谁生效 ===")
	check("只列 url:URL 成链接、issue 不动", o["url_only"]["used"] == ["url"] and "](" in o["url_only"]["text"] and "[#42]" not in o["url_only"]["text"], str(o["url_only"]))
	check("列 url+issue:两者都生效", o["url_issue"]["used"] == ["url", "issue"] and "[#42](" in o["url_issue"]["text"], str(o["url_issue"]))
	check("enabled=false:一个都不生效", o["disabled"]["used"] == [] and "](" not in o["disabled"]["text"], str(o["disabled"]))
	check("providers 为空:不生效", o["empty"]["used"] == [] and "](" not in o["empty"]["text"], str(o["empty"]))

	print("\n=== 各 provider 的目标 ===")
	check("issue → 仓库 issues 页(需 BSC_REPO_URL)", o["issue_target"] == "fixes [#7](https://github.com/acme/repo/issues/7) today", str(o["issue_target"]))
	check("url → 原链接,尾部句读留在链接外", o["url_target"] == "go to [https://example.com/docs](https://example.com/docs) now", str(o["url_target"]))
	check("path:没设 BSC_EDITOR_URL 时不包(omp 原生识别)", o["path_native"]["used"] == [], str(o["path_native"]))
	check("path:设了 BSC_EDITOR_URL → 跳进编辑器", o["path_editor"]["used"] == ["path"] and "vscode://file/tmp/packages/x/y.ts:12" in o["path_editor"]["text"], str(o["path_editor"]))

	print("\n=== 不重复包 / 表驱动 / 显示 ===")
	check("已是 markdown 链接的 URL 不重复包", o["no_double_wrap"]["text"] == "[docs](https://example.com/d)", str(o["no_double_wrap"]))
	check("provider 表:url / issue / path 三项", sorted(o["provider_names"]) == ["issue", "path", "url"], str(o["provider_names"]))
	check("providers 里有不存在的名字:忽略它,其余照常生效", o["unknown_plus_real"] == ["issue"], str(o["unknown_plus_real"]))
	check("style=card:引用块", o["style_card"] == "> **[译]** 第一行\n> 第二行", str(o["style_card"]))
	check("style=inline:原文排版", o["style_inline"] == "第一行\n第二行", str(o["style_inline"]))
	check("style=compact:单行", o["style_compact"] == "译 第一行 第二行", str(o["style_compact"]))
	check("max_chars:截断加 …", o["clip"] == "一二三四…", str(o["clip"]))

	failed = [n for n, ok, _ in RESULTS if not ok]
	print(f"\n{len(RESULTS) - len(failed)}/{len(RESULTS)} checks passed")
	return 1 if failed else 0


if __name__ == "__main__":
	sys.exit(main())
