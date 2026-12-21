"""server.py — 翻译网关(微内核):所有适配器(omp / Hermes / Codex / Orca / CLI 代理)的唯一入口。

只做三件事,不含任何 LLM 流转发:
  POST /translate         单段翻译
  POST /translate/batch   多段并发(回答结束型宿主一次译整篇)
  GET  /config            下发翻译策略 + 网关地址;适配器不读 config.yaml,只认这份
  GET  /healthz
"""

import logging
import threading
from pathlib import Path
from typing import Any

import uvicorn
from bsc_translator import HTTP, Translator, load_config
from bsc_translator import logging_jsonl
from bsc_translator.translator import set_config_value, validate_display
from fastapi import FastAPI
from fastapi.responses import JSONResponse, Response
from fastapi.responses import FileResponse
from starlette.requests import Request

log = logging.getLogger("bsc.gateway")
COUNTER = {"config": 0}  # 配置版本号:每次热重载 +1,宿主比对后决定要不要重拉
_LOCK = threading.Lock()
# 浏览器侧适配器(dsh 插件、管理界面)跨源调用:If-None-Match 是"非简单头",不列进来预检就被拒;
# ETag 要显式暴露,fetch 才读得到版本号。PUT / DELETE 留给管理界面写配置、清缓存。
CORS = {
    "Access-Control-Allow-Origin": "*",
    "Access-Control-Allow-Methods": "GET, POST, PUT, DELETE, OPTIONS",
    "Access-Control-Allow-Headers": "Content-Type, If-None-Match",
    "Access-Control-Expose-Headers": "ETag",
}

_RID = [0]  # 没带 rid 时的序号(单元素列表:避免 global)


async def lifespan(app: FastAPI):
    cfg = load_config()
    log_dir = logging_jsonl.setup(cfg, cfg["log"].get("_config_path"))
    app.state.cfg = cfg
    app.state.translator = Translator(cfg)
    await app.state.translator.cache.open()
    log.info("gateway.start", extra={"rid": "init", "host": cfg["gateway"]["host"], "port": cfg["gateway"]["port"], "log_dir": str(log_dir)})
    watcher = watch_config(Path(cfg["log"]["_config_path"]), app)
    try:
        yield
    finally:
        watcher.set()
        await app.state.translator.cache.close()
        await HTTP.aclose()


app = FastAPI(lifespan=lifespan, docs_url=None, redoc_url=None, openapi_url=None)


async def _json(request: Request) -> tuple[dict | None, JSONResponse | None]:
    body = None
    try:
        body = await request.json()
        if not isinstance(body, dict):
            raise ValueError
    except (ValueError, AttributeError):
        return None, JSONResponse({"error": "invalid JSON body"}, status_code=400, headers=CORS)
    return body, None


async def translate(request: Request):
    """单段:text → zh。带 rid(宿主的请求 ID,用于日志对账);不带则由网关生成。"""
    body, err = await _json(request)
    if err:
        return err
    text = str(body.get("text", ""))
    _RID[0] += 1
    rid = str(body.get("rid") or "")[:64] or f"gw-{_RID[0]}"
    zh, cached = await request.app.state.translator.translate_rid(text, rid, str(body.get("plugin") or ""))
    return JSONResponse({"zh": zh, "cached": cached, "rid": rid}, headers=CORS)


async def translate_batch(request: Request):
    """多段并发:{texts: [...], rids: [...]} → {items: [{zh, cached, rid}, ...]},顺序与输入一致。"""
    body, err = await _json(request)
    if err:
        return err
    texts = body.get("texts")
    if not isinstance(texts, list) or not all(isinstance(t, str) for t in texts):
        return JSONResponse({"error": "texts must be a list of strings"}, status_code=400, headers=CORS)
    rids = body.get("rids")
    if rids is not None and (not isinstance(rids, list) or len(rids) != len(texts)):
        return JSONResponse({"error": "rids must match texts in length"}, status_code=400, headers=CORS)
    results = await request.app.state.translator.translate_batch(
        texts, [str(r)[:64] for r in rids] if rids else None, str(body.get("plugin") or ""),
    )
    out_rids = [str(r)[:64] for r in rids] if rids else [f"gw-{i + 1}" for i in range(len(texts))]
    items = [{"zh": zh, "cached": cached, "rid": rid} for (zh, cached), rid in zip(results, out_rids)]
    return JSONResponse({"items": items}, headers=CORS)


