#!/usr/bin/env python3
"""checks/claude-hook.py — Claude Code Stop 钩子的契约 + 显示配置 + 插件登记测试(离线:假网关,不打外网)。

契约(https://code.claude.com/docs/en/hooks 的 Stop 一节):退出 0、stdout 是纯文本(宿主按首尾字符判断 JSON:以 { 开头、
以 } 结尾会被当成钩子的控制输出)、没有译文时 stdout 为空、绝不输出 systemMessage / decision。
显示配置:mode=off 不译 / translate_code 决定代码块送不送 / max_chars 截断 / YAML 把裸 off 读成 false 的陷阱。
插件登记:hooks.json 只登记 Stop、命令经 ${CLAUDE_PLUGIN_ROOT} 找到脚本、登记的 timeout 大于钩子的时间预算。
marketplace.json 的条目与插件同名,README 里的安装 id 才装得到。
真实 Claude Code 会话里的显示效果不在本检查范围内。
用法:python3 checks/claude-hook.py
"""
from __future__ import annotations

import importlib.util
import json
import os
import re
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PKG = ROOT / "packages/claude-bilingual"
HOOK = PKG / "stop_hook.py"
PY = Path(sys.executable)  # 钩子只用标准库:拿什么解释器跑检查,就拿它跑钩子
REPLY = "The build finished without errors, and all three checks passed.\n\n```bash\nbsc-proxy --selfcheck   # keep_me_intact\n```\n\nNext I will run the browser check on a real page, then commit the result."
ZH = "译:"
WANT = f"{ZH}The build fi\n\n{ZH}Next I will "  # REPLY 的两段正文各回「译:<前 12 字>」,空行分隔
ON = {"display": {"mode": "zh_only", "translate_code": False, "max_chars": 2000}}
RESULTS: list[tuple[str, bool, str]] = []
STATE: dict = {"config": {}, "delay": 0.0, "zh": None, "posts": [], "rids": [], "config_hits": 0}
RELEASE = threading.Event()  # 慢翻译用例:钩子超时走了以后置位,假网关醒来就不再往已断开的连接里写
PORT = 0  # 由系统分配(main() 里填):不与并行的 codex-hook.py(固定 18099)撞端口

Result = tuple[int, bytes, str, float]  # (退出码, stdout 原始字节, stderr, 耗时秒)


def check(name: str, ok: bool, detail: str = "") -> None:
	RESULTS.append((name, ok, detail))
	print(f"[{'PASS' if ok else 'FAIL'}] {name}" + (f" — {detail}" if detail and not ok else ""))


class FakeGateway(BaseHTTPRequestHandler):
	"""假网关:GET /config 返回 STATE["config"];POST /translate/batch 等 STATE["delay"] 秒后回「译:<原文前 12 字>」
	(STATE["zh"] 给了就回它),并记下送来的段落与 rid。"""

	def log_message(self, *_: object) -> None:
		return

	def _send(self, code: int, obj: object) -> None:
		body = json.dumps(obj, ensure_ascii=False).encode("utf-8")
		self.send_response(code)
		self.send_header("Content-Type", "application/json")
		self.send_header("Content-Length", str(len(body)))
		self.end_headers()
		self.wfile.write(body)

	def do_GET(self) -> None:  # noqa: N802
		if self.path != "/config":
			return self._send(404, {"error": "not found"})
		STATE["config_hits"] += 1
		self._send(200, {"policy": STATE["config"].get("policy", {}), "display": STATE["config"].get("display", {}), "links": {}, "version": 0})

	def do_POST(self) -> None:  # noqa: N802
		if self.path != "/translate/batch":
			return self._send(404, {"error": "not found"})
		req = json.loads(self.rfile.read(int(self.headers.get("Content-Length", "0"))) or b"{}")
		texts, rids = list(req.get("texts") or []), list(req.get("rids") or [])
		STATE["posts"].append(texts)
		STATE["rids"].append(rids)
		if STATE["delay"] and RELEASE.wait(STATE["delay"]):
			return
		zh = STATE["zh"]
		self._send(200, {"items": [{"zh": zh if zh is not None else ZH + t[:12], "cached": False, "rid": r} for t, r in zip(texts, rids)]})


