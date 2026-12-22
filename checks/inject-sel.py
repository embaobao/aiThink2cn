#!/usr/bin/env python3
"""checks/inject-sel.py — CDP 注入器的多宿主自检:inject.hosts 路由 + inject.js 按宿主选 DOM 锚点。

headless Chrome 开两页 —— Orca 锚点页、按 WorkBuddy 类名搭的假页面(同一个 CDP 端点,靠 url_match 区分)——
daemon 认出宿主、带 host 注入 inject.js;假网关记下每页送译的文本:哪些元素被当成翻译目标一目了然。
离线:不联网、不启动 Orca / WorkBuddy;WorkBuddy 那页按 CSS Module 类名搭,不代表真实 DOM。
运行:python3 checks/inject-sel.py(需本机 Chrome;CHROME 可指定可执行文件)
"""
from __future__ import annotations

import json
import os
import re
import shutil
import signal
import subprocess
import sys
import threading
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
INJECTOR = ROOT / "packages" / "orca-injector"
CHROME = os.environ.get("CHROME") or "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
GW_PORT = 18093  # 假网关:同时提供两个测试页(18089 / 19099 / 19226 归 checks/dsh-demo.sh)
CDP_PORT = 19092  # headless Chrome 的 --remote-debugging-port
BASE = f"http://127.0.0.1:{GW_PORT}"
WORK = ROOT / ".work" / "inject-sel-run"
PROFILE = WORK / "profile"
RESULTS: list[tuple[str, bool, str]] = []
LOCK = threading.Lock()
TEXTS: list[str] = []  # 送译文本,按到达顺序
MARKERS: dict[str, int] = {}  # 标记 → 打标记时 TEXTS 的长度
STATE = {"go": False}
DAEMON_LOG: list[str] = []

TEXT = "the quick brown fox jumps over the lazy dog and keeps running across the open field"
# 每个元素的开头一个记号:假网关只记文本,断言按记号数
ORCA_PAGE = f"""<!doctype html><meta charset="utf-8"><title>orca</title><body>
<div data-native-chat-message-id="m1"><p>ORCA-P {TEXT}</p></div>
<div class="_skeletonAssistantMessage_1rwwx_44"><p>WB-IN-ORCA {TEXT}</p></div>
"""
# WorkBuddy 侧的类名取自 app.asar(5.13.2)的 CSS Module:外层容器 / 骨架屏 / 用户消息 / 输入区。
# USER / BUBBLE / COMPOSER / EDITABLE 四块自己都命中 WorkBuddy 的 target(类名含 assistantMessage),
# 只靠外层的排除项拦住 —— 排除项一漏,它们的记号就会出现在送译文本里。
WB_PAGE = f"""<!doctype html><meta charset="utf-8"><title>wb</title><body>
<div class="_skeletonAssistantMessage_1rwwx_44"><p>ASSISTANT {TEXT}</p><div class="_assistantMessageContent_ttf8p_190"><span>NESTED {TEXT}</span></div></div>
<div class="_assistantMessage_ttf8p_178 cb-assistant-message"><p>ASSISTANT2 {TEXT}</p></div>
<div class="_skeletonUserMessage_1rwwx_26"><div class="assistantMessage-quote"><p>USER {TEXT}</p></div></div>
<div class="_userMessageBubble_h5v4w_8"><div class="assistantMessage-quote"><p>BUBBLE {TEXT}</p></div></div>
<div class="wb-home-composer"><div class="assistantMessage-quote"><p>COMPOSER {TEXT}</p></div></div>
<div contenteditable="true"><div class="assistantMessage-quote"><p>EDITABLE {TEXT}</p></div></div>
<div data-native-chat-message-id="x"><p>ORCA-IN-WB {TEXT}</p></div>
<script>
  // click → inject.js 补扫。间隔必须大于 TRANSLATE_DELAY_MS(1s)+ 补扫防抖(0.3s):
  // 每次补扫都会重置元素的防抖计时,点得比它密反而永远翻不出来
  setInterval(() => document.body.click(), 1700);
  // 等检查放行(两页都按各自宿主注入完)后,再做一次「没带 host」的注入 —— 等价于手动在控制台粘贴 inject.js
  (async () => {{
    while (!(await (await fetch("/go")).json()).go) await new Promise((r) => setTimeout(r, 200));
    await fetch("/marker", {{ method: "POST", body: "reinject-without-host" }});
    const src = await (await fetch("/inject.js")).text();
    delete window.__BSCFG__.host;
    window.__BSC_REINJECT__ = true;
    (0, eval)(src);
  }})();
</script>
"""
# 两个宿主共用一个 CDP 端点,全靠 url_match 区分 —— 路由错了页面就会按另一张选择器表扫描。
# daemon 不读配置文件:这段经假网关的 /config 下发(真网关里是配置的 inject 段)
INJECT = {
	"hosts": [
		{"name": "orca", "cdp_url": f"http://127.0.0.1:{CDP_PORT}", "url_match": r"orca\.html"},
		{"name": "workbuddy", "cdp_url": f"http://127.0.0.1:{CDP_PORT}", "url_match": r"wb\.html"},
	],
	"poll_interval_s": 0.3,
	"log": {"dir": str(WORK / "logs")},
}


