"""演示用假上游(零成本):OpenAI 兼容 SSE 在 /v1,回复固定的英文(含思考块与代码块)。

把收到的对话请求记到 .work/omp-demo/requests.log,用来核对「译文没有进入发给模型的历史」。
翻译由真实内核完成(默认走免登录公共翻译),不在这里模拟。
"""

import json
import os
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

PORT = int(os.environ.get("BSC_FAKE_UPSTREAM_PORT") or 19095)  # omp-demo.sh 用默认;hermes-demo.sh 错开端口
REQUESTS_LOG = Path(os.environ.get("BSC_REQUESTS_LOG") or Path(__file__).resolve().parents[2] / ".work" / "omp-demo" / "requests.log")

# 英文段落:普通技术表述 + 一个以 "Below is" 开头的句子(内核守卫不该把它当拒答丢掉)
PARAS = [
    "The user greeted me. I should reply briefly and show how the build went.",
    "Let me outline the result first, then give the next step so nothing is ambiguous.",
    "I will keep the answer short.",
    "The build finished without errors, and all three checks passed.",
    "Below is the command that reproduces the verification locally:",
    "Next I will run the browser check on a real page, then commit the result.",
]
REASONING = [PARAS[0], f"{PARAS[1]}\n\n{PARAS[2]}"]  # 两个思考块,第二个含两段
# 第一个代码块带独立注释行:translate_code 开启时注释要被译、命令要原样(行尾注释 # keep_me_intact 仍算代码行)
CONTENT = [PARAS[3], "```bash\n# Verify the build before you commit anything.\nbsc-proxy --selfcheck   # keep_me_intact\n```", PARAS[4], "```bash\nnpm run check\n```", PARAS[5]]
# 检查可注入额外段落(显示配置 / 快速跳转的测试内容),不用改这份源码
_EXTRA = [p for p in os.environ.get("BSC_FAKE_EXTRA_PARA", "").split("\n\n") if p.strip()]
CONTENT = (_EXTRA + CONTENT) if os.environ.get("BSC_FAKE_EXTRA_FIRST") else (CONTENT + _EXTRA)  # 可放在开头或结尾:定位渲染截断问题用


def chunks(text: str, n: int = 3) -> list[str]:
	"""把一段文字切成 n 片,模拟流式输出。"""
	size = max(1, len(text) // n)
	return [text[i : i + size] for i in range(0, len(text), size)]


def sse_chunks() -> list[str]:
	out: list[str] = []

	def ev(delta: dict, finish=None) -> None:
		out.append("data: " + json.dumps({"id": "chatcmpl-demo", "object": "chat.completion.chunk", "created": 1700000000, "model": "mock", "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]}, ensure_ascii=False) + "\n\n")

	ev({"role": "assistant", "content": ""})
	for para in REASONING:
		for piece in chunks(para):
			ev({"reasoning_content": piece})
		ev({"reasoning_content": "\n\n"})  # 思考块之间用空行分隔,扩展才会按段切
	for para in CONTENT:
		for piece in chunks(para):
			ev({"content": piece})
		ev({"content": "\n\n"})
	ev({}, "stop")
	out.append("data: [DONE]\n\n")
	return out


class Handler(BaseHTTPRequestHandler):
	protocol_version = "HTTP/1.1"

	def log_message(self, *args) -> None:
		pass

	def _send(self, status: int, body: bytes, content_type: str) -> None:
		self.send_response(status)
		self.send_header("Content-Type", content_type)
		self.send_header("Content-Length", str(len(body)))
		self.end_headers()
		self.wfile.write(body)

	def do_GET(self) -> None:
		if self.path.rstrip("/").endswith("/models"):
			self._send(200, json.dumps({"object": "list", "data": [{"id": "mock", "object": "model"}]}).encode(), "application/json")
		else:
			self._send(404, b"{}", "application/json")

	def do_POST(self) -> None:
		body = json.loads(self.rfile.read(int(self.headers.get("content-length", "0"))) or b"{}")
		if not self.path.startswith("/v1/chat/completions"):
			self._send(404, b"{}", "application/json")
			return
		with REQUESTS_LOG.open("a", encoding="utf-8") as fh:
			fh.write(json.dumps({"stream": bool(body.get("stream")), "messages": [{"role": m.get("role"), "content": m.get("content")} for m in body.get("messages", [])]}, ensure_ascii=False) + "\n")
		if not body.get("stream"):
			self._send(200, json.dumps({"id": "chatcmpl-demo", "object": "chat.completion", "model": "mock", "choices": [{"index": 0, "message": {"role": "assistant", "content": "demo"}, "finish_reason": "stop"}]}).encode(), "application/json")
			return
		self.send_response(200)
		self.send_header("Content-Type", "text/event-stream")
		self.send_header("Cache-Control", "no-cache")
		self.send_header("Connection", "close")
		self.end_headers()
		for piece in sse_chunks():
			self.wfile.write(piece.encode())
			self.wfile.flush()
			time.sleep(0.12)
		self.close_connection = True


def main() -> None:
	REQUESTS_LOG.parent.mkdir(parents=True, exist_ok=True)
	server = ThreadingHTTPServer(("127.0.0.1", PORT), Handler)
	server.daemon_threads = True
	threading.Thread(target=server.serve_forever, daemon=True).start()
	print(f"fake upstream on http://127.0.0.1:{PORT}", flush=True)
	threading.Event().wait()


if __name__ == "__main__":
	main()
