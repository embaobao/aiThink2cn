#!/usr/bin/env python3
"""checks/hermes-plugin.py — Hermes 插件的契约 + 显示配置测试(离线:假网关 + 假 ctx,不起 Hermes)。

钩子契约:register(ctx) 只注册一次 on_stream_start / on_stream_end;回调收关键字参数(**kwargs);
on_stream_end 在 observer 线程里立刻返回,翻译在后台线程完成后 ctx.post_card(带 session_key)。
显示配置:mode=off 不发卡 / translate_code 决定代码块送不送 / max_chars 截断。
真实 Hermes TUI 里的端到端效果由 checks/hermes-demo.sh 覆盖;两份 _bsc_kit.py 的一致性由 checks/kit-sync.py 断言。
用法:.venv/bin/python checks/hermes-plugin.py
"""
from __future__ import annotations

import importlib.util
import json
import logging
import sys
import threading
import types
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from types import SimpleNamespace

ROOT = Path(__file__).resolve().parents[1]
PKG = ROOT / "packages/hermes-bilingual"
PORT = 18098
REPLY = "The build finished without errors, and all three checks passed.\n\n```bash\nbsc-proxy --selfcheck   # keep_me_intact\n```\n\nNext I will run the browser check on a real page, then commit the result."
RESULTS: list[tuple[str, bool, str]] = []
STATE = {"config": {}, "seen": [], "session_key": "", "version": 0, "gets": 0, "not_modified": 0}


class _MemHandler(logging.Handler):
	"""收插件的日志:断言「逐段请求 ID」这种日志契约用,免得只能靠端到端检查才发现格式变了。"""

	def __init__(self) -> None:
		super().__init__(level=logging.INFO)
		self.lines: list[str] = []

	def emit(self, record: logging.LogRecord) -> None:
		self.lines.append(record.getMessage())


MEM = _MemHandler()


def check(name: str, ok: bool, detail: str = "") -> None:
	RESULTS.append((name, ok, detail))
	print(f"[{'PASS' if ok else 'FAIL'}] {name}" + (f" — {detail}" if detail and not ok else ""))


class FakeGateway(BaseHTTPRequestHandler):
	def log_message(self, *_: object) -> None:
		return

	def _send(self, code: int, obj: object, etag: str | None = None) -> None:
		body = json.dumps(obj, ensure_ascii=False).encode("utf-8")
		self.send_response(code)
		self.send_header("Content-Type", "application/json")
		self.send_header("Content-Length", str(len(body)))
		if etag:
			self.send_header("ETag", etag)
		self.end_headers()
		self.wfile.write(body)

	def do_GET(self) -> None:  # noqa: N802
		body = {"policy": STATE["config"].get("policy", {}), "display": STATE["config"].get("display", {}), "links": {}, "version": STATE["version"]}
		etag = f'"v{STATE["version"]}"'
		STATE["gets"] += 1
		if self.headers.get("If-None-Match") == etag:  # 和真网关一样:配置未变回 304
			STATE["not_modified"] += 1
			self.send_response(304)
			self.send_header("ETag", etag)
			self.end_headers()
			return
		self._send(200, body, etag=etag)

	def do_POST(self) -> None:  # noqa: N802
		req = json.loads(self.rfile.read(int(self.headers.get("Content-Length", "0"))) or b"{}")
		STATE["seen"].append(list(req.get("texts") or []))
		if STATE["config"].get("hang"):
			time.sleep(3)
		self._send(200, {"items": [{"zh": "译:" + t[:12], "cached": False, "rid": r} for t, r in zip(req.get("texts", []), req.get("rids", []))]})