def run_hook(payload: object, env: dict[str, str] | None = None, gateway: str | None = None, argv: list[str] | None = None) -> Result:
	"""跑真实钩子(argv 给了就按它执行,否则用当前解释器跑 HOOK)。payload 是 bytes 就原样喂 stdin,否则按 JSON 序列化。"""
	e = {k: v for k, v in os.environ.items() if not k.startswith("BSC_") and k != "PYTHONIOENCODING"}  # 不受调用方环境污染
	e["BSC_GATEWAY_URL"] = gateway or f"http://127.0.0.1:{PORT}"
	e.update(env or {})
	raw = payload if isinstance(payload, bytes) else json.dumps(payload).encode("utf-8")
	STATE.update(posts=[], rids=[], config_hits=0)
	t0 = time.monotonic()
	p = subprocess.run(argv or [str(PY), str(HOOK)], input=raw, capture_output=True, env=e, cwd=str(ROOT), timeout=20)
	return p.returncode, p.stdout, p.stderr.decode("utf-8", "replace"), time.monotonic() - t0


def silent(res: Result) -> bool:
	"""静默成功:退出 0 且 stdout 为空 —— 所有「没有译文」的情形都必须这样。"""
	return res[0] == 0 and res[1] == b""


def text_of(res: Result) -> str:
	return res[1].decode("utf-8", "replace").rstrip("\n")


def sent() -> list[str]:
	"""第一趟(也是唯一一趟)批量翻译送去的段落。"""
	return STATE["posts"][0] if STATE["posts"] else []


