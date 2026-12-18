"""server.py — CLI 旁路翻译代理:透传 OpenAI / Anthropic 流式响应,把段落译文以 [译] 引用块注入(或打到 stdout)。"""

# 可选适配器:翻译网关(bsc-gateway)才是所有适配器的唯一入口。本模块只在流式转发时进程内调用内核,
# 自己不暴露 /translate —— 不留第二个翻译入口。

import asyncio
import json
import logging
from collections.abc import AsyncIterator, Callable
from contextlib import asynccontextmanager

import httpx
import uvicorn
from bsc_translator import logging_jsonl
from fastapi import FastAPI, HTTPException, Request
from fastapi.responses import JSONResponse, Response, StreamingResponse
from starlette.background import BackgroundTask
from starlette.datastructures import MutableHeaders

from bsc_translator import HTTP, Translator, load_config, quote

log = logging.getLogger("bsc.proxy")
_RID_SEQ = 0
_SINK: logging.Handler | None = None  # 旁路模式的译文落到 logs/translations.log(纯文本),与日志分开


def _next_rid() -> str:
    """宿主没带请求 ID 时(CLI 代理 / Orca 页面)由代理生成:proxy-<序号>。"""
    global _RID_SEQ
    _RID_SEQ += 1
    return f"proxy-{_RID_SEQ}"

HOP_BY_HOP = frozenset(
    ("host", "content-length", "transfer-encoding", "connection", "keep-alive",
     "proxy-authenticate", "proxy-authorization", "te", "trailer", "upgrade")
)
# content-encoding 同样不能转发:httpx 已把上游响应体解压,长度/编码头都对不上了;
# date / server 由 uvicorn 自己前置,再转发上游的就是重复头
_DROP_RESP_HEADERS = HOP_BY_HOP | {"content-encoding", "date", "server"}
CORS = {"Access-Control-Allow-Origin": "*", "Access-Control-Allow-Methods": "POST, OPTIONS", "Access-Control-Allow-Headers": "Content-Type"}


def sse(obj: dict, event: str | None = None) -> bytes:
    head = f"event: {event}\n" if event else ""
    return f"{head}data: {json.dumps(obj, ensure_ascii=False)}\n\n".encode("utf-8")


class _Channel:
    """一路可翻译文本(OpenAI 的 content / reasoning_content,Anthropic 的一个 block)。
    跟踪 ``` 围栏(≥3 个反引号开围栏并记下长度,≥ 该长度的串才关围栏,所以 ```` 里嵌 ``` 不算;
    跨 delta 保持),只在围栏外按 \\n\\n 切段。"""

    def __init__(self, stream: "_Stream", render: Callable[[str], bytes]):
        self.stream = stream
        self.render = render
        self.buf = ""
        self.pos = 0
        self.in_fence = False
        self.fence_len = 0
        self.gate = asyncio.Event()  # 链头无需等待
        self.gate.set()
        self.held: list[bytes] = []  # 围栏未关时扣住的译文事件

    def feed(self, text: str) -> None:
        buf, i = self.buf + text, self.pos
        while True:
            j_bt = buf.find("`", i)
            j_nl = -1 if self.in_fence else buf.find("\n\n", i)
            found = [j for j in (j_bt, j_nl) if j != -1]
            if not found:
                break
            j = min(found)
            if j == j_bt:
                k = j
                while k < len(buf) and buf[k] == "`":
                    k += 1
                if k == len(buf):
                    break  # 串尾反引号可能被 delta 截断,留到下一片再判长度
                n = k - j
                if self.in_fence and n < self.fence_len:
                    i = k  # 围栏内更短的反引号串是内容(```` 里嵌 ```)
                elif self.in_fence:
                    self.in_fence = False
                    buf, i = buf[k:], 0  # 关围栏:丢掉代码,围栏后的文字重新成段
                elif n >= 3:
                    self.in_fence, self.fence_len = True, n
                    self.stream.submit(self, buf[:j].strip())  # 开围栏:围栏前的文字先成段
                    buf, i = buf[k:], 0
                else:
                    i = k
            else:
                self.stream.submit(self, buf[:j].strip())  # 围栏外空行 = 段落结束
                buf, i = buf[j + 2:], 0
        self.buf, self.pos = buf, i
        if not self.in_fence:
            self.stream.release(self)  # 围栏已关:放出被扣的译文(调用方保证此刻刚转发完一个完整事件)

    def flush(self) -> None:
        rest, self.buf, self.pos = self.buf.strip(), "", 0
        if rest and not self.in_fence:  # 流在围栏内结束:未完成的代码不是段落
            self.stream.submit(self, rest)
        self.in_fence = False


