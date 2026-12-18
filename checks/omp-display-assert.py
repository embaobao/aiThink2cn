#!/usr/bin/env python3
"""checks/omp-display-assert.py — omp 显示配置 / 快速跳转的断言(与 checks/omp-display.sh 配套)。

shell 里不内嵌 Python(引号一多就坏):这里一个用例一个函数,退出码 0/1,打印 PASS / FAIL。
用法:omp-display-assert.py <用例> <标签> <capture.txt> <capture.ansi> <config.yaml>
"""
from __future__ import annotations

import re
import sys
from pathlib import Path

HAN = re.compile(r"[\u4e00-\u9fff]")
OSC8 = re.compile(r"\x1b\]8;;([^\x07\x1b]*)")


def body_of(capture: str) -> list[str]:
	"""只取消息区域:去掉顶部预览条(很深的缩进)、状态栏(π >)和输入框回显(╰─)。"""
	lines = capture.split("╰─ hi", 1)[-1].split("upstream saw", 1)[0].splitlines()
	return [l for l in lines if not l.startswith("╰─") and not l.startswith(" " * 50) and not l.startswith(" π >")]


def translated_rows(lines: list[str]) -> list[str]:
	"""所有译文行:正文(card 样式「│ [译]」/ compact「译 」/ inline 纯中文)与思考(「│ 译」)。"""
	return [l.strip() for l in lines if HAN.search(l) and (re.search(r"\[译\]|(^|\s)译 ", l) or not re.search(r"[A-Za-z]{4,}\s+[A-Za-z]{4,}", l.split("译")[-1]))]


def has_quote(lines: list[str]) -> bool:
	return any("[译]" in l and HAN.search(l) for l in lines)


def has_thinking_zh(lines: list[str]) -> bool:
	return any(re.search(r"[│>] 译 ", l) and HAN.search(l) for l in lines)


def english_body_shown(lines: list[str]) -> bool:
	return any("The build finished without errors" in l for l in lines)


def case_card(tag: str, txt: str, ansi: str) -> list[tuple[str, bool, str]]:
	targets = OSC8.findall(ansi)
	# omp 把 markdown 链接渲染成「文字 (url)」或 OSC 8(取决于它的链接样式设置):两种形态都算「可跳转」
	zhs = [l for l in txt.splitlines() if "[译]" in l or l.strip().startswith("▏")]
	zh_text = "\n".join(zhs)
	return [
		("A card: 正文译文是引用块(│ [译] …)", has_quote(body_of(txt)), ""),
		("A card: 代码块原样", "bsc-proxy --selfcheck   # keep_me_intact" in txt, ""),
		("A card: 代码块里的内容没有译文行", not re.search(r"译 bsc-proxy", txt), ""),
		("A card: issue 号变成指向仓库的链接(issues/42)", any("/issues/42" in u for u in targets) or "issues/42" in zh_text, f"targets={targets[:6]} zh={zh_text[:160]!r}"),
		("A card: 译文里的 URL 是可跳转的(pull/7)", any("/pull/7" in u for u in targets) or "pull/7" in zh_text, f"targets={targets[:6]} zh={zh_text[:160]!r}"),
		("A card: 译文里的路径:行号没被机翻改写(仍是半角冒号)", "index.ts:12" in txt and "index.ts：12" not in txt, ""),
		("A card: 译文里的 issue 号保留(#42 没被译成「第42期」)", "#42" in txt and "第42期" not in txt, ""),
	]


