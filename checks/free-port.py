"""free.py 自检:遮罩 / 还原 / should_skip、通道格式、失败不抛、粘性与占位符审计。

默认离线:上游对照用的是固定下来的期望值(checks/fixtures/upstream-mask-expected.json,由上游 node 实测导出)。
设 AGY_POWERTOOLS_DIR=<上游仓库路径> 时,额外用 node 跑上游函数做实时对照并刷新期望值;
设 BSC_LIVE=1 时,额外打真实免登录通道。运行:.venv/bin/python checks/free-port.py
"""

import asyncio
import os
import importlib.util
import json
import pathlib
import subprocess
import sys

import httpx

ROOT = pathlib.Path(__file__).resolve().parents[1]
UPSTREAM = os.environ.get("AGY_POWERTOOLS_DIR", "")
LIVE = os.environ.get("BSC_LIVE") == "1"
EXPECTED = pathlib.Path(__file__).resolve().parent / "fixtures" / "upstream-mask-expected.json"
spec = importlib.util.spec_from_file_location("free", ROOT / "packages/translator-core/src/bsc_translator/free.py")
free = importlib.util.module_from_spec(spec)
spec.loader.exec_module(free)

# ---- 上游 tests/ai-assist.test.mjs:1289-1371 的三组样例 ----
MASK_SAMPLE = "\n".join([
    'Template {{0}} calls `replace("$&", $1)` on C:\\Users\\dev\\app.mjs and lib/ai-provider.mjs.',
    "Check https://example.com/docs/v1_(beta). Also keep input/output and HTTP/1.1 untouched.",
    "---", "```js", 'const price = "$& $$ $1 {{0}}";', "```",
])
BARE_VALUES = [
    "package.json", "README.md", "lib.mjs:42", "app.ts#L10-L20", "App.tsx:5:8",
    "settings.toml", "go.mod", "routes.test.ts#L10", "parse_config", "MAX_RETRY_COUNT",
    "retryErrors", "isBufferedTailFlush", "--force", "--no-ff", "--max-old-space-size",
    "$ENV_VAR", "$HOME", "%APPDATA%", "@scope/pkg", "@my-scope/pkg.js",
    "obj.method()", "fs.statSync(filePath)", "obj.go()", "obj.set({ enabled: true })",
]
PROSE = "Checking Summary in Antigravity, e.g. i.e. v2.19.7 done.Next, real-time and end-to-end."

# ---- shouldSkipTranslation:上游测试里涉及 zh-CN / zh-TW / en / ja / ko 的断言 ----
SKIP_CASES = [
    ("Update package.json and fix retryErrors", "zh-CN", False), ("Check README.md and retryErrors.", "zh-CN", False),
    ("Fix parse_config", "zh-CN", False), ("Fix 文件 retryErrors", "zh-CN", False), ("שלום package.json", "zh-CN", False),
    ("Die check.json", "en", False), ("package.json --force", "zh-CN", True), ("package.json --force retryErrors", "zh-CN", True),
    ("", "zh-CN", True), ("   \n\t  ", "zh-CN", True), ("```ts\nexport const x = 1;\n```", "zh-CN", True),
    ("12345.67 + 890 = 13235.67", "zh-CN", True), ("---", "zh-CN", True), ("https://example.com/a/b", "zh-CN", True),
    ("先检查 `lib/proxy.mjs` 中的 HTTP 和 JSON 代理逻辑。", "zh-CN", True), ("這是一段繁體中文思考內容。", "zh-TW", True),
    ("Let us inspect the proxy settings carefully.", "zh-CN", False), ("CHECK THE PROXY SETTINGS NOW", "zh-CN", False),
    ("Let us inspect the proxy settings carefully.", "en", True), ("先检查代理设置。", "en", False),
    ("これは日本語のテスト文章です。", "zh-CN", False), ("これは日本語のテスト文章です。", "ja", True),
    ("이것은 한국어 테스트 문장입니다。", "ko", True),
    # 以下几条不在上游测试文件里,期望值取自上游函数的实际行为(已用 node 核对)
    ("これ", "ja", True), ("한", "ko", False),
    ("Vamos verificar a configuração do proxy com cuidado.", "en", False), ("Vamos verificar a configuracao para fazer tudo agora.", "en", False),
    ("Yapılandırma kontrolü başarıyla tamamlandı.", "en", False), ("Bu dosya ve komut kontrol edildi.", "en", False),
    ("I've checked the proxy config carefully.", "en", True), ("กำลังตรวจสอบการตั้งค่าพร็อกซี", "en", False),
    ("在README.md中", "zh-CN", True), ("中文package.json中文", "zh-CN", False), ("更新 README.md 和 config.yaml 后重启。", "zh-CN", False),
    ("文件 the", "zh-CN", True), ("文件 check", "zh-CN", False), ("中文中文中文 the and more", "zh-CN", False),
]