def load_plugin() -> SimpleNamespace:
	"""按 Hermes 的方式把插件当包加载(__init__.py 里是相对导入 . _bsc_kit)。"""
	name = "bsc_hermes_under_test"
	spec = importlib.util.spec_from_file_location(name, PKG / "__init__.py", submodule_search_locations=[str(PKG)])
	mod = importlib.util.module_from_spec(spec)
	sys.modules[name] = mod
	kit_spec = importlib.util.spec_from_file_location(f"{name}._bsc_kit", PKG / "_bsc_kit.py")
	kit = importlib.util.module_from_spec(kit_spec)
	sys.modules[f"{name}._bsc_kit"] = kit
	kit_spec.loader.exec_module(kit)
	spec.loader.exec_module(mod)
	return mod


class FakeCtx:
	def __init__(self) -> None:
		self.hooks: dict[str, object] = {}
		self.cards: list[dict] = []
		self.post_kwargs: list[dict] = []
		self._lock = threading.Lock()

	def register_hook(self, name: str, cb: object) -> None:
		self.hooks[name] = cb

	def post_card(self, card: dict, **kwargs: object) -> dict:
		with self._lock:
			self.cards.append(card)
			self.post_kwargs.append(kwargs)
		return {"ok": True}


def wait_cards(ctx: FakeCtx, n: int = 1, timeout: float = 5.0) -> bool:
	deadline = time.time() + timeout
	while time.time() < deadline:
		if len(ctx.cards) >= n:
			return True
		time.sleep(0.05)
	return len(ctx.cards) >= n


def fire(ctx: FakeCtx, **kwargs: object) -> float:
	"""触发 on_stream_end,返回它自己的耗时(observer 钩子里不能阻塞)。"""
	t0 = time.perf_counter()
	ctx.hooks["on_stream_end"](**kwargs)
	return (time.perf_counter() - t0) * 1000