def case_compact(tag: str, txt: str, ansi: str) -> list[tuple[str, bool, str]]:
	n_cmd = txt.count("bsc-proxy --selfcheck")  # 原文 + 译文版都显示的话会是 2
	return [
		("B compact: 译文是单行「译 …」", any(re.match(r"^\s*译 \S", l) and HAN.search(l) for l in txt.splitlines()), ""),
		("B compact: 没有引用块译文", "[译]" not in txt, ""),
		# translate_code=true:独立注释行被译成中文,命令行(含行尾注释)逐字原样,代码块只出现一次(不重复贴译文版)
		("B compact: translate_code 开 → 独立注释行被译(不再显示英文注释)", "# Verify the build before you commit anything." not in body_of(txt), ""),
		("B compact: translate_code 开 → 注释行出现中文译文", any(l.strip().startswith("# ") and HAN.search(l) for l in body_of(txt)), str([l.strip()[:60] for l in body_of(txt) if l.strip().startswith("# ")][:4])),
		("B compact: translate_code 开 → 命令行逐字原样(行尾注释仍算代码)", "bsc-proxy --selfcheck   # keep_me_intact" in txt, ""),
		("B compact: translate_code 开 → 代码块只出现一次", n_cmd == 1, f"count={n_cmd}"),
		("B compact: 没有注释的代码块不译(原样)", "npm run check" in txt, ""),
		("B compact: links 关闭 → 没有 osc 8 链接", not OSC8.search(ansi), str(OSC8.findall(ansi)[:4])),
	]


def case_zhonly(tag: str, txt: str, ansi: str) -> list[tuple[str, bool, str]]:
	body = body_of(txt)
	return [
		("C zh_only: 英文正文段不显示(只看消息区域)", not english_body_shown(body), ""),
		("C zh_only: 中文译文显示", any("构建" in l for l in body), ""),
		("C zh_only: 代码块保留(译文模式不影响代码)", "keep_me_intact" in txt, ""),
	]


def case_off(tag: str, txt: str, ansi: str) -> list[tuple[str, bool, str]]:
	body = body_of(txt)
	return [
		("D off: 没有任何译文(正文与思考都没有)", not has_quote(body) and not has_thinking_zh(body) and not any(re.match(r"^\s*译 ", l) for l in body), ""),
		("D off: 英文正文照常显示", english_body_shown(body), ""),
	]


def case_nothink(tag: str, txt: str, ansi: str) -> list[tuple[str, bool, str]]:
	return [
		("E translate_thinking=false: 没有思考译文行(│ 译)", not has_thinking_zh(txt.splitlines()), ""),
		("E translate_thinking=false: 正文译文照常", has_quote(body_of(txt)), ""),
	]


def case_clip(tag: str, txt: str, ansi: str) -> list[tuple[str, bool, str]]:
	# 正文译文(inline 样式,不带前缀)截断后恰好 ≤ max_chars;思考译文带「│ 译 」前缀另算
	rows = [l.strip() for l in txt.splitlines() if l.strip().endswith("…") and not l.strip().startswith(("│", "译")) and "jsonrpc" not in l]
	return [
		("F max_chars=20: 正文译文被截断且 ≤ 20 字", bool(rows) and all(len(r) <= 20 for r in rows), f"{[len(r) for r in rows]}"),
		("F max_chars=20: 确实发生了截断(有以 … 结尾的正文译文)", bool(rows), ""),
	]


CASES = {"card": case_card, "compact": case_compact, "zhonly": case_zhonly, "off": case_off, "nothink": case_nothink, "clip": case_clip}


def main() -> int:
	case, tag, txt_path, ansi_path = sys.argv[1:5]
	if case not in CASES:
		print(f"unknown case {case}")
		return 2
	txt = Path(txt_path).read_text(encoding="utf-8") if Path(txt_path).exists() else ""
	ansi = Path(ansi_path).read_bytes().decode("utf-8", "replace") if Path(ansi_path).exists() else ""
	results = CASES[case](tag, txt, ansi)
	failed = 0
	for name, ok, detail in results:
		if not ok:
			failed += 1
		print(f"[{'PASS' if ok else 'FAIL'}] {name}" + (f" — {detail}" if detail and not ok else ""))
	return 1 if failed else 0


if __name__ == "__main__":
	sys.exit(main())
