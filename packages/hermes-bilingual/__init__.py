"""Bilingual-Sidecar · Hermes 插件:每条回答结束后,在它后面显示一张中文译文卡片。

纯显示:译文经 ctx.post_card 落在会话里,模型只看到一行不透明引用,译文本身不进模型上下文。
译文来自本地翻译内核(Bilingual-Sidecar 的 bsc-proxy):POST {translateUrl} {text, rid} → {zh, cached}。

契约(依据 Hermes 安装目录源码与 docs/user-guide/features/hooks.md):
- 回调收关键字参数,必须带 **kwargs;
- on_stream_end(final_text, finished, error, **kwargs) 是 observer 钩子,返回值被忽略,经后台线程派发;
- 卡片 text 上限 2000 字符;post_card 不能在 gateway 事件循环线程上同步调用。
- post_card 的目标:不传 session_key 时它读「当前上下文绑定的会话键」(contextvar)。on_stream_end 回调是在
  Hermes 捕获的上下文里派发的(agent/plugin_stream_hooks.py:队列项带 contextvars.Context),键有值;
  但我们自己起的翻译线程不继承它,所以必须在回调里先把键读出来,再显式传给 post_card(session_key=…)。
"""

from __future__ import annotations

import json
import logging
import os
import re
import threading
import urllib.error
import urllib.request
from typing import Any

log = logging.getLogger("hermes_cli.plugins.bilingual")

TRANSLATE_URL = os.environ.get("BSC_TRANSLATE_URL") or "http://127.0.0.1:18080/translate"
REQUEST_TIMEOUT_S = 8
CARD_TEXT_MAX = 2000  # gateway/plugin_cards.py TEXT_MAX
TAIL = "…"  # 截断标记(单字符,按字符数截,不涉及终端宽度)

# 与 omp 插件同一套判定:已是中文的段落不送翻译;没有英文单词的段落(代码、符号、数字)不送翻译
HAN_RUN = re.compile(r"[\u4e00-\u9fff]{4,}")
WORDS = re.compile(r"[A-Za-z]{3,}")

_seq = 0
_seq_lock = threading.Lock()


def _rid() -> str:
	"""请求 ID:hermes-text-<序号>。内核日志与 Hermes 日志靠它对账(./logs.sh rid <id>)。"""
	global _seq
	with _seq_lock:
		_seq += 1
		return f"hermes-text-{_seq}"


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


def translate(text: str, rid: str) -> str | None:
	"""POST 内核;返回译文或 None。日志带 rid,与内核侧的 translate.* 行对得上。"""
	body = json.dumps({"text": text, "rid": rid}).encode("utf-8")
	req = urllib.request.Request(TRANSLATE_URL, data=body, headers={"Content-Type": "application/json"}, method="POST")
	log.info("bilingual.translate.request rid=%s chars=%d", rid, len(text))
	try:
		with urllib.request.urlopen(req, timeout=REQUEST_TIMEOUT_S) as resp:
			data = json.loads(resp.read().decode("utf-8"))
	except urllib.error.HTTPError as e:
		log.warning("bilingual.translate.http_error rid=%s status=%s", rid, e.code)
		return None
	except (urllib.error.URLError, OSError, ValueError) as e:
		log.warning("bilingual.translate.failed rid=%s error=%s", rid, e)
		return None
	zh = data.get("zh")
	if not isinstance(zh, str) or not zh:
		log.warning("bilingual.translate.empty rid=%s", rid)
		return None
	log.info("bilingual.translate.ok rid=%s cached=%s", rid, data.get("cached") is True)
	return zh


def build_card(final_text: str, rid: str) -> str | None:
	"""翻完全部可译段落,拼成一张卡片;没有可译内容返回 None。超长按字符截断并加标记。"""
	parts: list[str] = []
	for i, para in enumerate(split_paras(final_text)):
		if not needs_translation(para):
			continue
		zh = translate(para, f"{rid}.{i + 1}")
		if zh:
			parts.append(zh)
	if not parts:
		return None
	card = "\n\n".join(parts)
	if len(card) > CARD_TEXT_MAX:
		card = card[: CARD_TEXT_MAX - len(TAIL)] + TAIL
	return card


def register(ctx: Any) -> None:
	"""Hermes 加载插件时调用一次。"""
	log.info("bilingual.loaded translate_url=%s", TRANSLATE_URL)

	def on_stream_start(**kwargs: Any) -> None:
		return None  # 只为让 Hermes 知道有流式观察者;不需要处理

	def on_stream_end(final_text: str = "", finished: bool = True, error: str | None = None, **kwargs: Any) -> None:
		text = (final_text or "").strip()
		if not text or error or not finished:
			if error:
				log.info("bilingual.stream_end rid=none reason=error detail=%s", str(error)[:120])
			return
		rid = _rid()
		# 趁上下文还在,读出这条流所属的会话键:翻译线程里读不到了(回合已结束,键已解绑)
		try:
			from gateway.session_context import bound_session_key

			session_key = bound_session_key()
		except Exception as e:  # 拿不到就退回「当前上下文」语义,由 post_card 自己报 no_conversation
			log.warning("bilingual.session_key.unavailable rid=%s error=%s", rid, e)
			session_key = ""
		if not session_key:
			log.warning("bilingual.session_key.missing rid=%s surface=%s session_id=%s", rid, kwargs.get("surface"), kwargs.get("session_id"))
		# observer 钩子里不能做耗时的事:翻译放后台线程,译完再 post_card(可从任意线程调用)
		worker = threading.Thread(target=_translate_and_post, args=(ctx, text, rid, session_key), name=f"bsc-bilingual-{rid}", daemon=True)
		worker.start()

	ctx.register_hook("on_stream_start", on_stream_start)
	ctx.register_hook("on_stream_end", on_stream_end)


def _translate_and_post(ctx: Any, text: str, rid: str, session_key: str = "") -> None:
	try:
		card = build_card(text, rid)
	except Exception:  # 插件后台线程里的异常不能冒出去
		log.exception("bilingual.translate.crashed rid=%s", rid)
		return
	if card is None:
		log.info("bilingual.card.skipped rid=%s reason=nothing_to_translate", rid)
		return
	result = ctx.post_card({"id": f"bsc-{rid}", "text": card}, **({"session_key": session_key} if session_key else {}))
	ok = isinstance(result, dict) and result.get("ok") is True
	(ok and log.info or log.warning)("bilingual.card.posted rid=%s ok=%s%s", rid, ok, "" if ok else f" error={result.get('error') if isinstance(result, dict) else result}")