def check(name: str, ok: bool, detail: str = "") -> None:
	RESULTS.append((name, ok, detail))
	print(f"[{'PASS' if ok else 'FAIL'}] {name}" + (f" — {detail}" if detail and not ok else ""))


class FakeGateway(BaseHTTPRequestHandler):
	"""假网关:两个测试页 + /inject.js + /config;POST /translate 只记文本、回固定译文;/go 与 /marker 是检查与页面之间的信号。"""

	def log_message(self, *_: object) -> None:
		return

	def _send(self, body: bytes, ctype: str, code: int = 200) -> None:
		self.send_response(code)
		self.send_header("Content-Type", ctype)
		self.send_header("Content-Length", str(len(body)))
		self.end_headers()
		self.wfile.write(body)

	def do_GET(self) -> None:
		pages = {"/orca.html": ORCA_PAGE, "/wb.html": WB_PAGE}
		path = self.path.split("?")[0]
		if path in pages:
			self._send(pages[path].encode(), "text/html; charset=utf-8")
		elif path == "/inject.js":
			self._send((INJECTOR / "inject.js").read_bytes(), "text/javascript; charset=utf-8")
		elif path == "/config":
			config = {"policy": {}, "display": {"style": "card"}, "links": {"enabled": True, "providers": ["jump"]}, "inject": INJECT, "version": 1}
			self._send(json.dumps(config).encode(), "application/json")
		elif path == "/go":
			self._send(json.dumps({"go": STATE["go"]}).encode(), "application/json")
		else:
			self._send(b"not found", "text/plain", 404)

	def do_POST(self) -> None:
		body = self.rfile.read(int(self.headers.get("Content-Length") or 0)).decode()
		with LOCK:
			if self.path == "/marker":
				MARKERS[body] = len(TEXTS)
			else:
				TEXTS.append(str(json.loads(body).get("text", "")))
		self._send(json.dumps({"zh": "译文", "cached": False}).encode(), "application/json")


def has(prefix: str, pool: list[str] | None = None) -> bool:
	return any(t.startswith(prefix + " ") for t in (TEXTS if pool is None else pool))


def count(prefix: str) -> int:
	return sum(t.startswith(prefix + " ") for t in TEXTS)


def until(pred, label: str, timeout_s: float) -> None:
	deadline = time.time() + timeout_s
	while not pred():
		if time.time() > deadline:
			raise TimeoutError(f"timeout waiting for: {label}")
		time.sleep(0.1)


def daemon_said(pattern: str) -> bool:
	return any(re.search(pattern, line) for line in DAEMON_LOG)