@app.options("/translate")
@app.options("/translate/batch")
@app.options("/config")
@app.options("/search")
async def preflight() -> Response:
    return Response(status_code=204, headers=CORS)


def _public_config(cfg: dict) -> dict:
    """下发给适配器的部分:策略 + 显示 + 快速跳转 + 网关地址 + 版本号。不含上游地址、密钥等内部项。"""
    return {
        "policy": cfg["policy"],
        "display": cfg["display"],
        "links": cfg["links"],
        "gateway": {"host": cfg["gateway"]["host"], "port": cfg["gateway"]["port"]},
        "version": COUNTER["config"],
    }


@app.get("/config")
async def config(request: Request) -> JSONResponse:
    # If-None-Match:版本号当 ETag,宿主带上来没变就 304,不用每次重拉整个配置
    with _LOCK:
        current = str(COUNTER["config"])
        if request.headers.get("if-none-match") == f'"{current}"':
            return Response(status_code=304, headers={**CORS, "ETag": f'"{current}"'})
        return JSONResponse(_public_config(request.app.state.cfg), headers={**CORS, "ETag": f'"{current}"'})


app.add_api_route("/translate", translate, methods=["POST"])
app.add_api_route("/translate/batch", translate_batch, methods=["POST"])

def watch_config(path: Path, app: FastAPI) -> threading.Event:
    """热重载:config.yaml 变了就重新加载策略 / 显示 / 快速跳转(监听地址与缓存路径不热改,那两项要重启)。

    只重载「可以热改」的段,Translator 不重建:缓存与在途请求不受影响。"""
    mtime = [path.stat().st_mtime if path.exists() else 0.0]
    stop = threading.Event()

    def reload_once() -> None:
        new = load_config(str(path))
        with _LOCK:
            COUNTER["config"] += 1
            app.state.cfg["policy"] = new["policy"]
            app.state.cfg["display"] = new["display"]
            app.state.cfg["links"] = new["links"]
            app.state.translator.policy = new["policy"]
            app.state.translator.display = new["display"]  # translate_code 变了,免登录档的围栏遮罩方式跟着变
        log.info("config.reloaded", extra={"rid": "init", "version": COUNTER["config"], "policy": new["policy"], "display": new["display"]})

    def loop() -> None:
        while not stop.wait(1.0):
            try:
                now = path.stat().st_mtime if path.exists() else 0.0
            except OSError:
                continue
            if now != mtime[0]:
                mtime[0] = now
                try:
                    reload_once()
                except Exception as e:  # 配置写坏了:保留上一份可用的,不让网关挂掉
                    log.error("config.reload_failed", extra={"rid": "init", "error": f"{type(e).__name__}: {e}"[:200]})

    threading.Thread(target=loop, name="bsc-config-watch", daemon=True).start()
    return stop


@app.get("/healthz")
async def healthz() -> dict:
    return {"ok": True}


@app.get("/search")
async def search(request: Request) -> JSONResponse:
    """快速检索:在译过的原文与译文里找关键词(译文缓存里存着原文 ↔ 译文)。最近的在前。

    q=关键词(必填);n=条数(默认 20,上限 100)。返回 {query, total, items: [{src, zh, age_s}]}。
    """
    q = str(request.query_params.get("q") or "").strip()
    try:
        n = max(1, min(100, int(request.query_params.get("n") or 20)))
    except ValueError:
        n = 20
    if not q:
        return JSONResponse({"error": "q is required"}, status_code=400, headers=CORS)
    items = await request.app.state.translator.cache.search(q, n)
    log.info("search", extra={"rid": "search", "q": q[:80], "hits": len(items)})
    return JSONResponse({"query": q, "total": len(items), "items": items}, headers=CORS)


