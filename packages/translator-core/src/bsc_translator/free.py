"""free.py — 免登录公共翻译(Microsoft Edge / Google GTX),零配置直接出译文。

移植自 agy-powertools(MIT License, Copyright (c) WhiteBr1ck)的 lib/translator.mjs:
maskTechnicalMarkdown / unmaskTechnicalMarkdown / shouldSkipTranslation /
translateMicrosoftEdge / translateGoogleGtx,以及 createThinkingTranslator 里的
通道选择与粘性逻辑。缓存与持久化不在本模块(由 translator.Cache 负责)。

不移植 Google HTML 通道(translateGoogleHtml):它请求的第三方接口在上游源码里
内嵌了作者的私有 API key,本仓库不应分发他人的凭据,也不该让译文经过一个
来路不明的中转服务。需要第三条通道时由调用方自行配置模型后端。

约定:mask 返回的 tokens 是 [(序号, 原文片段), ...];unmask 返回 (还原文本, 是否全部
占位符都被还原);translate_free 任何失败都返回 None,绝不抛异常。
"""

import html
import json
import logging
import re
import time
from urllib.parse import quote

import httpx

log = logging.getLogger("bsc.translator.free")

UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36"
# 目标语言 → (Edge 代码, Google 代码);与上游 LANG_MAP 一致
LANGS = {
    "zh-CN": ("zh-Hans", "zh-CN"),
    "zh-TW": ("zh-Hant", "zh-TW"),
    "en": ("en", "en"),
    "fr": ("fr", "fr"),
    "ja": ("ja", "ja"),
    "ko": ("ko", "ko"),
    "de": ("de", "de"),
    "es": ("es", "es"),
    "ru": ("ru", "ru"),
    "vi": ("vi", "vi"),
    "pt-BR": ("pt", "pt"),
    "tr": ("tr", "tr"),
    "th": ("th", "th"),
}

_GOOGLE_GTX_URL = "https://translate.googleapis.com/translate_a/single"
_EDGE_URL = "https://edge.microsoft.com/translate/translatetext"
# 轮询顺序照抄上游 FREE_TRANSPORTS(去掉 google-html 后 Edge 排最前);粘性 10 分钟
_ORDER = ("edge", "google-gtx")
_STICKY_S = 10 * 60
# 非末位通道用短超时,给下一条通道留时间(上游 FREE_TRANSPORT_FALLBACK_TIMEOUT_MS)
_FALLBACK_TIMEOUT_S = 4.5
_client: httpx.AsyncClient | None = None
_preferred: tuple[str, float] = ("", 0.0)  # (上次成功的通道, 过期时刻;time.monotonic())