def pids_matching(pattern: re.Pattern[str]) -> set[int]:
	"""按完整命令行找进程。"""
	out = subprocess.run(["ps", "-axo", "pid=,command="], capture_output=True, text=True, check=False).stdout
	return {int(pid) for pid, cmd in (line.strip().split(None, 1) for line in out.splitlines() if line.strip()) if pattern.search(cmd)}


# Chrome 一启动就拉起 crashpad 处理器与 GoogleUpdater,它们不随 Chrome 退出:只结束本次运行前后差集里的那些
CHROME_HELPERS = re.compile(r"Google Chrome\.app/Contents|GoogleUpdater")


def chrome_helpers() -> set[int]:
	return pids_matching(CHROME_HELPERS) if sys.platform == "darwin" else set()  # 别处容器退出即清


def stop(proc: subprocess.Popen | None, sig: int) -> None:
	"""先发信号等它真正退出,5s 不退再 SIGKILL:SIGKILL 只杀主进程,会把 Chrome 的子进程丢成孤儿。"""
	if proc is None or proc.poll() is not None:
		return
	proc.send_signal(sig)
	try:
		proc.wait(timeout=5)
	except subprocess.TimeoutExpired:
		proc.kill()
		proc.wait(timeout=5)


def cleanup(chrome: subprocess.Popen | None, daemon: subprocess.Popen | None, helpers_before: set[int]) -> None:
	stop(daemon, signal.SIGINT)
	stop(chrome, signal.SIGTERM)
	time.sleep(1.5)
	for pid in chrome_helpers() - helpers_before:
		try:
			os.kill(pid, signal.SIGTERM)
		except ProcessLookupError:
			continue
	own = re.compile(re.escape(str(PROFILE)))
	for pid in pids_matching(own):
		try:
			os.kill(pid, signal.SIGKILL)
		except ProcessLookupError:
			continue
	time.sleep(0.5)
	check("收尾:没有残留本次拉起的 Chrome 进程", not pids_matching(own))


