"""打印本次运行新增的 Codex 会话记录概况(供 checks/codex-demo.sh 输出);断言在 assert.py。

用法:python checks/codex-demo/inspect-session.py <沙箱 sessions 目录> <运行前已有的 rollout 文件数>
"""

from __future__ import annotations

import json
import sys
from collections import Counter
from pathlib import Path


def main(argv: list[str]) -> int:
	sessions_dir, before = Path(argv[1]), int(argv[2])
	files = sorted(Path(sessions_dir).rglob("rollout-*.jsonl")) if sessions_dir.exists() else []
	new_files = files[before:]
	if not new_files:
		print("(no new rollout file)")
		return 0
	for f in new_files:
		rows = [json.loads(l) for l in f.read_text(encoding="utf-8").splitlines() if l.strip()]
		kinds = Counter(f"{r.get('type')}/{(r.get('payload') or {}).get('type')}" for r in rows)
		print(f"{f.name}: {len(rows)} rows")
		for k, n in kinds.most_common():
			print(f"  {n:>3}  {k}")
	return 0


if __name__ == "__main__":
	sys.exit(main(sys.argv))
