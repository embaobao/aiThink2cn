"""Bilingual-Sidecar · Hermes 插件:回答结束后,把整条回答译成中文,作为一张卡片显示在回答之后。

只进 UI:卡片是一条持久系统行,模型侧只看到一行不透明的引用,译文本身不进模型上下文。
译文来自翻译网关(Bilingual-Sidecar 的 bsc-gateway):POST {gateway}/translate/batch,一趟并发译完整篇。

钩子契约(https://hermes-agent.com/docs/developer-guide/plugins):
- register(ctx) 在加载时调用一次;ctx.register_hook("on_stream_end", cb) 订阅「流结束」;
- 回调一律收关键字参数(**kwargs):on_stream_end(final_text, finished, error, **kwargs);
- observer 钩子里不能做耗时的事:翻译放后台线程,译完再 ctx.post_card(可从任意线程调用)。

配置:只认网关 —— 环境变量 BSC_GATEWAY_URL(默认 http://127.0.0.1:18080);策略与显示配置在 register() 时向网关 /config 取,
取不到用默认值。能实现的显示项是 mode / translate_code / max_chars(卡片样式是 Hermes 的,思考文本默认不开放)。
共用逻辑在同目录 _bsc_kit.py(与 Codex 钩子目录里那份逐字节相同,checks/kit-sync.py 断言)。
"""

from __future__ import annotations

import logging
import threading
from typing import Any

from . import _bsc_kit as kit

log = logging.getLogger("hermes_cli.plugins.bilingual")

CARD_TEXT_MAX = 2000  # gateway/plugin_cards.py TEXT_MAX:宿主的硬上限,display.max_chars 只能比它小
TAIL = "…"  # 截断标记(单字符,按字符数截,不涉及终端宽度)

POLICY = dict(kit.DEFAULT_POLICY)
DISPLAY = dict(kit.DEFAULT_DISPLAY)

_seq = 0
_seq_lock = threading.Lock()


def _rid() -> str:
	"""请求 ID:hermes-text-<序号>。内核日志与 Hermes 日志靠它对账(./logs.sh rid <id>)。"""
	global _seq
	with _seq_lock:
		_seq += 1
		return f"hermes-text-{_seq}"


def load_policy(timeout_s: float = 3.0) -> None:
	"""向网关要策略与显示配置;失败只记一条 warning,继续用上一次的值。

	原地更新 POLICY / DISPLAY(不重新绑定):build_card / on_stream_end 通过模块全局名读它们。
	插件是常驻进程,所以每次回答结束都重拉一次(fetch_config 带 ETag,配置未变时是 304 的本地往返),
	网关热重载后不必重启 Hermes 就能用上新配置。
	timeout_s:在 observer 钩子里调用时必须很短(钩子里不能阻塞;正常是一次 304 的本地往返,几毫秒)。
	"""
	cfg = kit.fetch_config(timeout_s=timeout_s)
	if cfg is None:
		log.warning("bilingual.config.load_failed gateway=%s fallback=%s", kit.gateway_url(), {"policy": POLICY, "display": DISPLAY})
		return
	changed = POLICY != cfg["policy"] or DISPLAY != cfg["display"]
	POLICY.update(cfg["policy"])
	DISPLAY.update(cfg["display"])
	if changed:  # 只在真的变了时记一条:每次回答都重拉,未变时不刷日志
		log.info("bilingual.config.loaded gateway=%s policy=%s display=%s", kit.gateway_url(), POLICY, DISPLAY)


def build_card(final_text: str, rid: str) -> str | None:
	"""翻完全部可译段落,拼成一张卡片;没有可译内容返回 None。超长按字符截断并加标记。"""
	if DISPLAY["mode"] == "off":
		return None
	paras = [p for p in kit.split_paras(final_text, keep_code=DISPLAY["translate_code"]) if kit.wants(p, POLICY, DISPLAY)]
	if not paras:
		return None
	for i in range(len(paras)):  # 逐段记请求 ID:./logs.sh rid hermes-text-1.1 要能从宿主侧查到
		log.info("bilingual.translate.request rid=%s.%d chars=%d", rid, i + 1, len(paras[i]))
	zhs = kit.translate_batch(paras, [f"{rid}.{i + 1}" for i in range(len(paras))], POLICY["request_timeout_s"])  # 一趟批量
	if zhs is None:
		log.warning("bilingual.translate.failed rid=%s paras=%d", rid, len(paras))
		return None
	parts = [zh for zh, rid_i in zip(zhs, range(len(paras))) if zh]
	if not parts:
		log.warning("bilingual.translate.empty rid=%s paras=%d", rid, len(paras))
		return None
	log.info("bilingual.translate.ok rid=%s paras=%d ok=%d", rid, len(paras), len(parts))
	return kit.clip("\n\n".join(parts), min(CARD_TEXT_MAX, DISPLAY["max_chars"]), TAIL)  # 宿主硬上限兜底


def register(ctx: Any) -> None:
	"""Hermes 加载插件时调用一次。"""
	load_policy()
	log.info("bilingual.loaded gateway=%s", kit.gateway_url())

	def on_stream_start(**kwargs: Any) -> None:
		return None  # 只为让 Hermes 知道有流式观察者;不需要处理

	def on_stream_end(final_text: str = "", finished: bool = True, error: str | None = None, **kwargs: Any) -> None:
		text = (final_text or "").strip()
		if not text or error or not finished:
			if error:
				log.info("bilingual.stream_end rid=none reason=error detail=%s", str(error)[:120])
			return
		load_policy(timeout_s=0.5)  # 每次回答重拉:网关热重载的配置这一回合就生效(未变时是 304);钩子里不能阻塞,所以上限很短
		if DISPLAY["mode"] == "off":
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