class _Stream:
    """读上游 SSE → 原样转发 → 按协议切段翻译 → 有序注入。
    译文任务完成后立即插入(不卡流),只有结束事件([DONE] / stop)会等在途译文落定。"""

    def __init__(self, resp: httpx.Response, translator: Translator, inject: bool):
        self.resp, self.translator, self.inject = resp, translator, inject
        self.q: asyncio.Queue[bytes | None] = asyncio.Queue()
        self.pending: set[asyncio.Task] = set()
        self.channels: dict = {}

    async def run(self) -> AsyncIterator[bytes]:
        reader = asyncio.create_task(self._read())
        try:
            while (chunk := await self.q.get()) is not None:
                yield chunk
        finally:
            reader.cancel()
            if self.inject:
                for task in self.pending:  # 只剩客户端中途断开时的在途译文,响应已废
                    task.cancel()
            # 旁路模式不取消:尾段译文在流结束后才到,让它跑完打到 stdout(响应结束不被拖住)
            await asyncio.gather(reader, return_exceptions=True)
            await self.resp.aclose()

    async def _read(self) -> None:
        buf, lines = b"", []
        try:
            async for chunk in self.resp.aiter_bytes():
                buf += chunk
                while (i := buf.find(b"\n")) != -1:
                    line, buf = buf[:i + 1], buf[i + 1:]
                    if line.strip():
                        lines.append(line)
                    else:  # 空行 = 事件结束;整事件连结尾空行原子转发,注入事件只会落在事件之间
                        await self._dispatch(b"".join(lines) + line)
                        lines = []
            if lines or buf:
                await self._dispatch(b"".join(lines) + buf)
            await self.seal(hold=self.inject)  # 不以 [DONE] / stop 收尾的流也要提交尾段
        except Exception as e:
            log.warning("upstream stream aborted: %r", e)
        finally:
            self.q.put_nowait(None)

    async def _dispatch(self, raw: bytes) -> None:
        objs, done = [], False
        for line in raw.splitlines():
            if not line.startswith(b"data:"):
                continue
            payload = line[5:].strip()
            if payload == b"[DONE]":
                done = True
                continue
            try:
                objs.append(json.loads(payload))
            except ValueError:
                pass
        await self.pre(objs, done)
        self.q.put_nowait(raw)  # 先转发触发段落切分的那一行,再注入,保证块顺序单调
        for obj in objs:
            self.handle(obj)

    async def pre(self, objs: list[dict], done: bool) -> None:
        """结束事件前的钩子:由子类决定何时 seal。"""

    def handle(self, obj: dict) -> None:
        """解析一个 data: JSON 事件。"""

    async def seal(self, hold: bool) -> None:
        """收尾:尾段提交 → (可选)等在途译文落定 → 放出被扣译文。调用方随后才转发结束事件。"""
        for channel in self.channels.values():
            channel.flush()
        if hold:
            await self.drain()
        for channel in self.channels.values():
            self.release(channel)

    def submit(self, channel: _Channel, text: str) -> None:
        if not text:
            return
        gate = asyncio.Event()
        task = asyncio.create_task(self._translate(channel, channel.gate, gate, text))
        channel.gate = gate
        self.pending.add(task)
        task.add_done_callback(self.pending.discard)

    async def _translate(self, channel: _Channel, prev: asyncio.Event, gate: asyncio.Event, text: str) -> None:
        zh = None
        try:
            zh, _ = await self.translator.translate_rid(text, _next_rid())
            await prev.wait()  # 有序注入:等上一段落定(译出或放弃)
            if zh is not None:
                self.emit(channel, zh)
        finally:
            await prev.wait()
            gate.set()  # 自己落定才放行下一段;失败也放行,链不断

    def emit(self, channel: _Channel, zh: str) -> None:
        text = quote(zh)
        if not self.inject:
            if _SINK is not None:  # 旁路:译文是人要读的产物,单独落文件,不混进日志流
                _SINK.acquire()
                try:
                    _SINK.stream.write(text)
                    _SINK.stream.flush()
                finally:
                    _SINK.release()
        elif channel.in_fence:
            channel.held.append(channel.render(text))  # 围栏没关:译文不能落进代码块
        else:
            self.q.put_nowait(channel.render(text))

    def release(self, channel: _Channel) -> None:
        for event in channel.held:
            self.q.put_nowait(event)
        channel.held.clear()

    async def drain(self) -> None:
        if self.pending:
            await asyncio.gather(*self.pending, return_exceptions=True)