def main() -> int:
	# on_stream_end 会 import gateway.session_context.bound_session_key 读当前会话键(只有真实 Hermes 里有)。
	# 测试环境没有 gateway 包:放一个假的进去,才能验证「上下文里有键时,键被带进了 post_card」
	fake_gateway = types.ModuleType("gateway")
	fake_session_ctx = types.ModuleType("gateway.session_context")
	fake_session_ctx.bound_session_key = lambda: STATE["session_key"] or None  # type: ignore[attr-defined]
	fake_gateway.session_context = fake_session_ctx  # type: ignore[attr-defined]
	sys.modules["gateway"] = fake_gateway
	sys.modules["gateway.session_context"] = fake_session_ctx
	server = ThreadingHTTPServer(("127.0.0.1", PORT), FakeGateway)
	threading.Thread(target=server.serve_forever, daemon=True).start()
	STATE["config"] = {"display": {"mode": "zh_only", "translate_code": False, "max_chars": 2000}}

	plugin = load_plugin()
	plugin.kit.gateway_url = lambda: f"http://127.0.0.1:{PORT}"  # type: ignore[attr-defined]
	ctx = FakeCtx()
	STATE["session_key"] = "sess-abc123"
	_plugin_log = logging.getLogger("hermes_cli.plugins.bilingual")
	_plugin_log.addHandler(MEM)
	_plugin_log.setLevel(logging.INFO)  # 没配过的 logger 有效级别是 WARNING:info 在 logger 层就被滤掉,到不了 handler(Hermes 自己会配)
	plugin.register(ctx)
	good = dict(final_text=REPLY, finished=True, error=None, session_id="s1", surface="cli")

	print("=== 钩子契约 ===")
	check("register 只注册 on_stream_start / on_stream_end", set(ctx.hooks) == {"on_stream_start", "on_stream_end"}, str(set(ctx.hooks)))
	ms = fire(ctx, **good)
	check("on_stream_end 立刻返回(翻译在后台线程)", ms < 50, f"{ms:.0f}ms")
	check("译完后恰好发一张卡", wait_cards(ctx) and len(ctx.cards) == 1, f"cards={len(ctx.cards)}")
	check("卡片文本按段落顺序拼接", ctx.cards and ctx.cards[0]["text"] == "译:The build fi\n\n译:Next I will ", str(ctx.cards[:1]))
	check("卡片 id = bsc-<rid>", ctx.cards and ctx.cards[0]["id"].startswith("bsc-hermes-text-"), str(ctx.cards[:1]))
	check("批量接口:一段一趟里并发送出(不是每段一趟)", len(STATE["seen"]) == 1 and len(STATE["seen"][0]) == 2, str(STATE["seen"]))
	reqs = [l for l in MEM.lines if "bilingual.translate.request" in l]
	check("逐段记请求 ID(rid.1 / rid.2):./logs.sh rid <id>.N 要能从宿主侧查到", len(reqs) == 2 and "rid=hermes-text-1.1" in reqs[0] and "rid=hermes-text-1.2" in reqs[1], str(reqs))
	check("带 session_key 投递(否则 post_card 报 no_conversation)", bool(ctx.post_kwargs) and ctx.post_kwargs[0].get("session_key") == "sess-abc123", str(ctx.post_kwargs[:1]))
	check("load_policy 取到了网关的策略", plugin.POLICY["min_words"] == 2 and plugin.DISPLAY["mode"] == "zh_only", f"{plugin.POLICY} {plugin.DISPLAY}")
	for label, kw in (
		("空回答", dict(final_text="", finished=True)),
		("未完成的流", dict(final_text=REPLY, finished=False)),
		("出错的流", dict(final_text=REPLY, finished=True, error="boom")),
		("final_text=None", dict(final_text=None, finished=True)),
		("没有任何参数", {}),
	):
		before = len(ctx.cards)
		fire(ctx, **kw)
		time.sleep(0.3)
		check(f"{label}:不发卡", len(ctx.cards) == before, f"cards={len(ctx.cards)}")
	STATE["session_key"] = ""
	fire(ctx, **good)
	time.sleep(0.3)
	check("上下文里没有会话键:退回不带 session_key 投递(由 post_card 自己报 no_conversation)", bool(ctx.post_kwargs) and "session_key" not in ctx.post_kwargs[-1], str(ctx.post_kwargs[-1:]))
	STATE["session_key"] = "sess-abc123"

	print("\n=== 显示配置 ===")
	def fresh(display: dict, expect: int = 1) -> tuple[SimpleNamespace, FakeCtx]:
		"""expect = 期望发几张卡。期望 0 张时不能等「卡出现」(那会等满超时),改等一个短宽限期:
		真发了卡的话 0.5s 内一定看得到,断言仍然会红。"""
		STATE["config"] = {"display": display}
		STATE["seen"].clear()
		p = load_plugin()
		p.kit.gateway_url = lambda: f"http://127.0.0.1:{PORT}"  # type: ignore[attr-defined]
		c = FakeCtx()
		p.register(c)
		fire(c, **good)
		if expect:
			wait_cards(c, n=expect)
		else:
			time.sleep(0.5)
		return p, c

	p, c = fresh({"mode": "off", "translate_code": False, "max_chars": 2000}, expect=0)
	check("mode=off:不发卡也不打网关", not c.cards and STATE["seen"] == [], f"cards={len(c.cards)} seen={STATE['seen']}")

	p, c = fresh({"mode": "zh_only", "translate_code": False, "max_chars": 2000})
	check("translate_code=false:代码块不送译", len(STATE["seen"][0]) == 2 and not any("keep_me_intact" in t for t in STATE["seen"][0]), str(STATE["seen"]))

	p, c = fresh({"mode": "zh_only", "translate_code": True, "max_chars": 2000})
	check("translate_code=true:代码块整块作为一段送译(3 段)", len(STATE["seen"][0]) == 3 and "keep_me_intact" in STATE["seen"][0][1], str([t[:28] for t in STATE["seen"][0]]))
	check("translate_code=true:三段译文都进卡片", c.cards and c.cards[0]["text"].count("译:") == 3, str(c.cards[:1]))

	p, c = fresh({"mode": "zh_only", "translate_code": False, "max_chars": 20})
	check("max_chars=20:卡片截断到 20 字并以 … 结尾", c.cards and len(c.cards[0]["text"]) == 20 and c.cards[0]["text"].endswith("…"), str(c.cards[:1]))

	p, c = fresh({"mode": False, "translate_code": False, "max_chars": 2000}, expect=0)
	check("mode=false(YAML 把裸 off 读成布尔):按用户本意当成 off", not c.cards and STATE["seen"] == [], f"cards={len(c.cards)}")

	p, c = fresh({"mode": "weird", "translate_code": "yes", "max_chars": -5})
	check("非法枚举 / 怪值:按默认值工作,不崩", bool(c.cards) and p.DISPLAY["mode"] == "zh_only" and p.DISPLAY["max_chars"] == 2000, f"{p.DISPLAY}")

	print("\n=== 热重载(插件是常驻进程:不重新加载,配置变了下一回合就生效) ===")
	# fresh() 会重新加载插件,所以它只用来建基线;之后的所有 fire() 都用同一个已加载的 p —— 这才是「常驻进程」
	STATE["config"] = {"display": {"mode": "zh_only", "translate_code": False, "max_chars": 2000}}
	STATE["version"] = 1
	STATE["seen"].clear()
	p, c = fresh(STATE["config"]["display"])
	n_cards = len(c.cards)
	check("基线:已加载的插件发过卡", n_cards == 1, f"cards={n_cards}")

	nm0 = STATE["not_modified"]
	fire(c, **good)
	wait_cards(c, n=n_cards + 1)
	check("配置未变:每次回答都重拉,且走 304(不重传配置)", STATE["not_modified"] == nm0 + 1, f"304s={STATE['not_modified'] - nm0}")

	STATE["config"] = {"display": {"mode": "off", "translate_code": False, "max_chars": 2000}}
	STATE["version"] = 2  # 模拟网关热重载
	fire(c, **good)
	time.sleep(0.4)
	check("网关改成 mode=off:不重新加载,这一回合就不发卡", len(c.cards) == n_cards + 1, f"cards={len(c.cards)} (期望保持 {n_cards + 1})")
	check("插件内的 DISPLAY 跟着变了", p.DISPLAY["mode"] == "off", f"{p.DISPLAY}")

	STATE["config"] = {"display": {"mode": "zh_only", "translate_code": True, "max_chars": 30}}
	STATE["version"] = 3
	fire(c, **good)
	wait_cards(c, n=n_cards + 2)
	cards = c.cards
	check("网关改回 zh_only + translate_code + max_chars=30:下一回合全部生效", len(cards) == n_cards + 2 and cards[-1]["text"].endswith("…") and len(cards[-1]["text"]) <= 30 and "keep_me_intact" in STATE["seen"][-1][1], f"cards={len(cards)} last={cards[-1]['text']!r}" if cards else "no card")
	_plugin_log.setLevel(logging.ERROR)  # 下一步必然产生一条 load_failed warning,是预期行为:静音,免得离线套件里看着像故障
	server.shutdown()
	server.server_close()  # 真正释放端口:只 shutdown 的话端口还在 LISTEN,连接会被接受但没人应答
	n_cards = len(c.cards)
	ms = fire(c, **good)
	check("网关不在:重拉失败也照常用上一次的配置(不崩、不清空)", p.DISPLAY["mode"] == "zh_only" and p.DISPLAY["max_chars"] == 30, f"{p.DISPLAY}")
	check("网关不在:on_stream_end 仍然立刻返回(钩子里不能阻塞)", ms < 50, f"{ms:.0f}ms")

	failed = [n for n, ok, _ in RESULTS if not ok]
	print(f"\n{len(RESULTS) - len(failed)}/{len(RESULTS)} checks passed")
	return 1 if failed else 0


if __name__ == "__main__":
	sys.exit(main())
