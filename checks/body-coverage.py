#!/usr/bin/env python3
"""checks/body-coverage.py — 「回复的正文不翻译」回归:各类正文段落都要进翻译。

背景:min_chars 曾是 24,列表项、代码前的引导句、两词短句(Looks good.)全被策略跳过 —— 整个列表一条都不译。
现在一句话是不是英文靠 min_words,不靠字符数。

离线:用 httpx.MockTransport 假后端(把原文回显成 "译:" + 原文),不打外网。真实免登录翻译由 omp-demo 覆盖。
用法:.venv/bin/python checks/body-coverage.py
"""
from __future__ import annotations

import asyncio
import sys
from pathlib import Path

import httpx

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "packages/translator-core/src"))
sys.path.insert(0, str(ROOT / "packages/cli-sidecar-proxy/src"))

from bsc_translator.translator import DEFAULTS, Translator, should_translate  # noqa: E402

RESULTS: list[tuple[str, bool, str]] = []


def check(name: str, ok: bool, detail: str = "") -> None:
    RESULTS.append((name, ok, detail))
    print(f"[{'PASS' if ok else 'FAIL'}] {name}" + (f" — {detail}" if detail and not ok else ""))


# (标签, 原文, 是否应该译出)
CASES = [
    # ---- 必须译出:这些都是回复正文 ----
    ("长句正文", "The build finished without errors, and all three checks passed as expected.", True),
    ("两词短句 Looks good.", "Looks good.", True),
    ("两词短句 Sounds right.", "Sounds right.", True),
    ("列表项(44 字符)", "- First item in the list of things to verify", True),
    ("短列表项", "- Run the checks", True),
    ("代码前的引导句(22 字符)", "Run this to reproduce:", True),
    ("表格单元格句子", "The cache is keyed by the SHA-256 of the source text.", True),
    ("步骤说明", "Step 1: clone the repository and install the dependencies.", True),
    ("带行内代码的句子", "Then run `pytest -q` to confirm that everything passes.", True),
    ("思考短句", "Let me check the file first.", True),
    # ---- 不该译:碎片 / 代码 / 已是中文 ----
    ("单词碎片 Done.", "Done.", False),
    ("单词碎片 OK", "OK", False),
    ("符号", "---", False),
    ("数字", "42", False),
    ("已是中文", "这一段已经是中文了所以不需要再翻译成中文。", False),
    ("纯代码(无长单词)", "{ \"a\": 1, \"b\": [2, 3] }", False),
    ("空", "", False),
]


def main() -> int:
    policy = DEFAULTS["policy"]

    # ---- 1. 判定函数:与策略表逐条对照 ----
    print("=== should_translate(策略判定)===")
    for label, text, want in CASES:
        why = should_translate(text, policy)
        check(f"{'译' if want else '不译'}: {label}", (why is None) == want, f"reason={why!r}")

    # ---- 2. 策略确实可配:把 min_words 调到 1,单词短句就进翻译;调到 99,全部不译 ----
    print("\n=== 策略可配 ===")
    strict = {**policy, "min_words": 1}
    check("min_words=1 → 单词短句进翻译", should_translate("Finished.", strict) is None)
    check("默认 min_words=2 → 同一句不译", should_translate("Finished.", policy) == "no_latin_words")
    wide = {**policy, "min_words": 99}
    check("min_words=99 → 长句也不译", should_translate(CASES[0][1], wide) == "no_latin_words")
    zh = {**policy, "han_run": 2}
    check("han_run=2 → 两个汉字即判为中文", should_translate("The build finished 中文 ok now.", zh) == "already_zh")

    # ---- 3. 端到端(内核 + 假后端):判定通过的段落真的拿到译文 ----
    print("\n=== 内核端到端(假后端)===")
    seen: list[str] = []

    def handler(request: httpx.Request) -> httpx.Response:
        import json

        body = json.loads(request.content)
        user = body["messages"][1]["content"]
        src = user.split("<source_text>\n", 1)[1].rsplit("\n</source_text>", 1)[0]
        seen.append(src)
        return httpx.Response(200, json={"choices": [{"message": {"content": "译:" + src}}]})

    cfg = {
        "translator": {**DEFAULTS["translator"], "base_url": "http://mock.invalid/v1", "model": "m", "free": False, "cache_path": str(ROOT / ".work/body-coverage/cache.db")},
        "policy": policy,
    }

    async def run() -> list[tuple[str, str | None]]:
        tr = Translator(cfg, client=httpx.AsyncClient(transport=httpx.MockTransport(handler)))
        await tr.cache.open()
        try:
            return [(t, (await tr.translate(t))[0]) for _, t, _ in CASES]
        finally:
            await tr.cache.close()

    out = asyncio.run(run())
    for (label, _text, want), (_t, zh) in zip(CASES, out):
        check(f"{'译出' if want else '未译'}: {label}", bool(zh) == want, f"zh={zh!r}")
    check("被跳过的段落没有打到后端(预筛省往返)", all(s in {t for _, t, w in CASES if w} for s in seen), f"{len(seen)} requests")

    failed = [n for n, ok, _ in RESULTS if not ok]
    print(f"\n{len(RESULTS) - len(failed)}/{len(RESULTS)} checks passed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