def main() -> int:
	global PORT
	server = ThreadingHTTPServer(("127.0.0.1", 0), FakeGateway)
	PORT = server.server_address[1]
	threading.Thread(target=server.serve_forever, daemon=True).start()
	good = {"session_id": "sess-abcdef123456", "transcript_path": "/home/u/.claude/projects/p/00893aaf.jsonl", "cwd": "/home/u/p", "permission_mode": "default", "hook_event_name": "Stop", "stop_hook_active": False, "last_assistant_message": REPLY}  # session_id 的后 8 位是 ef123456
	STATE["config"] = ON

	print("=== 契约 ===")
	res = run_hook(good)
	check("正常回合:退出 0 + stdout 纯文本(不是 JSON)", res[0] == 0 and bool(res[1]) and not re.match(rb"\s*\{.*\}\s*$", res[1], re.S), f"code={res[0]} out={res[1][:80]!r}")
	check("译文含全部段落:按原顺序、空行分隔,末尾一个换行", res[1] == (WANT + "\n").encode("utf-8"), repr(res[1]))
	check("rid = claude-<session_id 后 8 位>.<段号>", STATE["rids"] == [["claude-ef123456.1", "claude-ef123456.2"]], str(STATE["rids"]))
	check("默认不写 stderr(排查才开 BSC_HOOK_DEBUG)", res[2] == "", res[2][:120])

	res = run_hook({**good, "stop_hook_active": True})
	check("stop_hook_active(这一轮是被别的 Stop 钩子续跑出来的):静默成功", silent(res), f"code={res[0]} out={res[1][:80]!r}")
	check("stop_hook_active:连网关都不碰", STATE["config_hits"] == 0 and STATE["posts"] == [], f"config_hits={STATE['config_hits']} posts={STATE['posts']}")

	for label, payload in (
		("非 JSON 输入", b"{not json"),
		("stdin 为空", b""),
		("stdin 是非法 UTF-8", b'{"last_assistant_message": "\xff\xfe the build finished with errors"}'),
		("JSON 是 null", b"null"),
		("JSON 是数组", b"[1]"),
		("缺 last_assistant_message", {"session_id": "s1"}),
		("last_assistant_message 是 null", {"last_assistant_message": None}),
		("last_assistant_message 不是字符串", {"last_assistant_message": 123}),
		("空消息", {"last_assistant_message": "   \n\t "}),
		("已是中文的回答(夹着英文命令,靠连续汉字判定)", {"last_assistant_message": "先用 npm run check 跑一遍检查，再提交结果并推送 pull request。"}),
		("纯代码回答", {"last_assistant_message": "```python\nprint(1)\n```"}),
	):
		res = run_hook(payload)
		check(f"{label}:静默成功,不崩", silent(res), f"code={res[0]} out={res[1][:80]!r} err={res[2][:80]!r}")

	print("\n=== 显示配置 ===")
	STATE["config"] = {"display": {"mode": "off", "translate_code": False, "max_chars": 2000}}
	res = run_hook(good)
	check("mode=off:不译(静默成功)", silent(res), f"code={res[0]} out={res[1][:80]!r}")
	check("mode=off:没有段落送到网关", STATE["posts"] == [], str(STATE["posts"]))

	STATE["config"] = ON
	run_hook(good)
	check("translate_code=false:代码块不送译(2 段)", len(sent()) == 2 and not any("keep_me_intact" in t for t in sent()), str([t[:30] for t in sent()]))

	STATE["config"] = {"display": {"mode": "bilingual", "translate_code": True, "max_chars": 2000}}
	res = run_hook(good)
	check("translate_code=true:带注释的代码块整块送译(3 段,顺序不变)", len(sent()) == 3 and sent()[1].startswith("```") and "keep_me_intact" in sent()[1], str([t[:30] for t in sent()]))
	check("mode=bilingual:三段译文都在输出里", res[0] == 0 and text_of(res).count(ZH) == 3, repr(text_of(res)))

	STATE["config"] = {"display": {"mode": "zh_only", "translate_code": False, "max_chars": 20}}
	res = run_hook(good)
	check("max_chars=20:截断到 20 字并以 … 结尾", res[0] == 0 and len(text_of(res)) == 20 and text_of(res).endswith("…"), f"len={len(text_of(res))} {text_of(res)!r}")

	STATE["config"] = {"display": {"mode": False, "translate_code": False, "max_chars": 2000}}  # YAML 把裸 off 读成 false
	res = run_hook(good)
	check("mode=false(YAML 把裸 off 读成布尔):按用户本意当成 off,不译", silent(res), f"code={res[0]} out={res[1][:80]!r}")

	STATE["config"] = {"display": {"mode": "not-a-mode", "translate_code": "yes", "max_chars": -5}}
	res = run_hook(good)
	check("非法枚举 / 怪值:不崩,按默认值工作", res[0] == 0 and text_of(res) == WANT, f"code={res[0]} out={text_of(res)!r}")
	STATE["config"] = ON

	looks_json = '{"note": "这段译文长得像 JSON 对象"}'
	STATE["zh"] = looks_json
	res = run_hook({"last_assistant_message": "This paragraph will come back looking like a JSON object."})
	STATE["zh"] = None
	check("译文以 { 开头:垫一行标签,让宿主仍按纯文本显示(不当成钩子控制输出)", res[0] == 0 and text_of(res) == "译文:\n\n" + looks_json, repr(text_of(res)))

	raw_in = json.dumps({"last_assistant_message": "The build finished — all good, nothing else to do here."}, ensure_ascii=False).encode("utf-8")
	res = run_hook(raw_in, env={"PYTHONIOENCODING": "latin-1"})
	check("stdio 编码不是 UTF-8(模拟 Windows 管道):原文不乱码地送译,译文按 UTF-8 输出", res[0] == 0 and text_of(res) == ZH + "The build fi" and sent() == ["The build finished — all good, nothing else to do here."], f"code={res[0]} out={text_of(res)!r} sent={sent()}")

	print("\n=== 网关缺席 / 出错 ===")
	res = run_hook(good, gateway="http://127.0.0.1:1", env={"BSC_HOOK_DEBUG": "1"})
	check("网关连不上:静默成功,2 秒内返回", silent(res) and res[3] < 2, f"code={res[0]} secs={res[3]:.2f} out={res[1][:80]!r}")
	check("网关连不上:debug 日志(前缀 bsc-claude)说明原因", "bsc-claude config.load_failed" in res[2], res[2][:80])
	res = run_hook(good, env={"BSC_GATEWAY_URL": "", "BSC_TRANSLATE_URL": f"http://127.0.0.1:{PORT}/translate"})
	check("旧环境变量名 BSC_TRANSLATE_URL(带 /translate)仍兼容", res[0] == 0 and text_of(res).startswith(ZH), f"code={res[0]} out={text_of(res)!r}")

	res = run_hook(good, env={"BSC_HOOK_TOTAL_TIMEOUT_S": "0"})
	check("时间预算为 0:不译但静默成功", silent(res), f"code={res[0]} out={res[1][:80]!r}")
	res = run_hook(good, env={"BSC_HOOK_TOTAL_TIMEOUT_S": "8s"})
	check("时间预算写成了非数字:按默认预算继续,不崩", res[0] == 0 and text_of(res) == WANT, f"code={res[0]} out={text_of(res)!r} err={res[2][:80]!r}")
	STATE["delay"] = 3.0
	res = run_hook(good, env={"BSC_HOOK_TOTAL_TIMEOUT_S": "1"})
	RELEASE.set()
	STATE["delay"] = 0.0
	check("慢翻译:被时间预算截断(静默成功,明显早于网关的 3 秒)", silent(res) and res[3] < 2.5, f"code={res[0]} secs={res[3]:.2f} out={res[1][:80]!r}")

	print("\n=== 插件登记 ===")
	plugin = json.loads((PKG / ".claude-plugin/plugin.json").read_text(encoding="utf-8"))
	name = plugin.get("name", "")
	reserved = ("claude-", "anthropic-", "anthropics-", "cc-plugin-")
	check("plugin.json:name 是 kebab-case、不是宿主保留的官方前缀、hooks 指向存在的文件", bool(re.fullmatch(r"[a-z0-9]+(-[a-z0-9]+)*", name)) and not name.startswith(reserved) and (PKG / plugin.get("hooks", "")).is_file(), f"name={name!r} hooks={plugin.get('hooks')!r}")
	market = json.loads((PKG / ".claude-plugin/marketplace.json").read_text(encoding="utf-8"))
	listings = [(p.get("name"), p.get("source")) for p in market.get("plugins", [])]
	check("marketplace.json:只有一个条目,名字同 plugin.json、source 指向插件目录本身(README 里的安装 id 才装得到)", listings == [(name, ".")], f"marketplace={market.get('name')!r} entries={listings}")
	hooks = json.loads((PKG / "hooks/hooks.json").read_text(encoding="utf-8"))["hooks"]
	handlers = [h for entries in hooks.values() for entry in entries for h in entry["hooks"]]
	check("hooks.json:只登记 Stop 事件(别的事件的 stdout 会进模型上下文)", set(hooks) == {"Stop"}, str(list(hooks)))
	spec = importlib.util.spec_from_file_location("bsc_claude_stop_hook", HOOK)
	mod = importlib.util.module_from_spec(spec)
	spec.loader.exec_module(mod)
	check("hooks.json:命令经 ${CLAUDE_PLUGIN_ROOT} 找脚本,登记的 timeout 大于钩子默认时间预算", all(h.get("type") == "command" and "${CLAUDE_PLUGIN_ROOT}" in " ".join([h.get("command", ""), *h.get("args", [])]) and h.get("timeout", 600) > mod.TOTAL_TIMEOUT_S for h in handlers), str(handlers))
	sub = lambda s: s.replace("${CLAUDE_PLUGIN_ROOT}", str(PKG))  # noqa: E731  宿主对 exec form 的做法:占位符替换后直接 spawn,不过 shell
	res = run_hook(good, argv=[sub(handlers[0]["command"]), *map(sub, handlers[0].get("args", []))])
	check("按 hooks.json 登记的命令原样执行(PATH 上的 python3)能得到译文", res[0] == 0 and text_of(res) == WANT, f"code={res[0]} out={text_of(res)!r} err={res[2][:160]!r}")

	server.shutdown()
	server.server_close()
	failed = [n for n, ok, _ in RESULTS if not ok]
	print(f"\n{len(RESULTS) - len(failed)}/{len(RESULTS)} checks passed")
	return 1 if failed else 0


if __name__ == "__main__":
	sys.exit(main())