@app.get("/status")
async def status() -> JSONResponse:
    """管理界面首屏的数据:网关本身 + 各宿主安装状态 + 缓存条数。只读,不写任何用户目录。"""
    from . import status as host_status

    hosts = host_status.snapshot()
    cached = await app.state.translator.cache.count()
    return JSONResponse({"ok": True, "hosts": hosts, "cache_entries": cached, "version": COUNTER["config"]}, headers=CORS)


# 管理界面可改的配置键(其余键 —— 网关地址、上游、密钥、缓存路径 —— 只能直接编辑 config.yaml)
EDITABLE = {
    "display": {"mode", "translate_code", "translate_thinking", "style", "max_chars", "dsh_form"},
    "policy": {"min_chars", "min_words", "han_run", "word_run", "request_timeout_s", "element_min_chars"},
    "links": {"enabled", "providers"},
}


@app.put("/config")
async def put_config(request: Request) -> JSONResponse:
    """改 config.yaml 里的显示 / 策略 / 快速跳转设置。只改给出的键,保留文件里其他行与注释;
    写完由热重载线程拾取(约 1s),各宿主下一次拉配置即生效。非法的键或值 → 400,不写文件。

    请求体:{"display": {"mode": "off"}, ...}(段 → {键: 值})
    """
    body, err = await _json(request)
    if err:
        return err
    changes: dict[str, dict[str, Any]] = {}
    for section, values in (body or {}).items():
        if section not in EDITABLE or not isinstance(values, dict):
            return JSONResponse({"error": f"unknown section: {section}"}, status_code=400, headers=CORS)
        for key, value in values.items():
            if key not in EDITABLE[section]:
                return JSONResponse({"error": f"unknown key: {section}.{key}"}, status_code=400, headers=CORS)
        # 显示设置过一遍校验:枚举非法直接拒绝,而不是静默退回默认(界面上要让用户看到选错了)
        if section == "display":
            bad = validate_display({**app.state.cfg["display"], **values})
            for key, value in values.items():
                if key in ("mode", "style", "dsh_form") and bad[key] != value and value is not False:
                    return JSONResponse({"error": f"invalid value for display.{key}: {value!r}"}, status_code=400, headers=CORS)
        changes[section] = values
    cfg_path = app.state.cfg["log"]["_config_path"]
    for section, values in changes.items():
        for key, value in values.items():
            set_config_value(cfg_path, section, key, value)
    log.info("config.updated", extra={"rid": "ui", "changes": changes})
    return JSONResponse({"ok": True, "changes": changes}, headers=CORS)


@app.delete("/cache")
async def delete_cache(request: Request) -> JSONResponse:
    """清空译文缓存。换了翻译模型 / 改了遮罩规则后想强制重译时用。"""
    n = await request.app.state.translator.cache.clear()
    return JSONResponse({"ok": True, "cleared": n}, headers=CORS)


_UI_DIR = Path(__file__).resolve().parent


@app.get("/ui", include_in_schema=False)
async def ui() -> FileResponse:
    """管理界面(单文件静态页,数据层在 ui.js,全部走本网关的接口)。"""
    return FileResponse(_UI_DIR / "ui.html", media_type="text/html; charset=utf-8", headers={"Cache-Control": "no-cache"})


@app.get("/ui.js", include_in_schema=False)
async def ui_js() -> FileResponse:
    return FileResponse(_UI_DIR / "ui.js", media_type="text/javascript; charset=utf-8", headers={"Cache-Control": "no-cache"})


@app.options("/status")
@app.options("/cache")
async def preflight_more() -> Response:
    return Response(status_code=204, headers=CORS)


def main() -> None:
    cfg = load_config()
    uvicorn.run(app, host=cfg["gateway"]["host"], port=int(cfg["gateway"]["port"]), log_config=None)


if __name__ == "__main__":
    main()