# ---- 遮罩正则:逐字对照上游,仅把 JS 的 Unicode 属性转义换成等价字符区间(Python re 不支持 \p{...}) ----
# \p{Script=Latin} / \p{M} / \p{L} 的区间按 Unicode 15.1 生成,与上游所用 ICU 的差异只落在未分配码点上
_LATIN = (
    "\u0041-\u005a\u0061-\u007a\u00aa\u00ba\u00c0-\u00d6\u00d8-\u00f6\u00f8-\u02b8\u02e0-\u02e4\u1d00-\u1d25"
    "\u1d2c-\u1d5c\u1d62-\u1d65\u1d6b-\u1d77\u1d79-\u1dbe\u1e00-\u1eff\u2071\u207f\u2090-\u209c"
    "\u212a-\u212b\u2132\u214e\u2160-\u2188\u2c60-\u2c7f\ua722-\ua787\ua78b-\ua7dc\ua7f1-\ua7ff"
    "\uab30-\uab5a\uab5c-\uab64\uab66-\uab69\ufb00-\ufb06\uff21-\uff3a\uff41-\uff5a"
    "\U00010780-\U00010785\U00010787-\U000107b0\U000107b2-\U000107ba\U0001df00-\U0001df1e\U0001df25-\U0001df2a"
)
# \p{M}(组合标记)。区间按 Unicode 17 / ICU 78 生成,这是上游运行时实际使用的表;比 Python 的 unicodedata(15.1)新
_MARK = (
    "\u0300-\u036f\u0483-\u0489\u0591-\u05bd\u05bf\u05c1-\u05c2\u05c4-\u05c5\u05c7\u0610-\u061a\u064b-\u065f\u0670" "\u06d6-\u06dc\u06df-\u06e4\u06e7-\u06e8\u06ea-\u06ed\u0711\u0730-\u074a\u07a6-\u07b0\u07eb-\u07f3\u07fd\u0816-\u0819" "\u081b-\u0823\u0825-\u0827\u0829-\u082d\u0859-\u085b\u0897-\u089f\u08ca-\u08e1\u08e3-\u0903\u093a-\u093c" "\u093e-\u094f\u0951-\u0957\u0962-\u0963\u0981-\u0983\u09bc\u09be-\u09c4\u09c7-\u09c8\u09cb-\u09cd\u09d7\u09e2-\u09e3"
    "\u09fe\u0a01-\u0a03\u0a3c\u0a3e-\u0a42\u0a47-\u0a48\u0a4b-\u0a4d\u0a51\u0a70-\u0a71\u0a75\u0a81-\u0a83\u0abc" "\u0abe-\u0ac5\u0ac7-\u0ac9\u0acb-\u0acd\u0ae2-\u0ae3\u0afa-\u0aff\u0b01-\u0b03\u0b3c\u0b3e-\u0b44\u0b47-\u0b48" "\u0b4b-\u0b4d\u0b55-\u0b57\u0b62-\u0b63\u0b82\u0bbe-\u0bc2\u0bc6-\u0bc8\u0bca-\u0bcd\u0bd7\u0c00-\u0c04\u0c3c" "\u0c3e-\u0c44\u0c46-\u0c48\u0c4a-\u0c4d\u0c55-\u0c56\u0c62-\u0c63\u0c81-\u0c83\u0cbc\u0cbe-\u0cc4\u0cc6-\u0cc8"
    "\u0cca-\u0ccd\u0cd5-\u0cd6\u0ce2-\u0ce3\u0cf3\u0d00-\u0d03\u0d3b-\u0d3c\u0d3e-\u0d44\u0d46-\u0d48\u0d4a-\u0d4d\u0d57" "\u0d62-\u0d63\u0d81-\u0d83\u0dca\u0dcf-\u0dd4\u0dd6\u0dd8-\u0ddf\u0df2-\u0df3\u0e31\u0e34-\u0e3a\u0e47-\u0e4e\u0eb1" "\u0eb4-\u0ebc\u0ec8-\u0ece\u0f18-\u0f19\u0f35\u0f37\u0f39\u0f3e-\u0f3f\u0f71-\u0f84\u0f86-\u0f87\u0f8d-\u0f97" "\u0f99-\u0fbc\u0fc6\u102b-\u103e\u1056-\u1059\u105e-\u1060\u1062-\u1064\u1067-\u106d\u1071-\u1074\u1082-\u108d\u108f"
    "\u109a-\u109d\u135d-\u135f\u1712-\u1715\u1732-\u1734\u1752-\u1753\u1772-\u1773\u17b4-\u17d3\u17dd\u180b-\u180d\u180f" "\u1885-\u1886\u18a9\u1920-\u192b\u1930-\u193b\u1a17-\u1a1b\u1a55-\u1a5e\u1a60-\u1a7c\u1a7f\u1ab0-\u1add\u1ae0-\u1aeb" "\u1b00-\u1b04\u1b34-\u1b44\u1b6b-\u1b73\u1b80-\u1b82\u1ba1-\u1bad\u1be6-\u1bf3\u1c24-\u1c37\u1cd0-\u1cd2" "\u1cd4-\u1ce8\u1ced\u1cf4\u1cf7-\u1cf9\u1dc0-\u1dff\u20d0-\u20f0\u2cef-\u2cf1\u2d7f\u2de0-\u2dff\u302a-\u302f"
    "\u3099-\u309a\ua66f-\ua672\ua674-\ua67d\ua69e-\ua69f\ua6f0-\ua6f1\ua802\ua806\ua80b\ua823-\ua827\ua82c\ua880-\ua881" "\ua8b4-\ua8c5\ua8e0-\ua8f1\ua8ff\ua926-\ua92d\ua947-\ua953\ua980-\ua983\ua9b3-\ua9c0\ua9e5\uaa29-\uaa36\uaa43" "\uaa4c-\uaa4d\uaa7b-\uaa7d\uaab0\uaab2-\uaab4\uaab7-\uaab8\uaabe-\uaabf\uaac1\uaaeb-\uaaef\uaaf5-\uaaf6\uabe3-\uabea" "\uabec-\uabed\ufb1e\ufe00-\ufe0f\ufe20-\ufe2f\U000101fd\U000102e0\U00010376-\U0001037a\U00010a01-\U00010a03"
    "\U00010a05-\U00010a06\U00010a0c-\U00010a0f\U00010a38-\U00010a3a\U00010a3f\U00010ae5-\U00010ae6\U00010d24-\U00010d27" "\U00010d69-\U00010d6d\U00010eab-\U00010eac\U00010efa-\U00010eff\U00010f46-\U00010f50\U00010f82-\U00010f85" "\U00011000-\U00011002\U00011038-\U00011046\U00011070\U00011073-\U00011074\U0001107f-\U00011082\U000110b0-\U000110ba" "\U000110c2\U00011100-\U00011102\U00011127-\U00011134\U00011145-\U00011146\U00011173\U00011180-\U00011182"
    "\U000111b3-\U000111c0\U000111c9-\U000111cc\U000111ce-\U000111cf\U0001122c-\U00011237\U0001123e\U00011241" "\U000112df-\U000112ea\U00011300-\U00011303\U0001133b-\U0001133c\U0001133e-\U00011344\U00011347-\U00011348" "\U0001134b-\U0001134d\U00011357\U00011362-\U00011363\U00011366-\U0001136c\U00011370-\U00011374\U000113b8-\U000113c0" "\U000113c2\U000113c5\U000113c7-\U000113ca\U000113cc-\U000113d0\U000113d2\U000113e1-\U000113e2\U00011435-\U00011446"
    "\U0001145e\U000114b0-\U000114c3\U000115af-\U000115b5\U000115b8-\U000115c0\U000115dc-\U000115dd\U00011630-\U00011640" "\U000116ab-\U000116b7\U0001171d-\U0001172b\U0001182c-\U0001183a\U00011930-\U00011935\U00011937-\U00011938" "\U0001193b-\U0001193e\U00011940\U00011942-\U00011943\U000119d1-\U000119d7\U000119da-\U000119e0\U000119e4" "\U00011a01-\U00011a0a\U00011a33-\U00011a39\U00011a3b-\U00011a3e\U00011a47\U00011a51-\U00011a5b\U00011a8a-\U00011a99"
    "\U00011b60-\U00011b67\U00011c2f-\U00011c36\U00011c38-\U00011c3f\U00011c92-\U00011ca7\U00011ca9-\U00011cb6" "\U00011d31-\U00011d36\U00011d3a\U00011d3c-\U00011d3d\U00011d3f-\U00011d45\U00011d47\U00011d8a-\U00011d8e" "\U00011d90-\U00011d91\U00011d93-\U00011d97\U00011ef3-\U00011ef6\U00011f00-\U00011f01\U00011f03\U00011f34-\U00011f3a" "\U00011f3e-\U00011f42\U00011f5a\U00013440\U00013447-\U00013455\U0001611e-\U0001612f\U00016af0-\U00016af4"
    "\U00016b30-\U00016b36\U00016f4f\U00016f51-\U00016f87\U00016f8f-\U00016f92\U00016fe4\U00016ff0-\U00016ff1" "\U0001bc9d-\U0001bc9e\U0001cf00-\U0001cf2d\U0001cf30-\U0001cf46\U0001d165-\U0001d169\U0001d16d-\U0001d172" "\U0001d17b-\U0001d182\U0001d185-\U0001d18b\U0001d1aa-\U0001d1ad\U0001d242-\U0001d244\U0001da00-\U0001da36" "\U0001da3b-\U0001da6c\U0001da75\U0001da84\U0001da9b-\U0001da9f\U0001daa1-\U0001daaf\U0001e000-\U0001e006"
    "\U0001e008-\U0001e018\U0001e01b-\U0001e021\U0001e023-\U0001e024\U0001e026-\U0001e02a\U0001e08f\U0001e130-\U0001e136" "\U0001e2ae\U0001e2ec-\U0001e2ef\U0001e4ec-\U0001e4ef\U0001e5ee-\U0001e5ef\U0001e6e3\U0001e6e6\U0001e6ee-\U0001e6ef" "\U0001e6f5\U0001e8d0-\U0001e8d6\U0001e944-\U0001e94a\U000e0100-\U000e01ef"
)
# \p{L}:Unicode 类别 L* 与 Python 的 str.isalpha() 逐码点一致(已全量核对),不必再堆区间
_LETTER = r"[^\W\d_]"
# JS 的 \s(有无 u 标志都一样):Python 的 \s 在 Unicode / ASCII 模式下都与它不同
_JS_WS = r" \t\n\r\f\v\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000\ufeff"


