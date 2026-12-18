"""自检用 mock(stdlib,无额外依赖):一个端口同时扮演 OpenAI / Anthropic 兼容上游与翻译后端。

路由:
  POST /v1/chat/completions              OpenAI 兼容上游(SSE 或 JSON,取决于 body.stream)
  POST /v1/messages                      Anthropic 兼容上游(SSE)
  POST /translator/v1/chat/completions   主翻译后端
  POST /translator/fallback/chat/completions  回退翻译后端
  GET  /__record                         收到的请求与翻译记录(JSON)
"""

import json
import re
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

RECORD = {"requests": [], "translations": []}
LOCK = threading.Lock()

# 段落 / 代码块 / 工具调用都拆成小 delta:反引号串与空行都跨 delta,验证围栏状态跨片保持
OPENAI_DELTAS = [
    {"role": "assistant", "content": ""},
    {"content": "Para one about the plan."},
    {"reasoning_content": "Thinking step one in more detail.\n\n"},
    {"content": "\n\nPara two explains things.\n\n"},
    {"content": "``"},
    {"content": "`python\nprint(\"a\")\n\nprint(\"b\")\n"},
    {"content": "```\n\n"},
    {"content": "Para three after code block ends."},
    {"tool_calls": [{"index": 0, "id": "call_1", "type": "function", "function": {"name": "get_time", "arguments": ""}}]},
    {"tool_calls": [{"index": 0, "function": {"arguments": "{\"tz\":\"UTC\"}"}}]},
    {"content": "\n\nTrailing para without blank line before stop"},
]
OPENAI_META = {"id": "chatcmpl-mock", "object": "chat.completion.chunk", "created": 1700000000, "model": "mock-model"}
OPENAI_PARAS = ["Para one about the plan.", "Para two explains things.", "Para three after code block ends.", "Trailing para without blank line before stop"]
OPENAI_REASONING_PARAS = ["Thinking step one in more detail."]
CODE_BODY = 'python\nprint("a")\n\nprint("b")\n'  # 围栏内含空行,必须不被切段、不被送去翻译

