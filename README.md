# Bilingual-Sidecar

零侵入中英双语外挂套件:把 LLM 的英文思考过程(Thinking/Reasoning)与正文段落外挂成中文译文,
**不改发往上游大模型的 Prompt / 参数 / 工具定义**,只在渲染层或终端显示流旁路呈现。

两个独立可运行模块,共享同一翻译内核与 30 天 SQLite 缓存:

| 模块 | 载体 | 机制 |
| --- | --- | --- |
| `cli-sidecar-proxy` | omp / Hermes CLI | :18080 透明 SSE 旁路代理(OpenAI + Anthropic 双协议) |
| `orca-injector` | macOS Orca 桌面端 | CDP :9222 发现 + WebSocket 注入 + DOM 晚加载补扫 |

设计思路借鉴 [`WhiteBr1ck/agy-powertools`](https://github.com/WhiteBr1ck/agy-powertools)(XML `<source_text>`
防指令劫持、输出侧二次校验、防污染缓存、流式完整性校验),但**非复刻**:参数与部分机制为本套件自定,
逐条核实见 `docs/reviews/2026-12-18-bilingual-sidecar-架构核实.md`。

## 架构

```mermaid
flowchart LR
  U[omp / Hermes CLI] -->|BASE_URL 指向 :18080| P[cli-sidecar-proxy]
  P -->|SSE 原样透传| UP[上游模型网关]
  P -->|段落级翻译| T[translator 内核]
  T --> C[(SQLite 30d 缓存)]
  P -->|inject_quotes: 流内 [译] 引用块<br/>否则: 代理 stdout| U
  D[orca-injector daemon] -->|CDP ws :9222| O[Orca 页面]
  O -->|POST /translate| P
  X[omp-bilingual 扩展] -->|POST /translate| P
```