def _js(pattern: str) -> re.Pattern[str]:
    """把正则里的 ~S~(JS 的 \\s 字符类)与 ~s~(同一集合,放在 [^...] 内部)展开,再按 JS 语义编译。

    JS 的 \\w / \\d / \\b 无论有无 u 标志都只认 ASCII(Python 默认是 Unicode),所以固定加 re.ASCII;
    JS 的 \\s 与 Python 的 \\s 在任何模式下都不相等,用 _JS_WS 显式给出。
    """
    return re.compile(pattern.replace("~S~", "[" + _JS_WS + "]").replace("~s~", _JS_WS), re.ASCII)


_HR_LINE_RE = re.compile(r"^[ \t]*(?:(?:\*[ \t]*){3,}|(?:-[ \t]*){3,}|(?:_[ \t]*){3,})[ \t]*\r?$")
_FENCE_OPEN_RE = re.compile(r"^([ \t]*)(`{3,}|~{3,})([^\n]*)$")
# 围栏内的注释行:# / // / --(shell、python、yaml、js、ts、sql、lua 都是这些)。translate_code 开启时只有这些行的自然语言留着翻译
_CODE_COMMENT_RE = re.compile(r"^[ \t]*(#|//|--)[ \t]?[^!\[=:]")
_INLINE_CODE_RE = re.compile(r"(`+)([^\n]*?)\1")
_URL_RE = _js(r'''https?://[^~s~<>"'`\])]+''')
_WIN_PATH_RE = _js(r'''\b[A-Za-z]:\\(?:[^~s~"'`<>|*?]+\\)*[^~s~"'`<>|*?]+|\b[A-Za-z]:/(?:[^~s~"'`<>|*?]+/)+[^~s~"'`<>|*?]+''')
# 路径片段里排除的标点含全角右括号「)」(上游原文如此);\b 在 CJK 之前也成立,所以不用 re.ASCII
_POSIX_OR_REL_PATH_RE = _js(
    r'''(?<![A-Za-z0-9_.:])(?:(?:\.\.?|~)/[^~s~"'`<>),;:!?]+'''
    r'''|/(?:Users|home|etc|var|tmp|opt|usr|bin|lib|src|app|mnt|proc|dev|Applications|Library|System|Volumes)(?:/[^~s~"'`<>),;:!?]+)+'''
    # 路径后面紧跟的 :行号(:列号) / #L行号 一起保护:机翻会把冒号换成全角,跳转就失效了(对上游的有意扩展)
    r'''|(?:[A-Za-z0-9_.-]+/)+[A-Za-z0-9_.-]+\.[A-Za-z][A-Za-z0-9]{0,7}(?::\d+(?::\d+)?|#L\d+(?:-L\d+)?)?)(?![A-Za-z0-9_/-])'''
)
# issue / PR 引用:#42 —— 前面是行首 / 空白 / 括号,后面不是字母数字;最多 5 位(避开 markdown 标题 "# 42" 与六位十六进制色值 #123456)。
# 机翻会把它译成「第 42 期」,链接提供者就认不出来了(对上游的有意扩展)
_ISSUE_REF_RE = _js(r"(?:(?<=^)|(?<=[~s~(]))#[0-9]{1,5}(?![\w])")
_TECHNICAL_FILE_EXTENSIONS = "|".join((
    "js|mjs|cjs|ts|tsx|jsx|json|jsonc|jsonl|md|txt|yml|yaml|toml|ini|env",
    "sh|ps1|cmd|bat|py|rb|go|mod|rs|java|kt|c|cc|cpp|h|hpp|cs|php|sql",
    "css|scss|less|html|htm|xml|svg|vue|svelte|wasm|lock|cfg|conf|log|db|sqlite",
    "csv|proto|gradle|cmake|mk|plist|lnk",
))
_SCOPED_PACKAGE = r"[a-z0-9][a-z0-9._-]*/[a-z0-9](?:[a-z0-9._-]*[a-z0-9_-])?"
_SCOPED_PACKAGE_PATH_RE = re.compile(f"^{_SCOPED_PACKAGE}$")
_TECHNICAL_TOKEN_RE = _js(
    r"(?<![\w" + _LATIN + _MARK + r".$@%/\\-])(?:"
    # 占位符来自前几遍遮罩,别把它包进调用形 token 里
    r"[A-Za-z_$][\w$]*\.[A-Za-z_$][\w$]*\((?:(?!\{\{~S~*\d+~S~*\}\})[^()\r\n]){0,40}\)|"
    r"[\w-]+(?:\.[\w-]+)*\.(?:" + _TECHNICAL_FILE_EXTENSIONS + r")(?::\d+(?::\d+)?|#L\d+(?:-L\d+)?)?|"
    r"--[A-Za-z0-9][\w-]*|\$[A-Z][A-Z0-9_]+|%[A-Z][A-Z0-9_]+%|@" + _SCOPED_PACKAGE + r"|"
    r"[A-Za-z][A-Za-z0-9]*_\w+|[a-z][a-z0-9]*[A-Z][A-Za-z0-9]*"
    r")(?![\w" + _LATIN + _MARK + r"$@%/\\-]|\.+\w)"
)
# MT 常把 {{1}} 弄成 {{ 1 }} / ｛｛１｝｝ / {｛０｝}:花括号与数字都接受全角,数字间可加空白
_PLACEHOLDER_RE = _js(r"(?:\{|｛)~S~*(?:\{|｛)~S~*([0-9０-９]+)~S~*(?:\}|｝)~S~*(?:\}|｝)")
_FULLWIDTH_DIGITS = str.maketrans("０１２３４５６７８９", "0123456789")