ANTHROPIC_EVENTS = [
    {"type": "message_start", "message": {"id": "msg_1", "type": "message", "role": "assistant", "model": "mock", "content": [], "stop_reason": None, "usage": {"input_tokens": 1, "output_tokens": 1}}},
    {"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}},
    {"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "Let me think about it a bit.\n\n"}},
    {"type": "ping"},
    {"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "Second thought, somewhat longer."}},
    {"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "sig=="}},
    {"type": "content_block_stop", "index": 0},
    {"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}},
    {"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "Hello text para, longer now.\n\nSecond text para, longer now."}},
    {"type": "content_block_stop", "index": 1},
    {"type": "content_block_start", "index": 2, "content_block": {"type": "tool_use", "id": "toolu_1", "name": "get_time", "input": {}}},
    {"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": "{\"tz\":\"UTC\"}"}},
    {"type": "content_block_stop", "index": 2},
    {"type": "message_delta", "delta": {"stop_reason": "tool_use", "stop_sequence": None}, "usage": {"output_tokens": 9}},
    {"type": "message_stop"},
]
ANTHROPIC_THINKING_PARAS = ["Let me think about it a bit.", "Second thought, somewhat longer."]
ANTHROPIC_TEXT_PARAS = ["Hello text para, longer now.", "Second text para, longer now."]

_SOURCE = re.compile(r"<source_text>\n(.*)\n</source_text>", re.S)


def openai_stream() -> bytes:
    out = [f"data: {json.dumps({**OPENAI_META, 'choices': [{'index': 0, 'delta': {'role': 'assistant', 'content': ''}, 'finish_reason': None}]})}\n\n"]
    for d in OPENAI_DELTAS:
        out.append(f"data: {json.dumps({**OPENAI_META, 'choices': [{'index': 0, 'delta': d, 'finish_reason': None}]})}\n\n")
    out.append(f"data: {json.dumps({**OPENAI_META, 'choices': [{'index': 0, 'delta': {}, 'finish_reason': 'tool_calls'}]})}\n\n")
    out.append(f"data: {json.dumps({**OPENAI_META, 'choices': []})}\n\n")
    out.append("data: [DONE]\n\n")
    return "".join(out).encode()


def anthropic_stream() -> bytes:
    return "".join(f"event: {e['type']}\ndata: {json.dumps(e)}\n\n" for e in ANTHROPIC_EVENTS).encode()


def translate_reply(path: str, body: dict) -> tuple[int, str]:
    """→ (HTTP 状态, 译文或拒答)。按源文关键字模拟各种失败形态。"""
    user = body["messages"][1]["content"]
    src = _SOURCE.search(user).group(1)
    with LOCK:
        RECORD["translations"].append({"path": path, "model": body["model"], "system": body["messages"][0]["content"], "user": user, "src": src})
    if "REFUSAL" in src:
        return 200, "好的,以下是译文:\n" + src
    if path.startswith("/translator/v1") and "ERR500" in src:
        return 500, "boom"
    if path.startswith("/translator/v1") and "HANG" in src:
        time.sleep(2.0)
    if "SLOW" in src:
        time.sleep(0.25)  # 慢后端(< timeout_s):验证流结束后尾段译文仍会落到 stdout
    prefix = "译:" if path.startswith("/translator/v1") else "回退译:"
    return 200, prefix + src[:10]


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def _record(self, body: bytes) -> str:
        with LOCK:
            # 头名统一小写:HTTP 头名不区分大小写,线上字节的大小写因平台 / 服务器而异(macOS 上是 X-Test-Header,
            # Linux 的 uvicorn/h11 会规范化成 x-test-header)。断言按小写取,不依赖线上大小写
            RECORD["requests"].append({"path": self.path, "headers": {k.lower(): v for k, v in self.headers.items()}, "anthropic_beta": self.headers.get_all("anthropic-beta") or [], "body": body.decode("utf-8", "replace")})
        return self.path

    def _send(self, status: int, data: bytes, ctype: str) -> None:
        self.send_response(status)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def _sse(self, data: bytes) -> None:
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Connection", "close")
        self.send_header("Set-Cookie", "a=1")
        self.send_header("Set-Cookie", "b=2")  # 同名重复头:代理必须逐条转发,不能逗号合并
        self.end_headers()
        # 逐事件 flush,制造真实的分片边界
        for ev in data.split(b"\n\n"):
            if ev:
                self.wfile.write(ev + b"\n\n")
                self.wfile.flush()
                time.sleep(0.005)
        self.close_connection = True

    def do_GET(self):
        if self.path == "/__record":
            with LOCK:
                data = json.dumps(RECORD, ensure_ascii=False).encode()
            return self._send(200, data, "application/json")
        self._send(404, b"{}", "application/json")

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("content-length") or 0))
        path = self._record(body)
        req = json.loads(body or b"{}")
        if path.startswith("/v1/chat/completions"):
            if req.get("stream"):
                return self._sse(openai_stream())
            return self._send(200, json.dumps({"id": "chatcmpl-mock", "object": "chat.completion", "choices": [{"index": 0, "message": {"role": "assistant", "content": "non-stream body"}, "finish_reason": "stop"}]}).encode(), "application/json")
        if path.startswith("/v1/messages"):
            if req.get("stream"):
                return self._sse(anthropic_stream())
            return self._send(200, json.dumps({"id": "msg_1", "type": "message", "content": [{"type": "text", "text": "non-stream body"}]}).encode(), "application/json")
        if path.endswith("/chat/completions"):
            status, zh = translate_reply(path.split("?")[0], req)
            if status != 200:
                return self._send(status, b'{"error":"boom"}', "application/json")
            return self._send(200, json.dumps({"choices": [{"message": {"role": "assistant", "content": zh}}]}, ensure_ascii=False).encode(), "application/json")
        self._send(404, b"{}", "application/json")


def start(port: int) -> ThreadingHTTPServer:
    srv = ThreadingHTTPServer(("127.0.0.1", port), Handler)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv
