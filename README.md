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
├── logs/                  # 运行日志(gitignore);./logs.sh 统一查看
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
| `proxy.inject_quotes` | `false` | `false`(默认) = 流原样透传、译文写到 `logs/translations.log`(零污染,CLI 历史不含译文);`true` = 实验开关,`[译]` 引用块注入响应流(行内阅读,但译文会进入客户端对话历史) |
| `orca.cdp_url` | `http://127.0.0.1:9222` | Orca `--remote-debugging-port` |
| `orca.poll_interval_s` | `2` | CDP 轮询间隔 |
| `translator.base_url` / `model` | 空 | OpenAI 兼容翻译后端(本地 oMLX / Index-Translate / Qwen 等);空 = 不用模型,直接走下面的免登录翻译 |
| `translator.timeout_s` | `4` | 熔断:超时丢弃译文、不写缓存 |
| `translator.cache_ttl_days` | `30` | 缓存有效期(SHA-256(model+text) 为键) |
| `translator.max_concurrency` | `4` | 并发翻译上限(每个通道内按段落顺序发射) |
| `translator.fallback.*` | 空 | 可选回退后端(OpenAI 兼容);`base_url` 空 = 禁用;主后端连接异常 / 超时 / 非 200 / 校验拒绝时启用 |
| `translator.free` | `true` | 免登录公共翻译(微软 Edge / Google,不需要任何配置),作为最后一档;`false` = 关闭 |
| `translator.free_timeout_s` | `8` | 免登录通道单独计时 |
| `log.dir` | `logs` | 日志目录(相对本文件);内核、代理、daemon 写同一目录 |
| `log.level` | `info` | `debug` / `info` / `warning` / `error`;某段没出译文时先用 `debug` 看每一档的结果 |
| `log.max_bytes` / `log.backup_count` | `2000000` / `5` | 按大小轮转:单个文件上限、保留几个旧文件 |
| `log.console` | `true` | 前台运行时同时往 stderr 打简短格式 |

环境变量 `BSC_CONFIG` 指向替代配置文件;相对 `cache_path`、`log.dir` 都相对该文件目录解析。

## 使用工作流(3 步)

1. **起套件**:`./start.sh`(:18080 代理 + 9222 守护;日志在 `logs/`,用 `./logs.sh tail` 看)。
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

omp 推荐用原生插件路线(不改 base_url,译文直接画在正文 / 思考块下方):

```bash
./start.sh                                               # 翻译内核要在跑
omp install packages/omp-bilingual                       # 标准 omp 插件:登记一次,之后直接 omp
```

临时试用不带 `-e`:`omp -e packages/omp-bilingual/index.ts`。详见 [packages/omp-bilingual/README.md](packages/omp-bilingual/README.md)。
内核地址可用 `BSC_TRANSLATE_URL` 改(默认 `http://127.0.0.1:18080/translate`)。效果(真实 omp 界面,
tmux 抓屏后按颜色码重新渲染):

![omp 扩展:正文段落与思考块下方的译文](assets/omp-bilingual/omp-tui-demo.png)

Hermes 同样有原生插件(`packages/hermes-bilingual`):每条回答结束后跟一张译文卡片。

```bash
./start.sh                                                   # 翻译内核要在跑
cp -R packages/hermes-bilingual ~/.hermes/plugins/hermes-bilingual
hermes plugins enable hermes-bilingual                       # 会列出申请的能力,确认授予
```

和 omp 的差别:译文是**回答之后的一张整卡**,不是逐段贴在每段下面;思考内容默认不翻译;只在整条回答结束后出现。
详见 [packages/hermes-bilingual/README.md](packages/hermes-bilingual/README.md)。

Codex 走 `Stop` 钩子(`packages/codex-bilingual`):整回合结束后显示 `↳ Hook · 译文`。

```bash
./start.sh                                                   # 翻译内核要在跑
mkdir -p ~/.codex/bsc-bilingual && cp packages/codex-bilingual/stop_hook.py ~/.codex/bsc-bilingual/
# 再把 packages/codex-bilingual/hooks.json 里的那一项并进 ~/.codex/hooks.json 的 hooks.Stop
# 然后在 Codex 里 /hooks 信任它(未信任的钩子不运行)
```

限制更多:只在整回合结束时触发、只译最后一条回答;思考内容拿不到(本地是加密的);`codex exec` 不显示。
详见 [packages/codex-bilingual/README.md](packages/codex-bilingual/README.md)。

三个宿主的差别一览:

| | omp | Hermes | Codex |
|---|---|---|---|
| 形态 | 原生插件 | 原生插件 | `Stop` 钩子 |
| 译文位置 | 逐段贴在正文 / 思考块下方 | 回答后一张整卡 | 回答后一个 `↳ Hook` 块 |
| 思考内容 | 译 | 默认不译 | 拿不到 |
| 触发时机 | 流式中逐段 | 整条回答后 | 整回合后 |