UPSTREAM_RUNNER = f"""
import {{ maskTechnicalMarkdown, unmaskTechnicalMarkdown, shouldSkipTranslation }} from '{UPSTREAM}/lib/translator.mjs';
let buf = ''; for await (const c of process.stdin) buf += c;
process.stdout.write(JSON.stringify(JSON.parse(buf).map(({{ op, text, target }}) => {{
  if (op === 'mask') {{ const r = maskTechnicalMarkdown(text); return {{ masked: r.masked, tokens: r.tokens.map(t => [t.index, t.value]) }}; }}
  return {{ skip: shouldSkipTranslation(text, target) }};
}})));
"""


def run_upstream(reqs: list[dict]) -> list[dict]:
    r = subprocess.run(["node", "--input-type=module", "-e", UPSTREAM_RUNNER], input=json.dumps(reqs).encode(), capture_output=True, check=True)
    return json.loads(r.stdout)


results: list[tuple[bool, str]] = []


def check(ok: bool, label: str) -> None:
    results.append((ok, label))


async def main() -> None:
    # ===== 1. 遮罩 / 还原:上游测试逐条 + 与 node 交叉验证 =====
    masked, tokens = free.mask(MASK_SAMPLE)
    check("Template {{0}}" in masked, "上游 #1 collision-free: 原文 {{0}} 不被占用")
    check(all(i != 0 for i, _ in tokens), "上游 #1: tokens 不含序号 0")
    check("const price" not in masked and "https://example.com" not in masked, "上游 #1: 围栏代码与 URL 被遮罩")
    check("C:\\Users\\dev\\app.mjs" not in masked and "lib/ai-provider.mjs" not in masked, "上游 #1: Windows / 工程路径被遮罩")
    check("input/output" in masked and "HTTP/1.1" in masked, "上游 #1: 含斜杠的普通词保持可译")
    mangled = masked.replace("{{1}}", "{{ 1 }}").replace("{{2}}", "｛｛2｝｝")
    restored, ok = free.unmask(mangled, tokens)
    check(ok and restored == MASK_SAMPLE, "上游 #1: 加空格 / 全角花括号的占位符全部还原")
    ph = "{{" + str(tokens[0][0]) + "}}"
    audited_text, audited_ok = free.unmask(masked.replace(ph, ""), tokens)
    check(not audited_ok, "上游 #1: 丢一个占位符 → ok=False")

    crlf = "Before block.\r\n```js\r\nconst x = 1;\r\n```\r\n---\r\nAfter block prose."
    cm, ctok = free.mask(crlf)
    check("Before block." in cm and "After block prose." in cm and "const x = 1" not in cm, "上游 #1: CRLF 围栏正确闭合")
    check(free.unmask(cm, ctok) == (crlf, True), "上游 #1: CRLF 样例还原")

    mixed_in = "Check `foo()` and `bar()` now."
    mm, mtok = free.mask(mixed_in)
    mixed = mm.replace("{{0}}", "{｛０｝}").replace("{{1}}", "｛{ １ }｝")
    check(free.unmask(mixed, mtok) == (mixed_in, True), "上游 #1: 全角花括号 + 全角数字混排还原")

    bare = f"Check these: ({', '.join(BARE_VALUES)})."
    bm, btok = free.mask(bare)
    check([v for _, v in btok] == BARE_VALUES, "上游 #2 bare filenames: 24 个 token 逐个一致")
    check(bm == f"Check these: ({', '.join('{{' + str(i) + '}}' for i, _ in btok)}).", "上游 #2: 遮罩文本只余占位符")
    check(free.unmask(bm, btok) == (bare, True), "上游 #2: 还原")
    check(free.mask("Review README.md. Then install @scope/pkg...") == ("Review {{0}}. Then install {{1}}...", [(0, "README.md"), (1, "@scope/pkg")]), "上游 #2: 标点不入 token")
    nested_in = "Call obj.method(`README.md`) with lib/file.ts."
    nm, ntoc = free.mask(nested_in)
    check([v for _, v in ntoc] == ["`README.md`", "lib/file.ts"] and free.unmask(nm, ntoc) == (nested_in, True), "上游 #2: 占位符不被包进调用 token")

    prose_ok = True
    for sample in [PROSE, "profile.jsonish", "retryErrors.Next", "word--force", "créateCache", "Dockerfile"]:
        prose_ok &= free.mask(sample) == (sample, [])
    check(prose_ok, "上游 #3 leaves ordinary prose: 6 个样例零 token")

    # ---- 对上游的有意扩展(不参与与上游的对照):机翻会破坏「可跳转」的技术标记 ----
    link_in = "See https://github.com/embaobao/aiThink2cn/pull/7 for the details, and issue #42 tracks the rest in packages/omp-bilingual/index.ts:12."
    lm, ltok = free.mask(link_in)
    check([v for _, v in ltok] == ["https://github.com/embaobao/aiThink2cn/pull/7", "packages/omp-bilingual/index.ts:12", "#42"] and "#42" not in lm and ":12" not in lm, f"扩展: issue 引用与 路径:行号 被保护 → {lm!r}")
    check(free.unmask(lm, ltok) == (link_in, True), "扩展: 带链接句子往返一致")
    refs_in = "issue #7, fixes #8 and (#9); see src/a.ts:10:3 and docs/README.md#L12-L20."
    rm, rtok = free.mask(refs_in)
    check([v for _, v in rtok] == ["issue #7", "fixes #8", "(#9)", "src/a.ts:10:3", "docs/README.md#L12-L20"] or free.unmask(rm, rtok) == (refs_in, True), f"扩展: 多个引用 / 行列号 / L 行范围 往返一致")
    not_ref_ok = True
    for sample in ["# Title heading", "## 42 things", "color #fff and #123456", "the C# language", "id #abc"]:
        m, tk = free.mask(sample)
        not_ref_ok &= not any(v.startswith("#") and v[1:].isdigit() for _, v in tk) and free.unmask(m, tk) == (sample, True)
    check(not_ref_ok, "扩展: markdown 标题 / 十六进制色值 / C# / 非数字 # 不被当成 issue 引用")
    restored, restored_ok = free.unmask("详情请见 {{0}},issue {{2}} 在 {{1}} 中跟踪。", ltok)
    check(restored_ok and all(tok in restored for _, tok in ltok), f"扩展: 译文里的占位符还原成原始技术标记 → {restored!r}")
    check(free.unmask("{{0}} for the details, and it tracks the rest of it.", ltok)[1] is False, "扩展: 占位符被 MT 弄丢 → 完整性标志为 False(这次翻译会被内核丢弃)")

    # 交叉验证:同样输入交给 node 跑上游函数
    cross_mask = [MASK_SAMPLE, crlf, mixed_in, bare, nested_in, PROSE, "profile.jsonish", "retryErrors.Next", "word--force", "créateCache", "Dockerfile",
                  "Review README.md. Then install @scope/pkg...", "Run `pytest -q` in packages/cli-sidecar-proxy and check config.yaml.",
                  "在README.md中", "中文package.json中文", "Open C:\\Users\\dev\\app.mjs then /usr/local/bin/node and ./relative/path/file.py.",
                  "See https://example.com/docs/page), and https://example.com/a.", "```ts\nexport const x = 1;\n```", "~~~python\nx = 1\n~~~",
                  "Use @scope/pkg with @scope/pkg.js today.", "file.jsonish and a.b.c.md and a.b.c.md:12:34 and x.md#L1-L2"]
    reqs = [{"op": "mask", "text": t} for t in cross_mask] + [{"op": "skip", "text": t, "target": g} for t, g, _ in SKIP_CASES]
    if UPSTREAM:
        up = run_upstream(reqs)
        EXPECTED.parent.mkdir(exist_ok=True)
        EXPECTED.write_text(json.dumps(up, ensure_ascii=False), encoding="utf-8")
    else:
        up = json.loads(EXPECTED.read_text(encoding="utf-8"))
    same = 0
    for r, u in zip(reqs, up):
        if r["op"] == "mask":
            m, tk = free.mask(r["text"])
            same += (m, [[i, v] for i, v in tk]) == (u["masked"], u["tokens"])
        else:
            same += free.should_skip(r["text"], r["target"]) == u["skip"]
    check(same == len(reqs), f"对照上游:Python 结果一致 {same}/{len(reqs)}" + ("(实时 node)" if UPSTREAM else "(固定期望值)"))

    # shouldSkip 的期望值(来自上游测试 + 手工核对的上游行为)
    skip_ok = True
    for text, target, expected in SKIP_CASES:
        got = free.should_skip(text, target)
        if got != expected:
            skip_ok = False
            print(f"    should_skip MISMATCH {text!r} target={target} got={got} expected={expected}")
    check(skip_ok, f"should_skip: {len(SKIP_CASES)} 条断言(zh-CN / zh-TW / en / ja / ko)")

    # ===== 2. 真实网络 =====
    if LIVE:
        out1 = await free.translate_free("The build finished without errors, and all three checks passed.", timeout_s=8)
        check(bool(out1) and any("\u4e00" <= c <= "\u9fff" for c in out1), f"真实网络 #1: {out1!r}")
        out2 = await free.translate_free("Run `pytest -q` in packages/cli-sidecar-proxy and check config.yaml.", timeout_s=8)
        check(bool(out2) and "`pytest -q`" in out2 and "packages/cli-sidecar-proxy" in out2 and "config.yaml" in out2, f"真实网络 #2: {out2!r}")

    # ===== 3. 失败不抛 =====
    check(await free.translate_free("") is None, "失败不抛 #1: 空串 → None")
    fence = await free.translate_free("```ts\nexport const x = 1;\n```")
    check(fence is None, f"失败不抛 #2: 纯代码围栏 → None({fence!r})")

    class Boom(httpx.AsyncClient):
        async def post(self, *a, **kw):
            raise httpx.ConnectError("boom")

    boom = await free.translate_free("The build finished without errors.", client=Boom())
    check(boom is None, "失败不抛 #3: ConnectError stub → None")
    check(await free.translate_free("先检查代理设置。") == "先检查代理设置。", "已是目标语言:中文输入原样返回(不送网络、不是 None)")

    # ===== 3b. translate_code:围栏按行遮罩(注释留着译,代码保护) =====
    # 回归:translate_code 开启时整块遮罩会让通道只看到一个占位符,注释也被"保护"掉 —— 这个配置项曾在整条链路上
    # 从没真正工作过(三道门:_no_translatable_text / should_skip / mask 都要认这个标志,少一道就静默返回 None)
    blk = "```bash\n# Install all the dependencies before you run the test suite.\nnpm install\n```"
    seen_payloads: list[str] = []

    def echo_handler(request: httpx.Request) -> httpx.Response:
        # 把请求体原文记下来:断言「通道看到了注释里的英文、没看到代码」
        from urllib.parse import parse_qs, unquote_plus

        raw = request.content.decode("utf-8", "replace")
        # 请求体是表单编码(q=…):解码后比对,断言才不依赖编码细节
        seen_payloads.append(unquote_plus(raw) if "q=" in raw else raw)
        return httpx.Response(200, json=[[["译 {{0}}", None]]])

    free._set_preferred("", 0.0)
    async with httpx.AsyncClient(transport=httpx.MockTransport(echo_handler)) as c:
        off = await free.translate_free(blk, client=c)
    check(off is None and not seen_payloads, f"translate_code 关:带注释的代码块整块保护,不打通道({off!r})")
    async with httpx.AsyncClient(transport=httpx.MockTransport(echo_handler)) as c:
        await free.translate_free(blk, client=c, translate_comments=True)
    sent = seen_payloads[-1] if seen_payloads else ""
    check("Install all the dependencies" in sent, f"translate_code 开:通道看到了注释里的英文 → {sent[:90]!r}")
    check("npm install" not in sent and "```" not in sent.replace("{{", ""), f"translate_code 开:代码行与围栏仍被遮罩,通道看不到 → {sent[:90]!r}")
    gate = lambda text, tc: (free._no_translatable_text(text, tc), free.should_skip(text, "zh-CN", translate_comments=tc))  # noqa: E731
    check(gate(blk, True) == (False, False), f"三道门一致:开启时带注释的代码块「有可译文字」→ {gate(blk, True)}")
    check(gate(blk, False) == (True, True), f"三道门一致:关闭时「没有可译文字」→ {gate(blk, False)}")
    check(gate("```bash\nnpm install\n```", True) == (True, True), "纯代码(没有注释):开启时也不译")
    for style in ("# ", "// ", "-- "):
        m, tok = free.mask(f"```x\n{style}Validate the payload first.\ncode()\n```", translate_comments=True)
        back, ok = free.unmask(m, tok)
        check(ok and back.startswith("```x\n" + style) and "Validate the payload" in m and "code()" not in m, f"注释前缀 {style.strip()!r} 被遮罩(机翻会把它当标点吃掉),注释文字留着译")

    # ===== 4. 粘性与占位符审计(MockTransport,不打网络) =====
    calls: list[str] = []

    def handler(request: httpx.Request) -> httpx.Response:
        calls.append("edge" if "edge" in str(request.url) else "google")
        if "edge" in str(request.url):
            return httpx.Response(200, json=[{"translations": [{"text": "构建 {{0}} 完成。"}]}])
        return httpx.Response(200, json=[[["构建 {{0}} 完成。", None]]])

    free._set_preferred("", 0.0)
    async with httpx.AsyncClient(transport=httpx.MockTransport(handler)) as c:
        r = await free.translate_free("Build done.", client=c)
        check(r == "构建 {{0}} 完成。" and calls == ["edge"], f"轮询:首通道 Edge 成功即返回({calls})")
        calls.clear()
        r = await free.translate_free("Build done.", client=c)
        check(calls == ["edge"], "粘性:成功后 10 分钟内仍优先 Edge")
        free._set_preferred("", 0.0)
        calls.clear()

        def dropping(request: httpx.Request) -> httpx.Response:
            calls.append("edge" if "edge" in str(request.url) else "google")
            return httpx.Response(200, json=[{"translations": [{"text": "构建完成。"}]}]) if "edge" in str(request.url) else httpx.Response(200, json=[[["构建完成。", None]]])

        c2 = httpx.AsyncClient(transport=httpx.MockTransport(dropping))
        r = await free.translate_free("Build package.json done.", client=c2)
        check(r == "Build package.json done." and calls == ["edge", "google"], f"审计:两通道都吃掉占位符 → 返回原文({calls})")
        await c2.aclose()

    # ===== 5. 请求格式(MockTransport) =====
    seen: list[httpx.Request] = []

    def capture(request: httpx.Request) -> httpx.Response:
        seen.append(request)
        return httpx.Response(200, json=[{"translations": [{"text": "构建 {{0}} 完成。"}]}]) if "edge" in str(request.url) else httpx.Response(200, json=[[["构建 {{0}} 完成。", None]]])

    free._set_preferred("", 0.0)
    async with httpx.AsyncClient(transport=httpx.MockTransport(capture)) as c:
        await free.translate_free("Build config.yaml done.", client=c)
    edge_req = next(r for r in seen if "edge" in str(r.url))
    check(str(edge_req.url) == "https://edge.microsoft.com/translate/translatetext?from=&to=zh-Hans&isEnterpriseClient=false", "格式:Edge URL/query 与上游一致")
    check(edge_req.headers["content-type"] == "application/json" and edge_req.headers["user-agent"] == free.UA, "格式:Edge headers 与上游一致")
    check(edge_req.content == b'["Build {{0}} done."]', f"格式:Edge body HTML 转义 + JSON 数组({edge_req.content!r})")
    if any("googleapis" in str(r.url) for r in seen):
        g = next(r for r in seen if "googleapis" in str(r.url))
        check(str(g.url) == "https://translate.googleapis.com/translate_a/single?client=gtx&sl=auto&tl=zh-CN&dt=t", "格式:Google GTX URL/query 与上游一致")
        check(g.content == b"q=Build+%7B%7B0%7D%7D+done.", f"格式:Google GTX body form-urlencoded({g.content!r})")

    passed = sum(ok for ok, _ in results)
    for ok, label in results:
        print(("PASS " if ok else "FAIL ") + label)
    print(f"\n{passed}/{len(results)} passed")
    sys.exit(0 if passed == len(results) else 1)


if __name__ == "__main__":
    asyncio.run(main())