def _trim_url_trailing_punctuation(raw_url: str) -> tuple[str, str]:
    """URL 末尾的句读 / 多余的右括号不属于链接,留在遮罩外。"""
    url, suffix = raw_url, ""
    while url:
        last = url[-1]
        if last in ".,;:!?":
            suffix, url = last + suffix, url[:-1]
        elif last == ")" and url.count("(") < url.count(")"):
            suffix, url = last + suffix, url[:-1]
        else:
            break
    return url, suffix


def _mask(text: str, translate_comments: bool = False) -> tuple[str, list[tuple[int, str]], set[int]]:
    """mask 的内核;额外返回第 5 遍(technical 类)产生的 token 序号,should_skip 要用。

    translate_comments=True(display.translate_code 开启时):围栏代码块不整块遮罩,改成逐行 —— 代码行各自
    遮罩成占位符,注释行(# / // / --)里的自然语言留在外面送去翻译。整块遮罩会让通道只看到一个占位符,
    注释也一起被"保护"掉,于是 translate_code 永远译不出任何东西。
    """
    used = {int(m.group(1)) for m in re.finditer(r"\{\{\s*(\d+)\s*\}\}", text)}
    tokens: list[tuple[int, str]] = []
    next_idx = [0]

    def register(value: str) -> str:
        while next_idx[0] in used:
            next_idx[0] += 1
        used.add(next_idx[0])
        tokens.append((next_idx[0], value))
        next_idx[0] += 1
        return "{{" + str(next_idx[0] - 1) + "}}"

    # Pass 1:围栏代码块与独立水平线(逐行状态机)
    lines = text.split("\n")
    out_lines: list[str] = []
    i = 0

    def mask_fence_block(block_lines: list[str]) -> None:
        if not translate_comments:
            out_lines.append(register("\n".join(block_lines)))
            return
        out_lines.append(register(block_lines[0]))  # 开围栏行
        inner = block_lines[1:-1] if len(block_lines) > 1 else []
        for inner_line in inner:
            m = _CODE_COMMENT_RE.match(inner_line) if translate_comments else None
            if m is None:
                out_lines.append(register(inner_line))
            else:
                # 注释行:前缀(# / // / --)也遮罩 —— 机翻会把它当标点吃掉;只留注释里的自然语言
                out_lines.append(register(inner_line[: m.end(1)]) + inner_line[m.end(1) :])
        if len(block_lines) > 1:
            out_lines.append(register(block_lines[-1]))  # 关围栏行

    while i < len(lines):
        line = lines[i]
        open_match = _FENCE_OPEN_RE.match(line)
        if open_match:
            fence_char, fence_len = open_match.group(2)[0], len(open_match.group(2))
            close_re = re.compile(r"^[ \t]*" + re.escape(fence_char) + "{" + str(fence_len) + r",}[ \t]*\r?$")
            block_lines = [line]
            i += 1
            while i < len(lines):
                block_lines.append(lines[i])
                if close_re.match(lines[i]):
                    i += 1
                    break
                i += 1
            mask_fence_block(block_lines)
            continue
        if _HR_LINE_RE.match(line):
            out_lines.append(register(line))
            i += 1
            continue
        out_lines.append(line)
        i += 1

    masked = "\n".join(out_lines)

    # Pass 2:行内代码
    masked = _INLINE_CODE_RE.sub(lambda m: register(m.group(0)), masked)

    # Pass 3:URL
    def _url_repl(m: re.Match[str]) -> str:
        url, suffix = _trim_url_trailing_punctuation(m.group(0))
        return m.group(0) if not url else register(url) + suffix

    masked = _URL_RE.sub(_url_repl, masked)

    # Pass 4:Windows 路径 / POSIX 绝对路径 / 相对路径 / 工程文件路径
    masked = _WIN_PATH_RE.sub(lambda m: register(m.group(0)), masked)
    # 带 . 的 scoped package(如 @scope/pkg.js)长得像路径;前面是 @ 时留给下一遍
    pieces: list[str] = []
    pos = 0
    for m in _POSIX_OR_REL_PATH_RE.finditer(masked):
        if m.start() > 0 and masked[m.start() - 1] == "@" and _SCOPED_PACKAGE_PATH_RE.fullmatch(m.group(0)):
            continue
        pieces += [masked[pos:m.start()], register(m.group(0))]
        pos = m.end()
    masked = "".join(pieces) + masked[pos:]

    # Pass 5:裸文件名与无歧义的代码标识符
    tech_from = len(tokens)
    masked = _TECHNICAL_TOKEN_RE.sub(lambda m: register(m.group(0)), masked)
    # Pass 6:issue / PR 引用
    masked = _ISSUE_REF_RE.sub(lambda m: register(m.group(0)), masked)
    return masked, tokens, {index for index, _ in tokens[tech_from:]}


