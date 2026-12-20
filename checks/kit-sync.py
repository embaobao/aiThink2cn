#!/usr/bin/env python3
"""checks/kit-sync.py — 各适配器目录里的 _bsc_kit.py 必须逐字节相同。

回答结束型适配器(Hermes 插件 / Codex 钩子 / Claude 钩子)各自带一份工具包(宿主直接加载目录,不能 import 内核包)。
多份一旦漂移,就会出现「修一个漏一个」—— 本检查把漂移挡在提交前;不同步时打印修复命令。
用法:.venv/bin/python checks/kit-sync.py          比对
      .venv/bin/python checks/kit-sync.py --selftest  先制造一次漂移,确认本检查能抓到(给 CI 用)
"""
from __future__ import annotations

import filecmp
import shutil
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
COPIES = [
	ROOT / "packages/hermes-bilingual/_bsc_kit.py",
	ROOT / "packages/codex-bilingual/_bsc_kit.py",
	ROOT / "packages/claude-bilingual/_bsc_kit.py",
]


def drifted(copies: list[Path]) -> list[Path]:
	"""返回与第一份不一致的拷贝(以及缺失的)。第一份不存在时返回全部。"""
	if not copies[0].exists():
		return list(copies)
	return [p for p in copies if not p.exists() or not filecmp.cmp(copies[0], p, shallow=False)]


def report(copies: list[Path]) -> int:
	bad = drifted(copies)
	if not bad:
		print(f"KIT-SYNC OK: {copies[0].stat().st_size} bytes identical in {', '.join(p.parent.name for p in copies)}")
		return 0
	print("KIT-SYNC FAILED: _bsc_kit.py copies drifted apart (or missing):")
	for p in bad:
		print(f"  {p.relative_to(ROOT)}  {p.stat().st_size if p.exists() else 'MISSING'}")
	print(f"fix: edit one copy, then make the others identical, e.g.")
	print(f"  for d in {' '.join(p.parent.name for p in copies)}; do cp packages/{copies[0].parent.name}/_bsc_kit.py packages/$d/_bsc_kit.py; done")
	return 1


def selftest() -> int:
	"""在临时目录里复制一份工具包、故意改坏一个字节:检查必须报失败。不动仓库里的文件。"""
	# .work/ 被 gitignore:全新克隆里没有它(本机一直有,所以本地模拟 CI 发现不了)—— 先建
	(ROOT / ".work").mkdir(exist_ok=True)
	with tempfile.TemporaryDirectory(dir=str(ROOT / ".work")) as tmp:
		copies = []
		for i, src in enumerate(COPIES):
			dst = Path(tmp) / f"adapter{i}" / "_bsc_kit.py"
			dst.parent.mkdir()
			shutil.copyfile(src, dst)
			copies.append(dst)
		if drifted(copies):
			print("KIT-SYNC SELFTEST FAILED: clean copies reported as drifted")
			return 1
		copies[-1].write_bytes(copies[-1].read_bytes() + b"\n# drift\n")
		if not drifted(copies):
			print("KIT-SYNC SELFTEST FAILED: a drifted copy was not detected")
			return 1
		print("KIT-SYNC SELFTEST OK: clean → pass, drifted → detected")
		return 0


if __name__ == "__main__":
	if "--selftest" in sys.argv[1:]:
		sys.exit(selftest())
	sys.exit(report(COPIES))
