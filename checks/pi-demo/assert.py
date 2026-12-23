#!/usr/bin/env python3
"""checks/pi-demo/assert.py — pi 插件端到端的断言。读 .work/pi-demo/ 里的产物,全部满足才退出 0。

用法:python3 checks/pi-demo/assert.py <out_dir> <gateway_port>
守住的是:译文卡真的画在回答下面、代码块原样、译文没进模型历史(请求里和落盘的会话里都没有)、
卡片挂在助手消息下面(不是用户消息下面)、网关把这批请求归到了 pi 这条线路。
"""

from __future__ import annotations

import json
import re
import sys
import urllib.request
from pathlib import Path

HAN = re.compile(r"[\u4e00-\u9fff]")


def main() -> int:
	out = Path(sys.argv[1])
	port = int(sys.argv[2])
	results: list[tuple[str, bool, str]] = []

	def check(name: str, ok: object, detail: object = "") -> None:
		results.append((name, bool(ok), str(detail)[:220]))

	capture = (out / "capture-1.txt").read_text(encoding="utf-8") if (out / "capture-1.txt").exists() else ""
	card_think = [l for l in capture.splitlines() if re.search(r"│ 译 ", l) and HAN.search(l)]
	card_text = [l for l in capture.splitlines() if re.search(r"▏ 译 ", l) and HAN.search(l)]
	check("回答下面出现译文卡:正文译文(▏ 译 …)", card_text, f"{len(card_text)} 行")
	check("译文卡:思考译文(│ 译 …)", card_think, f"{len(card_think)} 行")
	# 卡片在回答之后:最后一段原文译文所在行,要晚于回答的最后一句
	lines = capture.splitlines()
	last_reply = max((i for i, l in enumerate(lines) if "Next I will run the browser check" in l), default=-1)
	first_card = min((i for i, l in enumerate(lines) if re.search(r"[│▏] 译 ", l)), default=-1)
	check("译文卡排在回答后面(不是提示词后面)", last_reply >= 0 and first_card > last_reply, f"reply_line={last_reply} card_line={first_card}")
	check("代码块原样(命令和行尾注释都没被译)", "bsc-proxy --selfcheck   # keep_me_intact" in capture and not any("bsc-proxy" in l for l in card_text + card_think))

	# 零污染之一:发给模型的历史里没有汉字
	req_log = out / "requests.log"
	reqs = [json.loads(l) for l in req_log.read_text(encoding="utf-8").splitlines() if l.strip()] if req_log.exists() else []
	han_in_history = sum(len(HAN.findall(m.get("content") if isinstance(m.get("content"), str) else "")) for r in reqs for m in r.get("messages", []) if m.get("role") == "assistant")
	check("译文没进发给模型的历史(助手消息里无汉字)", reqs and han_in_history == 0, f"requests={len(reqs)} han={han_in_history}")

	# 零污染之二 + 挂载位置:落盘的会话里,助手消息没有汉字;译文卡是自定义条目,父节点是助手消息
	spath = (out / "session.path").read_text(encoding="utf-8").strip() if (out / "session.path").exists() else ""
	rows = [json.loads(l) for l in Path(spath).read_text(encoding="utf-8").splitlines() if l.strip()] if spath and Path(spath).exists() else []
	by_id = {r.get("id"): r for r in rows}
	assistants = [r for r in rows if r.get("type") == "message" and (r.get("message") or {}).get("role") == "assistant"]
	han_in_session = 0
	for r in assistants:
		for block in (r.get("message") or {}).get("content") or []:
			for field in ("text", "thinking"):
				if isinstance(block.get(field), str):
					han_in_session += len(HAN.findall(block[field]))
	cards = [r for r in rows if r.get("type") == "custom" and r.get("customType") == "tcn-translation"]
	check("落盘的会话里助手消息没有汉字(译文只在自定义条目里)", assistants and han_in_session == 0, f"assistant_msgs={len(assistants)} han={han_in_session}")
	card_parent_is_assistant = bool(cards) and (by_id.get(cards[-1].get("parentId")) or {}).get("type") == "message" and ((by_id.get(cards[-1].get("parentId")) or {}).get("message") or {}).get("role") == "assistant"
	check("译文卡挂在助手消息下面", card_parent_is_assistant, f"cards={len(cards)} parent={str(cards[-1].get('parentId'))[:8] if cards else '-'}")
	check("译文卡有内容", bool(cards) and len((cards[-1].get("data") or {}).get("items", [])) >= 2, f"items={len((cards[-1].get('data') or {}).get('items', [])) if cards else 0}")

	# 网关侧:归到 pi 这条线路,rid 前缀是 pi-
	with urllib.request.urlopen(f"http://127.0.0.1:{port}/records?plugin=pi&limit=50", timeout=5) as resp:
		recs = json.loads(resp.read())["records"]
	check("网关把这批请求归到 pi 线路(rid 前缀 pi-)", recs and all(r["rid"].startswith("pi-") and r["plugin"] == "pi" for r in recs), f"{len(recs)} records")

	err = (out / "pi.err").read_text(encoding="utf-8") if (out / "pi.err").exists() else ""
	check("pi 的 stderr 没有加载报错", "Failed to load" not in err and "Error" not in err, err[-160:])

	for name, ok, detail in results:
		print(f"[{'PASS' if ok else 'FAIL'}] {name}" + (f"  ← {detail}" if not ok else ""))
	bad = sum(1 for _, ok, _ in results if not ok)
	print(f"PI-DEMO {'OK' if not bad else 'FAILED'}  ({len(results) - bad} passed, {bad} failed)")
	return 1 if bad else 0


if __name__ == "__main__":
	sys.exit(main())