def mask(text: str, translate_comments: bool = False) -> tuple[str, list[tuple[int, str]]]:
    """遮罩 Markdown 结构与技术 token 为 {{0}}、{{1}}…(避开原文里已有的编号),返回 (遮罩文本, [(序号, 原文片段), ...])。"""
    masked, tokens, _ = _mask(text, translate_comments)
    return masked, tokens


def unmask(text: str, tokens) -> tuple[str, bool]:
    """还原占位符;返回 (还原文本, 是否全部占位符都被还原)。兼容 MT 加的空格与全角花括号 / 全角数字。"""
    if not tokens:
        return text, True
    by_index = {index: value for index, value in tokens}

    def _restore(m: re.Match[str]) -> str:
        digits = m.group(1).translate(_FULLWIDTH_DIGITS)
        value = by_index.get(int(digits), None)
        return m.group(0) if value is None else value

    restored = _PLACEHOLDER_RE.sub(_restore, text)
    found = {int(m.group(1).translate(_FULLWIDTH_DIGITS)) for m in _PLACEHOLDER_RE.finditer(text)}
    if not all(i in found for i in by_index):
        return restored, False
    return restored, True


# ---- should_skip:判断这段文本是否已是目标语言(或根本没有可译文字),是则不必送翻译 ----
# 各语言的「提示词」正则照抄上游(/i/,无 u 标志):\b 是 ASCII 语义,故加 re.ASCII;
# re.I 对 ſ~s 成立、对 ı~i 不成立,与上游 TURKISH_HINT_RE 的 i+u 标志(Case_Insensitive + Unicode)一致
_ENGLISH_HINT_RE = re.compile(r"\b(?:the|and|that|with|this|from|have|will|should|would|could|into|about|check|need|using|there|their|which|when|where|because|before|after)\b", re.I | re.ASCII)
_FRENCH_HINT_RE = re.compile(r"\b(?:les|des|une|pour|dans|avec|nous|vous|est|sont|mais|comme|aussi|être|cette|chez)\b|[àâæçéèêëîïôœùûüÿ]", re.I | re.ASCII)
_GERMAN_HINT_RE = re.compile(r"\b(?:der|die|das|und|ist|nicht|mit|auf|für|eine|einen|einem|werden|kann|auch|oder|über)\b|[äöüß]", re.I | re.ASCII)
_SPANISH_HINT_RE = re.compile(r"\b(?:los|las|una|para|por|con|como|pero|más|este|esta|entre|sobre|desde|está|son)\b|[áéíóúñ¿¡]", re.I | re.ASCII)
_PORTUGUESE_HINT_RE = re.compile(r"\b(?:para|como|mais|uma|isso|este|esta|entre|sobre|desde|pelo|pela|dos|das|nos|nas|sem|mas|porque|quando|onde|pode|aqui|fazer|agora|muito|tudo|cada|outro|outra|ainda)\b|(?<!\.)\bcom\b|[ãõçáéíóúâêôà]", re.I | re.ASCII)
_VIETNAMESE_UNIQUE_RE = re.compile(r"[ăâđơưĂÂĐƠƯằắẳẵặầấẩẫậềếểễệồốổỗộờớởỡợừứửữự]")
_TURKISH_UNIQUE_RE = re.compile(r"[ğĞıİşŞ]")
# 上游 /iu:\p{L} 即字母;字符类里写作 [^\W\d_](\p{L} 的补集与 '’. 合并)
_TURKISH_HINT_RE = re.compile(r"(?<![^\W\d_'’.])(?:ve|ile|bir|bu|için|gibi|olarak|daha|olan|veya|ancak|fakat|çünkü|eğer|değil|üzerinde|sonra|önce|hata|dosya|komut|işlem|kontrol|tamamlandı|güncelleme|ayarlar|başarılı|çalışıyor|bekleniyor|yapılandırma|sonuç)(?![^\W\d_])", re.I)
_HAN = (
    "\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u3005\u3007\u3021-\u3029\u3038-\u303b\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufa6d\ufa70-\ufad9"
    "\U00016fe2-\U00016fe3\U00016ff0-\U00016ff6\U00020000-\U0002a6df\U0002a700-\U0002b81d\U0002b820-\U0002cead"
    "\U0002ceb0-\U0002ebe0\U0002ebf0-\U0002ee5d\U0002f800-\U0002fa1d\U00030000-\U0003134a\U00031350-\U00033479"
)
_HIRAGANA = "\u3041-\u3096\u309d-\u309f\U0001b001-\U0001b11f\U0001b132\U0001b150-\U0001b152\U0001f200"
_KATAKANA = (
    "\u30a1-\u30fa\u30fd-\u30ff\u31f0-\u31ff\u32d0-\u32fe\u3300-\u3357\uff66-\uff6f\uff71-\uff9d"
    "\U0001aff0-\U0001aff3\U0001aff5-\U0001affb\U0001affd-\U0001affe\U0001b000\U0001b120-\U0001b122\U0001b155\U0001b164-\U0001b167"
)
_HANGUL = (
    "\u1100-\u11ff\u302e-\u302f\u3131-\u318e\u3200-\u321e\u3260-\u327e\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb"
    "\uffa0-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc"
)
_CYRILLIC = "\u0400-\u0484\u0487-\u052f\u1c80-\u1c8a\u1d2b\u1d78\u2de0-\u2dff\ua640-\ua69f\ufe2e-\ufe2f\U0001e030-\U0001e06d\U0001e08f"
_THAI = "\u0e01-\u0e3a\u0e40-\u0e5b"
# 与上游计数顺序一致:Han / 假名(平假名+片假名) / 谚文 / 西里尔 / 泰文 / 拉丁
_SCRIPTS = tuple(re.compile("[" + cls + "]") for cls in (_HAN, _HIRAGANA + _KATAKANA, _HANGUL, _CYRILLIC, _THAI, _LATIN))
# [^\p{L}]+:连续非字母。Python 的 [^\W\d_] 与 str.isalpha() 逐码点等价(已全量核对),这里取其补集
_NON_LETTER_RE = re.compile(r"[\W\d_]+")
_PLACEHOLDER_PLAIN_RE = _js(r"\{\{\d+\}\}")
_ANY_LETTER_RE = re.compile(_LETTER)
_ASCII_LETTER_RE = re.compile(r"[A-Za-z]")
# 短大写缩写(API、JSON、HTTP);上游无 u 标志,\b 只在 ASCII 词边界成立
_ACRONYM_RE = re.compile(r"\b[A-Z]{2,6}\b", re.ASCII)