CLI 侧:代理把上游 SSE 逐行透传;代码围栏(``` ``` ```)内部与 `tool_calls` / `tool_use` 载荷不缓冲、不翻译;
围栏外的完整自然语言段落(按 `\n\n` 切分,围栏开启前的文字也单独成段)异步送翻译内核,译文以 `\n> **[译]** …\n\n` 引用块回注流
(或按配置旁路打印)。Anthropic 协议在 `content_block_stop` / `message_delta` / `message_stop`(以及 thinking 块的 `signature_delta`)处 hold 住待译段落,
保证 `message_stop` 仍是最后一个事件。非流式响应纯透传。

Orca 侧:daemon 轮询 `http://127.0.0.1:9222/json`,对每个 page target 建 WebSocket 注入 `inject.js`;
页面内 MutationObserver + click/toggle 补扫(1000ms 流式防抖 / 300ms 补扫延迟),右下角三态悬浮条
(双语对照 / 仅看译文 / 已关闭)。页面重载自动重注。

omp 原生路线(可行性验证通过,见 `packages/omp-bilingual`):omp 扩展用 `registerAssistantTextRenderer` /
`registerAssistantThinkingRenderer` 在正文段落和思考块下方显示译文。这是 omp 的纯显示契约——会话、`/export`、
发给模型的上下文都保持原文,不需要把 base_url 指到代理;译文同样取自 `POST /translate`。

## 目录结构

```text
.
├── config.yaml            # 统一配置(两模块共享;BSC_CONFIG 可覆盖路径)
├── start.sh               # 一键启动(venv/npm 首跑自举;Ctrl+C 优雅退出)
├── pyproject.toml         # uv workspace 根([tool.uv.workspace] members = packages/*)
├── package.json           # npm workspaces 根(orca-injector + omp-bilingual)
├── packages/
│   ├── cli-sidecar-proxy/ # bsc-proxy:双协议 SSE 透传 + 旁路翻译 + /translate + /healthz
│   │   ├── requirements.txt
│   │   └── src/bsc_proxy/server.py
│   ├── omp-bilingual/      # omp 扩展(单文件 TS):正文与思考块下方显示译文,纯显示
│   ├── translator-core/   # bsc-translator:翻译内核(XML 防劫持、SHA-256 30d SQLite 缓存、4s 熔断、输出侧校验)
│   │   └── src/bsc_translator/{translator.py,free.py}   # free.py = 免登录翻译(移植自 agy-powertools)
│   └── orca-injector/     # daemon.js(CDP 发现、注入、心跳重注、热重载)+ inject.js(页面脚本)
├── assets/omp-bilingual/  # omp 扩展效果截图
├── checks/                # 可重复运行的自检(自带 mock 上游/CDP,无需真实模型)
├── docs/reviews/          # 架构核实报告
├── docs/proposals/        # 优化提案与实施记录
├── logs/                  # 运行日志(gitignore)
└── data/                  # SQLite 缓存库(gitignore)
```

## 安装与启动

**不需要配置任何翻译模型。** 默认走免登录的公共翻译(微软 Edge / Google,移植自
[WhiteBr1ck/agy-powertools](https://github.com/WhiteBr1ck/agy-powertools),MIT):装完即可出中文。
想用自己的模型换更好的译文,再填 `translator.base_url` / `model`。

```bash
./start.sh                 # 首跑自动 uv sync + npm install;此后直接起
```

手动等价命令:

```bash
uv sync                                     # 根 .venv,workspace 成员可编辑安装
npm install                                 # 根 node_modules(workspaces)
.venv/bin/bsc-proxy                         # :18080(等价 python -m bsc_proxy.server)
node packages/orca-injector/daemon.js
```

## 配置(`config.yaml`)

| 键 | 默认 | 说明 |
| --- | --- | --- |
| `proxy.port` | `18080` | CLI 代理监听端口 |
| `proxy.upstream_url` | `http://127.0.0.1:18000` | 真实上游网关;请求 path/query/headers/body 原样转发 |
| `proxy.upstream_api_key` | `""` | 非空时替换客户端的 `Authorization` 为 `Bearer <key>`;为空则原样转发客户端自己的 |
| `proxy.inject_quotes` | `false` | `false`(默认) = 流原样透传、译文打印到代理 stdout(经 `start.sh` 启动即 `logs/proxy.log`;零污染,CLI 历史不含译文);`true` = 实验开关,`[译]` 引用块注入响应流(行内阅读,但译文会进入客户端对话历史) |
| `orca.cdp_url` | `http://127.0.0.1:9222` | Orca `--remote-debugging-port` |
| `orca.poll_interval_s` | `2` | CDP 轮询间隔 |
| `translator.base_url` / `model` | 空 | OpenAI 兼容翻译后端(本地 oMLX / Index-Translate / Qwen 等);空 = 不用模型,直接走下面的免登录翻译 |
| `translator.timeout_s` | `4` | 熔断:超时丢弃译文、不写缓存 |
| `translator.cache_ttl_days` | `30` | 缓存有效期(SHA-256(model+text) 为键) |
| `translator.max_concurrency` | `4` | 并发翻译上限(每个通道内按段落顺序发射) |
| `translator.fallback.*` | 空 | 可选回退后端(OpenAI 兼容);`base_url` 空 = 禁用;主后端连接异常 / 超时 / 非 200 / 校验拒绝时启用 |
| `translator.free` | `true` | 免登录公共翻译(微软 Edge / Google,不需要任何配置),作为最后一档;`false` = 关闭 |
| `translator.free_timeout_s` | `8` | 免登录通道单独计时 |
| `server.log_level` | `info` | uvicorn 日志级别 |

环境变量 `BSC_CONFIG` 指向替代配置文件;相对 `cache_path` 相对该文件目录解析。

## 使用工作流(3 步)

1. **起套件**:`./start.sh`(:18080 代理 + 9222 守护;日志 `logs/proxy.log`、`logs/daemon.log`)。
2. **Orca 桌面端**:`open -a "Orca" --args --remote-debugging-port=9222`。
   页面右下角浮现三态控制条;点开折叠的 Thinking 面板会 300ms 内补译。
   > 实测依据:Orca 为 Electron 系(`/Applications/Orca.app` v1.4.312,含 `Electron Framework.framework`),
   > `--remote-debugging-port` 是 Chromium 开关,应生效;daemon 在 9222 无响应时只轮询不报错。
3. **omp / Hermes CLI**:
   ```bash
   OPENAI_BASE_URL=http://127.0.0.1:18080 omp
   ANTHROPIC_BASE_URL=http://127.0.0.1:18080 hermes
   ```
   代码块与工具调用原速无损;英文思考与说明段落后跟出 `[译]` 中文行。

omp 另有不改 base_url 的原生路线:

```bash
.venv/bin/bsc-proxy                                      # 或 ./start.sh:翻译内核要在跑
omp -e packages/omp-bilingual/index.ts                   # 或 omp plugin link packages/omp-bilingual
```

内核地址可用 `BSC_TRANSLATE_URL` 改(默认 `http://127.0.0.1:18080/translate`)。效果(零成本演示:
假上游 + 字典翻译后端,tmux 抓屏原样上色):

![omp 扩展:正文段落与思考块下方的译文](assets/omp-bilingual/omp-tui-demo.png)

## 翻译显示行为

- **翻译后端的三档**(依次尝试,命中即止):`translator.base_url` 配的模型 → `translator.fallback` 配的回退模型 →
  免登录公共翻译(`translator.free`)。前两档留空就是零配置。
- **免登录翻译**(移植自 agy-powertools):翻译前先把代码块、行内代码、URL、路径、文件名、参数、标识符换成 `{{n}}`
  占位符,译后还原;占位符没全部还原就判定这次翻译不完整,换下一个通道重试。两个通道(微软 Edge、Google GTX)
  都不需要密钥;上次成功的通道 10 分钟内优先。
- **防劫持**:译文请求以 `<source_text>` 标签包裹原文,系统提示词写死「无感情机器翻译引擎」;
  原文内闭合标签用零宽空格中和;输出侧再校验(拒答话术、围栏包裹、标签泄漏、JSON/tool 形态、过短或无汉字)后才写缓存。
- **防污染**:仅 HTTP 200 + 非空 + 过校验(含目标文字/英文残留校验)才入缓存;超时/断流/拒答静默放行原文。
- **Orca 节点过滤**:命中 `p, li, summary, [class*="thought"], [class*="reasoning"]`;跳过
  `pre / code / textarea / input / kbd / samp / contenteditable`、≥4 连续汉字节点、<24 字符节点;嵌套取最外层。
- **三态**:`双语对照`(默认,原文下插入紫边灰卡 `.bilingual-zh`)/ `仅看译文`(隐藏原文)/ `已关闭`;
  模式存 `localStorage["bsc-mode"]`。
- **omp 扩展**:正文按空行切段(代码围栏不译),每段下跟 `> [译]` 引用块;思考块下方追加 `│ 译` 行;
  已是中文(≥4 连续汉字)或没有英文单词的段落不送翻译;流式中的最后一段等回复结束才译。

## 排障

- `curl -s http://127.0.0.1:18080/healthz` → `{"ok": true}` 即代理活。
- 译文全空:免登录通道连不上(需要能访问 `edge.microsoft.com` / `translate.googleapis.com`)、配了模型但没起
  (看 `translator.base_url`)、超时(模型档 4s 熔断,免登录档 `free_timeout_s`)、或输出被校验拒掉(看 `logs/proxy.log`)。
- Orca 无控制条:9222 没监听(`logs/daemon.log` 轮询无 target);或 Orca 不支持该启动参数。
- 缓存库:`data/translate-cache.db`(30 天 TTL,读时校验,打开与每第 100 次写时清理过期行)。
- 想让 `[译]` 不进入 CLI 对话历史:`proxy.inject_quotes: false`。
- daemon 日志出现 `Runtime.evaluate timed out`:Orca 页面卡死或停在 DevTools 断点,恢复后自动续上。
- omp 里看不到译文:扩展没加载(`omp -e packages/omp-bilingual/index.ts`),或翻译内核没起(`:18080/translate`)。

## 测试与验证

```bash
node checks/orca-mockcdp.js        # mock CDP:发现、注入表达式、心跳重注、优雅退出
node checks/orca-browser.js        # headless Chrome 真页面:注入、过滤、补扫、防抖、三态(需本机 Chrome)
.venv/bin/python checks/proxy-selfcheck.py   # mock 双协议上游:切段状态机/透传保真/围栏免疫/Anthropic 时序/缓存防污染/回退
.venv/bin/python checks/free-port.py         # 免登录翻译:遮罩/还原/should_skip 对照上游 agy-powertools 的固定期望值
checks/omp-demo.sh                           # 真实 omp 界面:扩展把真实译文画在正文/思考下方,且译文不进模型历史(需 omp、tmux;联网)
```

前四者都离线自带 mock,不需要真实模型或 Orca;`omp-demo.sh` 用隔离的 omp 配置目录(`checks/omp-demo/agent/`,不碰 `~/.omp`)+ 假上游,不消耗模型额度,但翻译走真实的免登录通道(联网)。运行产物写 `.work/`。
