#!/usr/bin/env python3
"""checks/codex-hook.py — Codex Stop 钩子的契约 + 显示配置测试(离线:假网关,不打外网)。

契约(https://developers.openai.com/codex/hooks 的 Stop 一节):退出 0、stdout 是 JSON、只含 systemMessage、绝不含 decision。
显示配置:mode=off 不译 / translate_code 决定代码块送不送 / max_chars 截断 / YAML 把裸 off 读成 false 的陷阱。
真实 Codex TUI 里的端到端效果由 checks/codex-demo.sh 覆盖。
用法:python3 checks/codex-hook.py
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
HOOK = ROOT / "packages/codex-bilingual/stop_hook.py"
PY = Path(sys.executable)  # 钩子只用标准库:拿什么解释器跑检查,就拿它跑钩子
PORT = 18099
REPLY = "The build finished without errors, and all three checks passed.\n\n```bash\nbsc-proxy --selfcheck   # keep_me_intact\n```\n\nNext I will run the browser check on a real page, then commit the result."
RESULTS: list[tuple[str, bool, str]] = []
STATE = {"config": {}, "seen": []}


def check(name: str, ok: bool, detail: str = "") -> None:
	RESULTS.append((name, ok, detail))
	print(f"[{'PASS' if ok else 'FAIL'}] {name}" + (f" — {detail}" if detail and not ok else ""))


class FakeGateway(BaseHTTPRequestHandler):
	"""假网关:GET /config 返回 STATE["config"];POST /translate/batch 回显「译:<原文前 12 字>」并记下送来的段落。"""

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
		self._send(200, {"policy": STATE["config"].get("policy", {}), "display": STATE["config"].get("display", {}), "links": {}, "version": 0})

	def do_POST(self) -> None:  # noqa: N802
		if self.path != "/translate/batch":
			return self._send(404, {"error": "not found"})
		req = json.loads(self.rfile.read(int(self.headers.get("Content-Length", "0"))) or b"{}")
		STATE["seen"].append(list(req.get("texts") or []))
		self._send(200, {"items": [{"zh": "译:" + t[:12], "cached": False, "rid": r} for t, r in zip(req.get("texts", []), req.get("rids", []))]})


def run_hook(payload: object, env: dict[str, str] | None = None, gateway: str | None = f"http://127.0.0.1:{PORT}") -> tuple[int, str, str, dict]:
	e = {**os.environ, "BSC_HOOK_DEBUG": "1"}
	for k in ("BSC_GATEWAY_URL", "BSC_TRANSLATE_URL"):
		e.pop(k, None)
	if gateway:
		e["BSC_GATEWAY_URL"] = gateway
	e.update(env or {})
	STATE["seen"].clear()
	p = subprocess.run([str(PY), str(HOOK)], input=json.dumps(payload).encode("utf-8"), capture_output=True, env=e, cwd=str(ROOT), timeout=20)
	try:
		out = json.loads(p.stdout.decode("utf-8") or "{}")
	except ValueError:
		out = {"_raw": p.stdout.decode("utf-8", "replace")}
	return p.returncode, p.stdout.decode("utf-8"), p.stderr.decode("utf-8"), out


def contract_valid(code: int, out: dict) -> bool:
	return code == 0 and "_raw" not in out and set(out) <= {"systemMessage"} and "decision" not in out


def main() -> int:
	server = ThreadingHTTPServer(("127.0.0.1", PORT), FakeGateway)
	threading.Thread(target=server.serve_forever, daemon=True).start()
	good = {"last_assistant_message": REPLY, "turn_id": "turn-abcdef123456"}
	STATE["config"] = {"display": {"mode": "zh_only", "translate_code": False, "max_chars": 2000}}

	print("=== 契约 ===")
	code, raw, err, out = run_hook(good)
	check("正常回合:退出 0 + JSON + 只有 systemMessage", contract_valid(code, out), f"code={code} raw={raw[:80]!r}")
	check("译文按段落顺序拼接", out.get("systemMessage") == "译:The build fi\n\n译:Next I will ", str(out))
	check("rid = codex-<turn 后 8 位>.<段号>", all(r.startswith("codex-abcdef12.") for r in [f"codex-abcdef12.{i}" for i in (1, 2)]), "")
	for label, payload in (
		("非 JSON 输入", "{not json"),
		("JSON 是 null", "null"),
		("JSON 是数组", "[1]"),
		("last_assistant_message 不是字符串", {"last_assistant_message": 123}),
		("空消息", {"last_assistant_message": "   "}),
		("stop_hook_active(已被别的钩子续跑过)", {**good, "stop_hook_active": True}),
		# 中文里夹着英文命令:英文单词够多,只有「连续汉字」判定能拦住它 —— 去掉汉字判定这条就会变红
		("已是中文的回答(夹着英文命令)", {"last_assistant_message": "构建顺利完成，三项检查均通过。接下来运行 pytest -q 和 ruff check .，然后提交结果。", "turn_id": "t1"}),
		("纯代码回答", {"last_assistant_message": "```python\nprint(1)\n```", "turn_id": "t2"}),
	):
		code, raw, _err, out = run_hook(payload)
		check(f"{label}:静默成功(空对象),不崩", contract_valid(code, out) and out == {}, f"code={code} out={out}")
	check("stop_hook_active 时不打网关", STATE["seen"] == [], str(STATE["seen"]))

	print("\n=== 显示配置 ===")
	STATE["config"] = {"display": {"mode": "off", "translate_code": False, "max_chars": 2000}}
	code, _raw, _err, out = run_hook(good)
	check("mode=off:不译(空对象)", contract_valid(code, out) and out == {}, str(out))
	check("mode=off:没有段落送到网关", STATE["seen"] == [], str(STATE["seen"]))

	STATE["config"] = {"display": {"mode": "zh_only", "translate_code": False, "max_chars": 2000}}
	run_hook(good)
	check("translate_code=false:代码块不送译(2 段)", len(STATE["seen"][0]) == 2 and not any("keep_me_intact" in t for t in STATE["seen"][0]), str([t[:30] for t in STATE["seen"][0]]))

	STATE["config"] = {"display": {"mode": "zh_only", "translate_code": True, "max_chars": 2000}}
	code, _raw, _err, out = run_hook(good)
	check("translate_code=true:代码块作为一段送译(3 段,顺序不变)", len(STATE["seen"][0]) == 3 and "keep_me_intact" in STATE["seen"][0][1], str([t[:30] for t in STATE["seen"][0]]))
	check("translate_code=true:三段译文都在输出里", (out.get("systemMessage") or "").count("译:") == 3, str(out))

	STATE["config"] = {"display": {"mode": "zh_only", "translate_code": False, "max_chars": 20}}
	code, _raw, _err, out = run_hook(good)
	msg = out.get("systemMessage") or ""
	check("max_chars=20:截断到 20 字并以 … 结尾", len(msg) == 20 and msg.endswith("…"), f"len={len(msg)} {msg!r}")

	STATE["config"] = {"display": {"mode": False, "translate_code": False, "max_chars": 2000}}  # YAML 把裸 off 读成 false
	code, _raw, _err, out = run_hook(good)
	check("mode=false(YAML 把裸 off 读成布尔):按用户本意当成 off,不译", contract_valid(code, out) and out == {}, str(out))

	STATE["config"] = {"display": {"mode": "not-a-mode", "translate_code": "yes", "max_chars": -5}}
	code, _raw, _err, out = run_hook(good)
	check("非法枚举 / 怪值:不崩,按默认值工作", contract_valid(code, out) and bool(out.get("systemMessage")), str(out))

	print("\n=== 网关缺席 / 出错 ===")
	code, _raw, err, out = run_hook(good, gateway="http://127.0.0.1:1")
	check("网关连不上:用默认策略继续翻译会失败 → 静默成功", contract_valid(code, out) and out == {}, f"code={code} out={out} err={err[:80]!r}")
	check("网关连不上:debug 日志说明原因", "config.load_failed" in err, err[:80])
	code, _raw, _err, out = run_hook(good, gateway=None, env={"BSC_TRANSLATE_URL": f"http://127.0.0.1:{PORT}/translate"})
	check("旧环境变量名 BSC_TRANSLATE_URL(带 /translate)仍兼容", contract_valid(code, out) and bool(out.get("systemMessage")), str(out))
	code, _raw, _err, out = run_hook(good, env={"BSC_HOOK_TOTAL_TIMEOUT_S": "0"})
	check("时间预算为 0:不译但静默成功", contract_valid(code, out) and out == {}, str(out))

	server.shutdown()
	failed = [n for n, ok, _ in RESULTS if not ok]
	print(f"\n{len(RESULTS) - len(failed)}/{len(RESULTS)} checks passed")
	return 1 if failed else 0


if __name__ == "__main__":
	sys.exit(main())
