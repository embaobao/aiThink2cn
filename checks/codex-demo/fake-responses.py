"""假上游的 Responses API 端点(/v1/responses):Codex 0.177+ 只讲这个协议(不再支持 chat completions)。

发最小的合法事件序列,让沙箱里的 Codex 跑完一个回合:created → output_item.added(message) → content_part.added
→ 若干 output_text.delta → output_text.done → content_part.done → output_item.done → completed。
非流式请求直接返回一个完整的 response 对象。

用法:作为 CGI / 独立服务都行;这里由 checks/codex-demo.sh 起在 19098 端口。
"""

from __future__ import annotations

import json
import os
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

PORT = 19098
REQUESTS_LOG = Path(os.environ.get("BSC_REQUESTS_LOG") or Path(__file__).resolve().parents[2] / ".work" / "codex-demo" / "requests.log")

# 与 omp / Hermes 检查共用的固定英文回复(段落、代码块),便于横向对比三个宿主的表现
PARAS = [
    "The build finished without errors, and all three checks passed.",
    "```bash\nbsc-proxy --selfcheck   # keep_me_intact\n```",
    "Below is the command that reproduces the verification locally:",
    "```bash\nnpm run check\n```",
    "Next I will run the browser check on a real page, then commit the result.",
]
FULL_TEXT = "\n\n".join(PARAS)


def chunks(text: str, n: int = 12) -> list[str]:
	"""把整段回复切成 n 片,模拟流式输出。"""
	size = max(1, len(text) // n)
	return [text[i : i + size] for i in range(0, len(text), size)]


def sse(event: str, data: dict) -> bytes:
	return f"event: {event}\ndata: {json.dumps(data, ensure_ascii=False)}\n\n".encode("utf-8")


def stream_events() -> list[bytes]:
	rid, item_id, part_id, seq = "resp_bsc_demo", "msg_bsc_demo", "part_bsc_demo", 0

	def nxt(t: str, **data) -> bytes:
		nonlocal seq
		seq += 1
		return sse(t, {"type": t, "sequence_number": seq, **data})

	out = [
		nxt("response.created", response={"id": rid, "object": "response", "status": "in_progress", "output": []}),
		nxt("response.in_progress", response={"id": rid, "object": "response", "status": "in_progress", "output": []}),
		nxt("response.output_item.added", output_index=0, item={"id": item_id, "type": "message", "role": "assistant", "status": "in_progress", "content": []}),
		nxt("response.content_part.added", item_id=item_id, output_index=0, content_index=0, part={"type": "output_text", "text": "", "annotations": []}),
	]
	for piece in chunks(FULL_TEXT):
		out.append(nxt("response.output_text.delta", item_id=item_id, output_index=0, content_index=0, delta=piece))
	out += [
		nxt("response.output_text.done", item_id=item_id, output_index=0, content_index=0, text=FULL_TEXT),
		nxt("response.content_part.done", item_id=item_id, output_index=0, content_index=0, part={"type": "output_text", "text": FULL_TEXT, "annotations": []}),
		nxt(
			"response.output_item.done",
			output_index=0,
			item={"id": item_id, "type": "message", "role": "assistant", "status": "completed", "content": [{"type": "output_text", "text": FULL_TEXT, "annotations": []}]},
		),
		nxt(
			"response.completed",
			response={
				"id": rid,
				"object": "response",
				"status": "completed",
				"output": [{"id": item_id, "type": "message", "role": "assistant", "status": "completed", "content": [{"type": "output_text", "text": FULL_TEXT, "annotations": []}]}],
				"usage": {"input_tokens": 10, "output_tokens": 20, "total_tokens": 30},
			},
		),
	]
	return out


def full_response() -> dict:
	return {
		"id": "resp_bsc_demo",
		"object": "response",
		"status": "completed",
		"output": [{"id": "msg_bsc_demo", "type": "message", "role": "assistant", "status": "completed", "content": [{"type": "output_text", "text": FULL_TEXT, "annotations": []}]}],
		"usage": {"input_tokens": 10, "output_tokens": 20, "total_tokens": 30},
	}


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
			self._send(404, b"{\"error\":\"not found\"}", "application/json")

	def do_POST(self) -> None:
		raw = self.rfile.read(int(self.headers.get("content-length", "0")) or 0) or b"{}"
		if not self.path.rstrip("/").endswith("/responses"):
			self._send(404, b"{\"error\":\"not found\"}", "application/json")
			return
		body = json.loads(raw)
		# 记录对话历史(只取 message / function_call 输出项的文本),用于「译文没进模型历史」断言
		history = []
		for item in body.get("input", []) if isinstance(body.get("input"), list) else []:
			if isinstance(item, dict):
				content = item.get("content")
				text = ""
				if isinstance(content, list):
					text = "".join(str(c.get("text", "")) for c in content if isinstance(c, dict))
				elif isinstance(content, str):
					text = content
				history.append({"role": item.get("role"), "type": item.get("type"), "text": text})
		REQUESTS_LOG.parent.mkdir(parents=True, exist_ok=True)
		with REQUESTS_LOG.open("a", encoding="utf-8") as fh:
			fh.write(json.dumps({"stream": bool(body.get("stream")), "history": history}, ensure_ascii=False) + "\n")
		if body.get("stream"):
			self.send_response(200)
			self.send_header("Content-Type", "text/event-stream")
			self.send_header("Cache-Control", "no-cache")
			self.send_header("Connection", "close")
			self.end_headers()
			for ev in stream_events():
				self.wfile.write(ev)
				self.wfile.flush()
				time.sleep(0.05)
			self.close_connection = True
		else:
			self._send(200, json.dumps(full_response(), ensure_ascii=False).encode(), "application/json")


def main() -> None:
	REQUESTS_LOG.parent.mkdir(parents=True, exist_ok=True)
	server = ThreadingHTTPServer(("127.0.0.1", PORT), Handler)
	server.daemon_threads = True
	threading.Thread(target=server.serve_forever, daemon=True).start()
	print(f"fake Responses API on http://127.0.0.1:{PORT}", flush=True)
	threading.Event().wait()


if __name__ == "__main__":
	main()