def _is_target_language(unmasked_prose: str, target: str) -> bool:
    """unmasked_prose:占位符已替换成空格的遮罩文本;target 取 zh-CN / zh-TW / en / ja / ko。"""
    prose = _NON_LETTER_RE.sub(" ", unmasked_prose).strip()
    han, kana, hangul, cyrillic, thai, latin = (len(rx.findall(prose)) for rx in _SCRIPTS)
    total_letters = han + kana + hangul + cyrillic + thai + latin
    if total_letters == 0:
        return False

    # 有非拉丁文字时,短大写缩写(API、JSON、HTTP)不计入拉丁字母
    prose_no_acronyms = _NON_LETTER_RE.sub(" ", _ACRONYM_RE.sub(" ", unmasked_prose)).strip()
    non_acronym_latin = len(_SCRIPTS[5].findall(prose_no_acronyms))
    effective_total_for_non_latin = han + kana + hangul + cyrillic + thai + non_acronym_latin

    if target in ("zh-CN", "zh-TW"):
        if kana > 0 and kana / (han + kana) >= 0.1:
            return False
        if hangul > 0 and hangul / (han + hangul) >= 0.1:
            return False
        return han >= 2 and effective_total_for_non_latin > 0 and han / effective_total_for_non_latin >= 0.4

    if target == "ja":
        return kana >= 2 and effective_total_for_non_latin > 0 and (kana + han) / effective_total_for_non_latin >= 0.5
    if target == "ko":
        return hangul >= 2 and effective_total_for_non_latin > 0 and hangul / effective_total_for_non_latin >= 0.45

    if target == "en":
        if latin < 4 or latin / total_letters < 0.85:
            return False
        if len(_ASCII_LETTER_RE.findall(prose)) / latin < 0.97:
            return False
        if _VIETNAMESE_UNIQUE_RE.search(prose) or _TURKISH_UNIQUE_RE.search(unmasked_prose):
            return False
        if _ENGLISH_HINT_RE.search(unmasked_prose):
            return True
        # 短的纯 ASCII 短语,且没有法 / 德 / 西 / 葡 / 土语标记
        return not (_FRENCH_HINT_RE.search(unmasked_prose) or _GERMAN_HINT_RE.search(unmasked_prose) or _SPANISH_HINT_RE.search(unmasked_prose)
                    or _PORTUGUESE_HINT_RE.search(unmasked_prose) or _TURKISH_HINT_RE.search(unmasked_prose))
    return False


