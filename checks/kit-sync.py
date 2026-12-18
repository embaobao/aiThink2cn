#!/usr/bin/env python3
"""checks/kit-sync.py — 两个适配器目录里的 _bsc_kit.py 必须逐字节相同。

回答结束型适配器(Hermes 插件 / Codex 钩子)各自带一份工具包(宿主直接加载目录,不能 import 内核包)。
两份一旦漂移,就会出现「修一个漏一个」—— 本检查把漂移挡在提交前;不同步时打印修复命令。
用法:.venv/bin/python checks/kit-sync.py
"""
from __future__ import annotations

import filecmp
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
COPIES = [ROOT / "packages/hermes-bilingual/_bsc_kit.py", ROOT / "packages/codex-bilingual/_bsc_kit.py"]


def main() -> int:
	missing = [p for p in COPIES if not p.exists()]
	if missing:
		print("KIT-SYNC FAILED: missing " + ", ".join(str(p.relative_to(ROOT)) for p in missing))
		return 1
	if filecmp.cmp(*COPIES, shallow=False):
		print(f"KIT-SYNC OK: {COPIES[0].stat().st_size} bytes identical in {', '.join(str(p.parent.name) for p in COPIES)}")
		return 0
	print("KIT-SYNC FAILED: _bsc_kit.py copies drifted apart:")
	for p in COPIES:
		print(f"  {p.relative_to(ROOT)}  {p.stat().st_size} bytes")
	print("fix: edit packages/hermes-bilingual/_bsc_kit.py, then")
	print("  cp packages/hermes-bilingual/_bsc_kit.py packages/codex-bilingual/_bsc_kit.py")
	return 1


if __name__ == "__main__":
	sys.exit(main())
