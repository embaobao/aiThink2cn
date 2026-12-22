"""checks/codex-demo.sh 的断言与检查(不在 shell 里内嵌 Python:引号规则容易出错)。

用法:python checks/codex-demo/assert.py <OUT 目录> <沙箱 sessions 目录> <运行前已有的 rollout 文件数> <内核端口>
每条断言打印 [PASS] / [FAIL];任一失败则退出 1。
"""

from __future__ import annotations

import json
import sys
from pathlib import Path


def has_han(s: str) -> bool:
	return any("\u4e00" <= c <= "\u9fff" for c in s)


def main(argv: list[str]) -> int:
	out, sessions_dir, before, kport = Path(argv[1]), Path(argv[2]), int(argv[3]), argv[4]
	results: list[tuple[str, bool, str]] = []

	def check(name: str, cond: bool, detail: str = "") -> None:
		results.append((name, bool(cond), detail if not cond else ""))

	tui = (out / "tui.txt").read_text(encoding="utf-8") if (out / "tui.txt").exists() else ""
	check("TUI 里出现「↳ Hook · 译文」(Stop 钩子的 systemMessage)", "↳ Hook ·" in tui and has_han(tui))
	hook_block = tui.split("↳ Hook ·", 1)[1] if "↳ Hook ·" in tui else ""
	check("译文是多段中文(三段回答都译了)", hook_block.count("\n") >= 2 and sum(1 for c in hook_block if "\u4e00" <= c <= "\u9fff") >= 20, repr(hook_block[:120]))
	check("代码块没进译文(keep_me_intact 不在 Hook 块里)", "keep_me_intact" not in hook_block and "npm run check" not in hook_block)
	check("原文照常显示(未被译文替换)", "The build finished without errors" in tui)

	# 上游收到的历史:第二轮请求会带上第一轮的助手回答;译文不能出现在其中
	reqs_path = out / "requests.log"
	rows = [json.loads(l) for l in reqs_path.read_text(encoding="utf-8").splitlines()] if reqs_path.exists() else []
	check("上游收到对话请求", len(rows) >= 1, f"{len(rows)} requests")
	assistant_text = [h["text"] for r in rows for h in r["history"] if h.get("role") == "assistant"]
	check("发给模型的历史里助手消息无汉字(译文没进模型输入)", not any(has_han(t) for t in assistant_text), repr([t[:60] for t in assistant_text if has_han(t)]))

	# 落盘会话记录:只看本次运行新增的 rollout 文件;译文不能在任何一行里(更不能在 response_item 里)
	files = sorted(Path(sessions_dir).rglob("rollout-*.jsonl")) if sessions_dir.exists() else []
	new_files = files[before:]
	check("本次运行产生了会话记录文件", bool(new_files), f"{len(files)} files, {before} existed before")
	all_rows = [json.loads(l) for f in new_files for l in f.read_text(encoding="utf-8").splitlines() if l.strip()]
	tr = "构建顺利完成"  # 假上游固定回复的译文开头
	in_rows = [r for r in all_rows if tr in json.dumps(r, ensure_ascii=False)]
	in_response_items = [r for r in in_rows if r.get("type") == "response_item"]
	check("落盘会话记录里没有译文文本", not in_rows, f"{len(in_rows)} rows contain it of {len(all_rows)}")
	check("译文不在 response_item 里(不会被回放给模型)", not in_response_items)

	# 网关记录(Rust 网关每次翻译记一行进 records/records.jsonl,outcome.kind = ok / skip / miss):钩子的请求 ID 形如 codex-<turn 末 8 位>.<段号>
	klog = out / "records" / "records.jsonl"
	krows = [json.loads(l) for l in klog.read_text(encoding="utf-8").splitlines()] if klog.exists() else []
	rids = sorted({r.get("rid") for r in krows if str(r.get("rid", "")).startswith("codex-")})
	check("内核收到了钩子的请求(rid = codex-<turn>.<段号>)", len(rids) >= 3, str(rids))
	check("钩子的每个请求都译出(translate.ok)", all(any(r.get("rid") == rid and (r.get("outcome") or {}).get("kind") == "ok" for r in krows) for rid in rids), str(rids))
	_ = kport

	fail = 0
	for name, ok, detail in results:
		print(("[PASS] " if ok else "[FAIL] ") + name + (f"   {detail}" if detail else ""))
		fail |= (not ok)
	print(f"\n{len(results) - fail}/{len(results)} passed")
	return 1 if fail else 0


if __name__ == "__main__":
	sys.exit(main(sys.argv))