class OpenAIStream(_Stream):
    """OpenAI chat.completions 流:content / reasoning_content 各自成段翻译;tool_calls 从不缓冲。"""

    def __init__(self, resp: httpx.Response, translator: Translator, inject: bool):
        super().__init__(resp, translator, inject)
        self.last = {"id": "", "created": 0, "model": ""}
        for field in ("content", "reasoning_content"):
            self.channels[field] = _Channel(self, lambda text, f=field: self._chunk(f, text))

    def _chunk(self, field: str, text: str) -> bytes:
        delta = {field: text}
        chunk = {**self.last, "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": delta, "finish_reason": None}]}
        return sse(chunk)

    async def pre(self, objs: list[dict], done: bool) -> None:
        if done:
            await self.seal(hold=self.inject)  # 尾段译完才能放行 [DONE];旁路模式不卡流

    def handle(self, obj: dict) -> None:
        for key in self.last:
            if key in obj:
                self.last[key] = obj[key]
        for choice in obj.get("choices") or []:
            if choice.get("index", 0) != 0:
                continue  # n>1 时只翻译首选项
            delta = choice.get("delta") or {}
            for field, channel in self.channels.items():
                if delta.get(field):
                    channel.feed(delta[field])


class AnthropicStream(_Stream):
    """Anthropic messages 流:按 block 游标翻译 text / thinking 块;tool_use 等块原样透传。"""

    HOLD = frozenset(("content_block_stop", "message_delta", "message_stop"))
    TRANSLATABLE = frozenset(("text", "thinking"))

    def __init__(self, resp: httpx.Response, translator: Translator, inject: bool):
        super().__init__(resp, translator, inject)
        self.closed: set[int] = set()
        self.next_index = 0

    async def pre(self, objs: list[dict], done: bool) -> None:
        # signature_delta 必须是 thinking 块的最后一个 delta:译文要先落进块里,它才放行
        # 同一批里可能既有 delta 又有结束事件(TCP 把多行合在一起,CI 的 Linux 上常见):
        # 结束事件**之前**的 delta 要先喂进 channel 再 seal,否则这段文字还没提交翻译就"块已关闭",译文落到下一个块
        seen_hold = False
        for obj in objs:
            kind = obj.get("type")
            is_signature = (obj.get("delta") or {}).get("type") == "signature_delta"
            if is_signature:
                await self.seal(hold=self.inject)  # 签名必须是 thinking 块的最后一个 delta:它之前先等译文
            elif kind == "content_block_delta" and not seen_hold:
                self.handle(obj)  # 本批先到的 delta:先喂进去,seal 时它才在 pending 里
                obj["_bsc_fed"] = True
            elif kind in self.HOLD and not seen_hold:
                seen_hold = True
                await self.seal(hold=self.inject)  # 块/消息结束前等在途译文,译文才落在自己的块里
        if done:
            await self.seal(hold=self.inject)

    def handle(self, obj: dict) -> None:
        kind, idx = obj.get("type"), obj.get("index")
        if obj.get("_bsc_fed"):  # pre() 已经喂过的 delta:只清标记,不重复喂
            obj["_bsc_fed"] = False
            return
        if kind == "content_block_start":
            self.next_index = max(self.next_index, idx + 1)
            block = obj.get("content_block") or {}
            if block.get("type") in self.TRANSLATABLE:
                channel = self.channels[idx] = _Channel(self, self._render(idx, block["type"]))
                channel.feed(block.get("text") or block.get("thinking") or "")
        elif kind == "content_block_delta" and idx in self.channels:
            delta = obj.get("delta") or {}
            if delta.get("type") == "text_delta":
                self.channels[idx].feed(delta.get("text", ""))
            elif delta.get("type") == "thinking_delta":
                self.channels[idx].feed(delta.get("thinking", ""))
        elif kind == "content_block_stop":
            self.closed.add(idx)

    def _render(self, idx: int, kind: str) -> Callable[[str], bytes]:
        field = "thinking" if kind == "thinking" else "text"

        def delta(text: str, index: int, name: str) -> bytes:
            return sse({"type": "content_block_delta", "index": index, "delta": {"type": f"{name}_delta", name: text}}, "content_block_delta")

        def render(text: str) -> bytes:
            if idx not in self.closed:
                return delta(text, idx, field)  # 块还开着:译文作为该块的 delta
            # 块已关闭(结束事件没等它):新开一个 text 块承载,索引顺延
            new = self.next_index
            self.next_index += 1
            start = sse({"type": "content_block_start", "index": new, "content_block": {"type": "text", "text": ""}}, "content_block_start")
            return start + delta(text, new, "text") + sse({"type": "content_block_stop", "index": new}, "content_block_stop")

        return render


