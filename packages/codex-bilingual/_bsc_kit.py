"""_bsc_kit.py — 回答结束型适配器(Hermes 插件 / Codex 钩子)共用的适配器工具:纯标准库、单文件、零依赖。

两个宿主都直接加载适配器目录里的文件,运行环境里不一定装了 bsc-translator 包,所以不能 import 内核 ——
这里是一份自带的标准库实现。两个适配器目录各放一份逐字节相同的拷贝(checks/kit-sync.py 断言一致)。

职责:
  fetch_config()        向网关要策略 + 显示配置(失败返回 None,调用方用默认值)
  split_paras()         按空行切段;代码围栏块按 keep_code 决定丢弃或整块保留
  needs_translation()   段落预筛(与内核 should_translate 同一语义;内核才是权威)
  wants()               段落最终是否送译:代码块只看 translate_code,其余看预筛
  translate_batch()     POST /translate/batch:一趟并发,按输入顺序返回
"""
from __future__ import annotations

import json
import re
import urllib.error
import urllib.request
from typing import Any

GATEWAY_URL_ENV = ("BSC_GATEWAY_URL", "BSC_TRANSLATE_URL")  # 新名优先;旧名(带 /translate)仍兼容
DEFAULT_POLICY = {"min_chars": 6, "min_words": 2, "han_run": 4, "word_run": 3, "request_timeout_s": 8}
# 回答结束型宿主只有一块显示区域:能实现的项是 mode / translate_code / max_chars;style / translate_thinking 由宿主决定
DEFAULT_DISPLAY = {"mode": "zh_only", "translate_code": False, "max_chars": 2000}
FENCE = ("```", "~~~")
_etag = ""  # 上次 /config 的 ETag;网关配置未变时回 304,常驻进程每次回答重拉几乎零成本
_cached: dict[str, Any] | None = None
# 网关请求不走代理:shell 里设了 http_proxy 而没把 127.0.0.1 写进 no_proxy 时,urllib 默认会把发往本机
# 网关的请求送进代理 —— 网关收不到、译文静默消失、不报任何错。显式给空的 ProxyHandler,urllib 就不读代理环境变量。
_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def gateway_url() -> str:
	"""适配器唯一需要从外部知道的东西:网关地址。"""
	import os

	for key in GATEWAY_URL_ENV:
		v = (os.environ.get(key) or "").strip()
		if v:
			return re.sub(r"/translate/?$", "", v).rstrip("/")
	return "http://127.0.0.1:18080"


def fetch_config(timeout_s: float = 2.0) -> dict[str, Any] | None:
	"""GET /config → {policy, display}(都已是校验过的数值);网关不在 / 返回异常时返回 None。

	带 If-None-Match:配置未变(304)时复用上次结果。常驻进程(Hermes 插件)因此可以在每次回答时重拉,
	网关热重载后不必重启宿主就能用上新配置。
	"""
	global _etag, _cached
	try:
		req = urllib.request.Request(f"{gateway_url()}/config")
		if _etag:
			req.add_header("If-None-Match", _etag)
		with _OPENER.open(req, timeout=timeout_s) as resp:
			_etag = resp.headers.get("ETag") or ""
			cfg = json.loads(resp.read().decode("utf-8"))
	except urllib.error.HTTPError as e:
		if e.code == 304 and _cached is not None:
			return _cached  # 配置未变
		return None
	except (urllib.error.URLError, OSError, ValueError):
		return None
	if not isinstance(cfg, dict):
		return None
	policy = dict(DEFAULT_POLICY)
	for key in policy:
		v = (cfg.get("policy") or {}).get(key)
		if isinstance(v, (int, float)) and not isinstance(v, bool) and v > 0:
			policy[key] = v
	display = dict(DEFAULT_DISPLAY)
	d = cfg.get("display") or {}
	# YAML 1.1 把裸的 off 读成布尔 false:网关已纠正,这里兜一道(旧版网关 / 直接读文件的宿主也不会把 off 当成非法值)
	mode = "off" if d.get("mode") is False else d.get("mode")
	if mode in ("bilingual", "zh_only", "off"):
		display["mode"] = mode
	display["translate_code"] = d.get("translate_code") is True
	if isinstance(d.get("max_chars"), (int, float)) and not isinstance(d.get("max_chars"), bool) and d["max_chars"] > 0:
		display["max_chars"] = int(d["max_chars"])
	_cached = {"policy": policy, "display": display}
	return _cached


def split_paras(text: str, keep_code: bool = False) -> list[str]:
	"""按空行切段。keep_code=False 丢弃代码围栏块;True 时整块(含围栏标记)作为一段 —— 代码本身由内核的遮罩保护。"""
	paras: list[str] = []
	buf: list[str] = []
	fence = False

	def flush() -> None:
		if buf:
			s = "\n".join(buf).strip()
			if s and not fence:
				paras.append(s)
		buf.clear()

	for line in text.split("\n"):
		if not fence and line.lstrip().startswith(FENCE):
			flush()
			fence = True
			buf.append(line)
		elif fence:
			buf.append(line)
			if line.lstrip().startswith(FENCE):
				fence = False
				if keep_code:
					paras.append("\n".join(buf))
				buf.clear()
		elif line.strip() == "":
			flush()
		else:
			buf.append(line)
	flush()
	return paras


def is_code(para: str) -> bool:
	return para.lstrip().startswith(FENCE)


def needs_translation(text: str, policy: dict[str, Any]) -> bool:
	"""段落预筛,与内核 should_translate 同一语义:太短 / 已是中文 / 长单词不够 都不送(省掉必然被拒的往返)。"""
	s = text.strip()
	if len(s) < policy["min_chars"]:
		return False
	if re.search(r"[\u4e00-\u9fff]{%d,}" % int(policy["han_run"]), s):
		return False
	return len(re.findall(r"[A-Za-z]{%d,}" % int(policy["word_run"]), s)) >= policy["min_words"]


def wants(para: str, policy: dict[str, Any], display: dict[str, Any]) -> bool:
	"""段落最终是否送译:代码块只看 translate_code(代码本来就没有英文句子),其余段落按预筛。"""
	if is_code(para):
		return bool(display["translate_code"])
	return needs_translation(para, policy)


def translate_batch(texts: list[str], rids: list[str], timeout_s: float) -> list[str | None] | None:
	"""POST /translate/batch。按输入顺序返回(译不出的位置是 None);整个请求失败返回 None。"""
	if not texts:
		return []
	body = json.dumps({"texts": texts, "rids": rids}).encode("utf-8")
	req = urllib.request.Request(f"{gateway_url()}/translate/batch", data=body, headers={"Content-Type": "application/json"}, method="POST")
	try:
		with _OPENER.open(req, timeout=timeout_s) as resp:
			data = json.loads(resp.read().decode("utf-8"))
	except (urllib.error.URLError, OSError, ValueError):
		return None
	items = data.get("items") if isinstance(data, dict) else None
	if not isinstance(items, list):
		return None
	out: list[str | None] = []
	for item in items:
		zh = item.get("zh") if isinstance(item, dict) else None
		out.append(zh if isinstance(zh, str) and zh else None)
	while len(out) < len(texts):
		out.append(None)
	return out[: len(texts)]


def clip(text: str, max_chars: int, tail: str = "…") -> str:
	return text if len(text) <= max_chars else text[: max_chars - len(tail)] + tail