def main() -> int:
	if not Path(CHROME).exists():
		print(f"INJECT-SEL FAILED: no Chrome at {CHROME} (set CHROME to a binary)")
		return 2
	shutil.rmtree(WORK, ignore_errors=True)
	(WORK / "logs").mkdir(parents=True)
	server = ThreadingHTTPServer(("127.0.0.1", GW_PORT), FakeGateway)  # 端口被占会在这里抛 OSError:先看 lsof -iTCP:<port>
	threading.Thread(target=server.serve_forever, daemon=True).start()

	chrome = daemon = None
	helpers_before = chrome_helpers()
	try:
		chrome = subprocess.Popen(
			[
				CHROME,
				"--headless=new",
				f"--remote-debugging-port={CDP_PORT}",
				f"--user-data-dir={PROFILE}",
				"--no-first-run",
				"--no-default-browser-check",
				"--disable-gpu",
				"--disable-extensions",
				"--disable-crash-reporter",
				"--noerrdialogs",
				"--disable-background-timer-throttling",
				"--disable-renderer-backgrounding",
				f"{BASE}/orca.html",
			],
			stdin=subprocess.DEVNULL,
			stdout=subprocess.DEVNULL,
			stderr=subprocess.DEVNULL,
		)
		until(cdp_ready, "chrome cdp endpoint", 15)
		# headless 的命令行只认一个 URL(再给就报 Multiple targets are not supported 并退出):第二页走 DevTools 的 /json/new
		with urllib.request.urlopen(urllib.request.Request(f"http://127.0.0.1:{CDP_PORT}/json/new?{BASE}/wb.html", method="PUT"), timeout=5) as res:
			res.read()
		daemon = subprocess.Popen(
			["node", "daemon.js"],
			cwd=INJECTOR,
			env={**os.environ, "TCN_GATEWAY_URL": BASE},
			stdout=subprocess.DEVNULL,
			stderr=subprocess.PIPE,
		)
		threading.Thread(target=read_stderr, args=(daemon,), daemon=True).start()

		until(lambda: has("ASSISTANT") and has("ASSISTANT2") and has("ORCA-P"), "both pages injected by their own host", 25)
		STATE["go"] = True
		until(lambda: "reinject-without-host" in MARKERS, "page re-injected without host", 15)
		until(lambda: has("ORCA-IN-WB"), "host-less injection falls back to the orca table", 15)
		time.sleep(2.0)  # 给补扫留时间:该被排除的元素若漏网,这时已经送到网关

		sent = sorted({t.split(" ", 1)[0] for t in TEXTS})
		n_cut = MARKERS["reinject-without-host"]
		outer = [t for t in TEXTS if t.startswith("ASSISTANT ")]

		# 注入有两条路:target 一出现就注入;页面还没提交导航时 inject.js 读 localStorage 会抛 SecurityError,
		# 由 5s 后的心跳补注入(日志带 (reinject))。两条路都算路由正确,不能只认第一条
		check("inject.hosts 路由:两页各按自己的宿主注入,日志带 host", daemon_said(rf"target \S+ {BASE}/orca\.html host=orca") and daemon_said(rf"target \S+ {BASE}/wb\.html host=workbuddy") and daemon_said(r"injected \S+ (?:\(reinject\) )?-> \S+ host=orca") and daemon_said(r"injected \S+ (?:\(reinject\) )?-> \S+ host=workbuddy"), "daemon log:\n" + "\n".join(DAEMON_LOG[-25:]))
		check("Orca 表:只翻 Orca 锚点段", count("ORCA-P") == 1 and not has("WB-IN-ORCA"), f"sent: {sent}")
		check("WorkBuddy target:大写 / 小写两个片段各命中一个消息容器", count("ASSISTANT") == 1 and count("ASSISTANT2") == 1, f"sent: {sent}")
		check("外层优先:嵌套的 assistantMessageContent 不单独送译,文本并进外层", not has("NESTED") and len(outer) == 1 and "NESTED " in outer[0], f"ASSISTANT requests: {outer}")
		check("WorkBuddy skip:用户气泡 / 输入区 / contenteditable 里的命中不送译", not any(has(mark) for mark in ("USER", "BUBBLE", "COMPOSER", "EDITABLE")), f"sent: {sent}")
		check("host=workbuddy 期间不碰 Orca 锚点", not has("ORCA-IN-WB", TEXTS[:n_cut]), f"sent before marker: {TEXTS[:n_cut]}")
		check("没带 host(手动在控制台粘贴)→ 回落 orca 表", count("ORCA-IN-WB") == 1, f"sent: {sent}")
	except Exception as err:  # noqa: BLE001 — 检查脚本:任何失败都要带着现场退出
		check(str(err), False, "daemon log tail:\n" + "\n".join(DAEMON_LOG[-25:]) + f"\nsent: {TEXTS}")
	finally:
		cleanup(chrome, daemon, helpers_before)
		server.shutdown()
	if all(ok for _, ok, _ in RESULTS):
		shutil.rmtree(WORK, ignore_errors=True)  # 失败时留着 .work/inject-sel-run/logs 看现场
	else:
		print(f"kept {WORK} for diagnosis")
	passed = sum(ok for _, ok, _ in RESULTS)
	print(f"\n{passed}/{len(RESULTS)} passed")
	return 0 if passed == len(RESULTS) else 1


def cdp_ready() -> bool:
	try:
		with urllib.request.urlopen(f"http://127.0.0.1:{CDP_PORT}/json/version", timeout=1) as res:
			return res.status == 200
	except OSError:
		return False


def read_stderr(proc: subprocess.Popen) -> None:
	for raw in proc.stderr:
		DAEMON_LOG.append(raw.decode(errors="replace").rstrip())


if __name__ == "__main__":
	sys.exit(main())