_SKIP_TARGETS = ("zh-CN", "zh-TW", "en", "ja", "ko")


def should_skip(text: str, target: str = "zh-CN", translate_comments: bool = False) -> bool:
    """这段文本已是目标语言、或没有可译文字时返回 True(不必送翻译)。只支持 zh-CN / zh-TW / en / ja / ko,其余目标回落 zh-CN 判断。"""
    if not isinstance(text, str) or not text.strip():
        return True
    masked, tokens, technical = _mask(text.strip(), translate_comments)
    unmasked_prose = _PLACEHOLDER_PLAIN_RE.sub(" ", masked)
    if not _ANY_LETTER_RE.search(unmasked_prose):
        return True
    key = target if target in _SKIP_TARGETS else "zh-CN"
    if not _is_target_language(unmasked_prose, key):
        return False
    # 遮罩会改变短小中英混排文本的文字比例或语言提示;把 technical 类 token 还原后再判一次
    technical_tokens = [t for t in tokens if t[0] in technical]
    if not technical_tokens:
        return True
    return _is_target_language(unmask(masked, technical_tokens)[0], key)


def _no_translatable_text(text: str, translate_comments: bool = False) -> bool:
    """遮罩掉代码 / 路径 / 符号后一个字母都不剩(空串、纯代码围栏、纯 URL、纯数字)。

    translate_comments=True 时围栏按行遮罩,注释行的字母算"可译文字"—— 否则带注释的代码块会被当成纯代码直接放弃。
    """
    if not isinstance(text, str) or not text.strip():
        return True
    masked, _, _ = _mask(text.strip(), translate_comments)
    return not _ANY_LETTER_RE.search(_PLACEHOLDER_PLAIN_RE.sub(" ", masked))


# ---- 通道:请求格式照抄上游(URL、query、headers、body 编码、响应解析) ----
async def _edge(text: str, client: httpx.AsyncClient, lang: str, timeout_s: float) -> str:
    normalized = text.replace("\r\n", "\n")
    # 上游先把文本 HTML 转义再放进 JSON,响应再反转义一次;占位符里的花括号经此不受 MT 改写
    resp = await client.post(
        _EDGE_URL,
        params={"from": "", "to": lang, "isEnterpriseClient": "false"},
        headers={"Content-Type": "application/json", "User-Agent": UA},
        content=json.dumps([html.escape(normalized, quote=True)]),
        timeout=timeout_s,
    )
    if resp.status_code != 200:
        raise RuntimeError(f"Microsoft Edge translate failed with HTTP {resp.status_code}")
    data = resp.json()
    raw = None
    if isinstance(data, list) and data:
        first = data[0]
        if isinstance(first, str):
            raw = first
        elif isinstance(first, dict):
            translations = first.get("translations")
            if isinstance(translations, list) and translations and isinstance(translations[0], dict):
                raw = translations[0].get("text")
    if not isinstance(raw, str):
        raise RuntimeError("Microsoft Edge translate returned an unexpected payload")
    return _unescape_html_once(raw)