## 日志

所有组件写同构的 JSON 行(`ts` / `level` / `component` / `rid` / `msg` + 事件字段),按大小轮转:

| 文件 | 内容 |
| --- | --- |
| `logs/bsc.log` | Python 内核 + 代理:`translate.*`、`proxy.*` |
| `logs/daemon.log` | Orca CDP 守护进程;页面脚本的事件经心跳回传,也在这里(`page.*`) |
| `logs/translations.log` | 旁路模式下 CLI 代理的译文(纯文本,是产物不是日志) |
| `~/.omp/logs/omp.<日期>.<pid>.log` | omp 自己的日志;插件的 `bsc.*` 行在这里(走 omp 官方日志通道) |

统一入口 `./logs.sh`:

```bash
./logs.sh tail [N] [-f]   # 全部组件最近 N 行;-f 实时跟随
./logs.sh errors [N]      # 只看 warning / error
./logs.sh omp [N]         # 只看 omp 插件的 bsc.* 行
./logs.sh rid <请求ID>    # 一条翻译请求的全链路:宿主 → 内核每一档 → 结果
./logs.sh files           # 日志文件与大小
```

每条翻译请求有一个请求 ID:omp 插件的是 `omp-text-3` / `omp-think-1`,Orca 页面的是 `orca-7`,CLI 代理的是 `proxy-12`。
某段没出译文时,用它的 ID 查全链路:

```
20:31:46 INFO    [omp-text-3] omp        bsc.translate.request  kind=text chars=63
20:31:46 INFO    [omp-text-3] translator translate.start        chars=63
20:31:46 WARNING [omp-text-3] translator translate.miss         ms=8001 reason=TimeoutError
20:31:46 WARNING [omp-text-3] omp        bsc.translate.failed   ms=8012 error=Request timed out
```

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
- 某段没出译文:先 `./logs.sh errors` 看告警;再拿它的请求 ID `./logs.sh rid omp-text-3` 看全链路,
  内核那一行会写明原因(免登录通道连不上 / 模型没起 / 超时 / 输出被校验拒掉 / 通道原样返回了原文)。
  默认 `info` 级只记结果;要看每一档的尝试过程把 `log.level` 改成 `debug`。
- 译文全空:免登录通道连不上(需要能访问 `edge.microsoft.com` / `translate.googleapis.com`)、配了模型但没起
  (看 `translator.base_url`)、超时(模型档 4s 熔断,免登录档 `free_timeout_s`)。
- Orca 无控制条:9222 没监听(`./logs.sh tail` 里 daemon 一直 `poll failed`);或 Orca 不支持该启动参数。
- 缓存库:`data/translate-cache.db`(30 天 TTL,读时校验,打开与每第 100 次写时清理过期行)。
- 想让 `[译]` 不进入 CLI 对话历史:`proxy.inject_quotes: false`。
- daemon 日志出现 `Runtime.evaluate timed out`:Orca 页面卡死或停在 DevTools 断点,恢复后自动续上。
- omp 里看不到译文:`omp plugin list` 里没有 `bsc-omp-bilingual`(装:`omp install packages/omp-bilingual`),
  或翻译内核没起(`:18080/translate`);`./logs.sh omp` 看插件自己记的每条请求。

## 测试与验证

```bash
node checks/orca-mockcdp.js        # mock CDP:发现、注入表达式、心跳重注、优雅退出
node checks/orca-browser.js        # headless Chrome 真页面:注入、过滤、补扫、防抖、三态(需本机 Chrome)
.venv/bin/python checks/proxy-selfcheck.py   # mock 双协议上游:切段状态机/透传保真/围栏免疫/Anthropic 时序/缓存防污染/回退
.venv/bin/python checks/free-port.py         # 免登录翻译:遮罩/还原/should_skip 对照上游 agy-powertools 的固定期望值
checks/omp-demo.sh                           # 真实 omp 界面:扩展把真实译文画在正文/思考下方,且译文不进模型历史(需 omp、tmux;联网)
checks/hermes-demo.sh                        # 真实 Hermes TUI:回答后出现译文卡片(需 hermes、tmux;联网;首次在沙箱复制运行时约 1.4G)
checks/codex-demo.sh                         # 真实 Codex TUI:回答后出现「↳ Hook · 译文」,且译文不进模型历史与会话记录(需 codex、tmux;联网)
```

前四者都离线自带 mock,不需要真实模型或 Orca;`omp-demo.sh` / `hermes-demo.sh` / `codex-demo.sh` 用隔离的配置目录(不碰 `~/.omp`、`~/.hermes`、`~/.codex`)+ 假上游,不消耗模型额度,但翻译走真实的免登录通道(联网)。运行产物写 `.work/`。
