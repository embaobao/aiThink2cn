#!/usr/bin/env python3
"""Bilingual-Sidecar · Codex `Stop` 钩子:整回合结束后,把最终回答译成中文,以 systemMessage 显示在 TUI 里。

TUI 把 systemMessage 渲染成 `↳ Hook · <文本>`,紧跟在回合最后一条助手消息之后。只进 UI / 事件流,
不进模型上下文。译文来自本地翻译内核(Bilingual-Sidecar 的 bsc-proxy):POST {translateUrl} {text, rid}。

契约(https://developers.openai.com/codex/hooks 的 Stop 一节):
- 输入:stdin 上的 JSON,含 last_assistant_message(string | null)、turn_id、session_id 等;
- 输出:退出 0 时 stdout 必须是 JSON(纯文本非法);只支持公共字段 continue / stopReason / systemMessage / suppressOutput;
- 绝不返回 decision: "block" —— 那会让 Codex 继续跑,并把 reason 当成新的用户提示(等于污染对话);
- 钩子是同步的:Codex 等它跑完。翻译慢会拖住回合收尾,所以总耗时上限 TOTAL_TIMEOUT_S,超时就不显示。

只用标准库。登记方式见同目录 README.md。
"""

from __future__ import annotations

import json
import os
import re
import sys
import urllib.error
import urllib.request

TRANSLATE_URL = os.environ.get("BSC_TRANSLATE_URL") or "http://127.0.0.1:18080/translate"
REQUEST_TIMEOUT_S = float(os.environ.get("BSC_HOOK_TIMEOUT_S") or 6)  # 单次内核请求上限
TOTAL_TIMEOUT_S = float(os.environ.get("BSC_HOOK_TOTAL_TIMEOUT_S") or 9)  # 整个钩子的时间预算(要小于登记的 timeout)
TAIL = "…"
# 与 omp / Hermes 插件同一套判定:已是中文的段落不送翻译;没有英文单词的段落(代码、符号、数字)不送翻译
HAN_RUN = re.compile(r"[\u4e00-\u9fff]{4,}")
WORDS = re.compile(r"[A-Za-z]{3,}")


def log(msg: str, **fields: object) -> None:
	"""诊断信息只进 stderr:stdout 是给 Codex 的 JSON 通道,不能混。stderr 非空会被 TUI 当成 hook 错误显示,
	所以默认静默;需要排查时设 BSC_HOOK_DEBUG=1。"""
	if os.environ.get("BSC_HOOK_DEBUG"):
		sys.stderr.write("bsc-codex " + msg + "".join(f" {k}={v}" for k, v in fields.items()) + "\n")


def split_paras(text: str) -> list[str]:
	"""按空行切段,去掉代码围栏块(不翻译)。"""
	paras: list[str] = []
	buf: list[str] = []
	fence = False

	def flush() -> None:
		if buf and not fence:
			s = "\n".join(buf).strip()
			if s:
				paras.append(s)
		buf.clear()

	for line in text.split("\n"):
		if not fence and line.lstrip().startswith(("```", "~~~")):
			flush()
			fence = True
			buf.append(line)
		elif fence:
			buf.append(line)
			if line.lstrip().startswith(("```", "~~~")):
				fence = False
				buf.clear()
		elif line.strip() == "":
			flush()
		else:
			buf.append(line)
	flush()
	return paras


def needs_translation(text: str) -> bool:
	return not HAN_RUN.search(text) and bool(WORDS.search(text))


def translate(text: str, rid: str, timeout_s: float) -> str | None:
	body = json.dumps({"text": text, "rid": rid}).encode("utf-8")
	req = urllib.request.Request(TRANSLATE_URL, data=body, headers={"Content-Type": "application/json"}, method="POST")
	try:
		with urllib.request.urlopen(req, timeout=timeout_s) as resp:
			data = json.loads(resp.read().decode("utf-8"))
	except (urllib.error.URLError, OSError, ValueError) as e:
		log("translate.failed", rid=rid, error=str(e)[:120])
		return None
	zh = data.get("zh")
	if not isinstance(zh, str) or not zh:
		log("translate.empty", rid=rid)
		return None
	return zh


def main() -> int:
	import time

	started = time.monotonic()
	try:
		payload = json.loads(sys.stdin.read() or "{}")
	except ValueError:
		payload = {}
	if not isinstance(payload, dict):
		payload = {}
	text = payload.get("last_assistant_message")
	# stop_hook_active:这一回合已被别的 Stop 钩子续跑过——那还会再触发一次 Stop,现在不译,免得同一回合显示两次
	if payload.get("stop_hook_active") or not isinstance(text, str) or not text.strip():
		return emit(None)

	turn = str(payload.get("turn_id") or "")[-8:]
	parts: list[str] = []
	for i, para in enumerate(split_paras(text)):
		if not needs_translation(para):
			continue
		remaining = TOTAL_TIMEOUT_S - (time.monotonic() - started)
		if remaining <= 0.3:
			log("budget_exhausted", turn=turn, done=len(parts))
			break  # 时间不够就不翻剩下的:宁可少显示,也不拖住回合收尾
		zh = translate(para, f"codex-{turn}.{i + 1}" if turn else f"codex-{i + 1}", min(REQUEST_TIMEOUT_S, remaining))
		if zh:
			parts.append(zh)
	return emit("\n\n".join(parts) if parts else None)


def emit(message: str | None) -> int:
	"""退出 0 + JSON。没有译文就输出空对象:表示成功且无事可报。"""
	out = {"systemMessage": message} if message else {}
	sys.stdout.write(json.dumps(out, ensure_ascii=False))
	return 0


if __name__ == "__main__":
	try:
		sys.exit(main())
	except Exception as e:  # 钩子崩了不能拖住 Codex:静默成功退出
		log("crashed", error=repr(e)[:160])
		sys.exit(emit(None))