async def _google_gtx(text: str, client: httpx.AsyncClient, lang: str, timeout_s: float) -> str:
    normalized = text.replace("\r\n", "\n")
    resp = await client.post(
        _GOOGLE_GTX_URL,
        params={"client": "gtx", "sl": "auto", "tl": lang, "dt": "t"},
        headers={"Content-Type": "application/x-www-form-urlencoded;charset=UTF-8", "User-Agent": UA},
        content="q=" + quote(normalized, safe=""),
        timeout=timeout_s,
    )
    if resp.status_code != 200:
        raise RuntimeError(f"Google GTX translate failed with HTTP {resp.status_code}")
    data = resp.json()
    if not isinstance(data, list) or not data or not isinstance(data[0], list):
        raise RuntimeError("Google GTX translate returned an unexpected payload")
    return "".join(seg[0] for seg in data[0] if isinstance(seg, list) and seg and isinstance(seg[0], str))


_NAMED_HTML_ENTITIES = {"amp": "&", "lt": "<", "gt": ">", "quot": '"', "apos": "'", "nbsp": " "}


def _unescape_html_once(text: str) -> str:
    """上游 unescapeHtmlOnce:只认这几个具名实体与数字实体,其余原样保留。"""
    def _sub(m: re.Match[str]) -> str:
        dec, hexa, name = m.group(2), m.group(3), m.group(1).lower()
        code = int(dec) if dec is not None else int(hexa, 16) if hexa is not None else None
        if code is not None:
            return chr(code) if 0 <= code <= 0x10FFFF else m.group(0)
        return _NAMED_HTML_ENTITIES.get(name, m.group(0))

    return re.sub(r"&(amp|lt|gt|quot|apos|nbsp|#(\d+)|#x([0-9a-f]+));", _sub, text, flags=re.I | re.ASCII)


_CHANNELS = {"edge": _edge, "google-gtx": _google_gtx}


def _candidates(now: float) -> tuple[str, ...]:
    """上次成功的通道在粘性期内排第一,其余保持默认顺序。"""
    preferred, expires_at = _preferred
    if preferred in _ORDER and now < expires_at:
        return (preferred,) + tuple(name for name in _ORDER if name != preferred)
    return _ORDER


def _set_preferred(name: str, expires_at: float) -> None:
    global _preferred
    _preferred = (name, expires_at)


async def _get_client() -> httpx.AsyncClient:
    global _client
    if _client is None or _client.is_closed:
        _client = httpx.AsyncClient()
    return _client


async def translate_free(text: str, client: httpx.AsyncClient | None = None, target: str = "zh-CN", timeout_s: float = 6.0, translate_comments: bool = False) -> str | None:
    """免登录翻译:遮罩 → 通道轮询(Microsoft Edge、Google GTX)→ 审计 → 还原。任何失败返回 None,绝不抛异常。

    上次成功的通道 10 分钟内优先;非末位通道用较短超时,给下一条通道留时间。
    """
    try:
        if _no_translatable_text(text, translate_comments):
            return None  # 空串 / 纯代码 / 纯符号:没有译文可言
        if should_skip(text, target, translate_comments=translate_comments):
            return text  # 已是目标语言:照抄上游,原文即译文
        masked, tokens = mask(text, translate_comments=translate_comments)
        edge_lang, google_lang = LANGS.get(target, LANGS["zh-CN"])
        http = client or await _get_client()
        candidates = _candidates(time.monotonic())
        best_fallback = None
        for i, name in enumerate(candidates):
            is_last = i == len(candidates) - 1
            limit = timeout_s if is_last else min(_FALLBACK_TIMEOUT_S, timeout_s)
            try:
                translated = await _CHANNELS[name](masked, http, edge_lang if name == "edge" else google_lang, limit)
            except Exception as e:  # 网络 / 超时 / HTTP 错误 / 响应格式不对:换下一条通道
                log.debug("free %s failed: %r", name, e)
                if _preferred[0] == name:
                    _set_preferred("", 0.0)
                continue
            if not translated.strip():
                log.debug("free %s returned empty", name)
                continue
            restored, ok = unmask(translated, tokens)
            if ok:
                _set_preferred(name, time.monotonic() + _STICKY_S)
                return restored
            # 有占位符被 MT 吃掉:记下来,其余通道都不行时再考虑
            if best_fallback is None:
                best_fallback = name
        if best_fallback is not None:
            # 所有通道都吃掉了占位符:照抄上游,宁可返回原文也不返回缺技术 token 的残缺译文
            log.debug("free: %s dropped placeholders, returning source", best_fallback)
            return text
        return None
    except Exception as e:  # 契约:绝不抛异常
        log.debug("translate_free failed: %r", e)
        return None