@asynccontextmanager
async def lifespan(app: FastAPI):
    cfg = load_config()
    log_dir = logging_jsonl.setup(cfg, cfg["log"].get("_config_path"))
    app.state.cfg = cfg
    app.state.translator = Translator(cfg)
    await app.state.translator.cache.open()
    global _SINK
    if not cfg["proxy"]["inject_quotes"]:
        _SINK = logging_jsonl.open_sink(log_dir, "translations")
    log.info("proxy.start", extra={"rid": "init", "host": cfg["proxy"]["host"], "port": cfg["proxy"]["port"], "mode": "inject" if cfg["proxy"]["inject_quotes"] else "bypass", "log_dir": str(log_dir), "translations": str(log_dir / "translations.log") if _SINK else None})
    try:
        yield
    finally:
        await app.state.translator.cache.close()
        await HTTP.aclose()
        if _SINK is not None:
            _SINK.close()


app = FastAPI(lifespan=lifespan)


async def _proxy(request: Request, protocol: type[_Stream]) -> Response:
    state = request.app.state
    proxy = state.cfg["proxy"]
    url = proxy["upstream_url"].rstrip("/") + request.url.path + (f"?{request.url.query}" if request.url.query else "")
    # 配了 upstream_api_key 就替换客户端凭证,否则原样转发
    drop = HOP_BY_HOP | {"accept-encoding"} | ({"authorization"} if proxy["upstream_api_key"] else set())
    # 走 raw:同名重复头(anthropic-beta 等)逐条转发,不能被 dict 折叠
    headers = [(k, v) for k, v in request.headers.raw if k.decode("latin-1").lower() not in drop]
    if proxy["upstream_api_key"]:
        headers.append((b"authorization", f"Bearer {proxy['upstream_api_key']}".encode()))
    try:
        upstream_req = HTTP.build_request(request.method, url, headers=headers, content=await request.body())
        resp = await HTTP.send(upstream_req, stream=True)
    except httpx.HTTPError as e:
        raise HTTPException(status_code=502, detail=f"upstream unreachable: {e}") from e
    # raw 头保留上游原始大小写,键要小写:MutableHeaders 按小写键替换,否则 cache-control 会变成两条
    out = MutableHeaders(raw=[(k.lower(), v) for k, v in resp.headers.raw if k.decode("latin-1").lower() not in _DROP_RESP_HEADERS])
    if resp.headers.get("content-type", "").startswith("text/event-stream"):
        out["cache-control"] = "no-cache"  # connection 是 hop-by-hop 头,归 ASGI 服务器管
        handler = protocol(resp, state.translator, bool(proxy["inject_quotes"]))
        return StreamingResponse(handler.run(), status_code=resp.status_code, headers=out)
    return StreamingResponse(resp.aiter_bytes(), status_code=resp.status_code, headers=out, background=BackgroundTask(resp.aclose))


@app.post("/v1/chat/completions")
async def chat_completions(request: Request) -> Response:
    return await _proxy(request, OpenAIStream)


@app.post("/v1/messages")
async def messages(request: Request) -> Response:
    return await _proxy(request, AnthropicStream)


@app.get("/healthz")
async def healthz() -> dict:
    return {"ok": True}


def main() -> None:
    cfg = load_config()
    # uvicorn 的日志已收编到 bsc 根 logger(lifespan 里 setup);这里只管监听地址
    uvicorn.run(app, host=cfg["proxy"]["host"], port=int(cfg["proxy"]["port"]), log_config=None)


if __name__ == "__main__":
    main()
