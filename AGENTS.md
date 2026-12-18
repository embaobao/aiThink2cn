# Repository Guidelines

## Project Overview

Bilingual-Sidecar(aiThink2cn):零侵入中英双语外挂套件,monorepo 维护。两个独立可运行模块共享同一翻译内核:

- `packages/cli-sidecar-proxy`(bsc-proxy):omp / Hermes CLI 的 :18080 透明 SSE 旁路代理,OpenAI(`/v1/chat/completions`)+ Anthropic(`/v1/messages`)双协议;上游流原样透传,围栏外段落异步送翻译,译文旁路显示或按开关回注流。
- `packages/orca-injector`:macOS Orca 桌面端;daemon 轮询 CDP :9222 发现 page target 并 WebSocket 注入 `inject.js`(DOM 旁路 + 三态悬浮条)。
- `packages/translator-core`(bsc-translator):唯一翻译内核 —— `<source_text>` XML 防劫持提示词、输出侧守卫、SHA-256(model+text) 30 天 SQLite 缓存、4s 熔断,外加免登录公共翻译(`free.py`,移植自 WhiteBr1ck/agy-powertools,MIT)作为最后一档,零配置可用;经代理 `POST /translate` 对 Node 侧暴露。
- `packages/omp-bilingual`:omp 原生扩展(可行性验证)——不改 base_url,用 omp 的纯显示渲染器在正文/思考块下方显示译文;是否替换代理路线待定。

零污染原则:不改发往上游的 Prompt/参数/工具定义;CLI 默认 `inject_quotes: false`(译文只打代理 stdout,不进客户端历史)。设计核实与优化提案见 `docs/reviews/2026-12-18-bilingual-sidecar-架构核实.md`、`docs/proposals/2026-12-18-bilingual-sidecar-优化提案.md`。

## Architecture & Data Flow

```mermaid
flowchart LR
  U[omp / Hermes] --> P[bsc-proxy :18080]
  P -->|SSE 透传| UP[上游网关]
  P -->|段落翻译| K[bsc-translator]
  K --> C[(SQLite 30d)]
  D[daemon.js] -->|CDP ws :9222| O[Orca 页面]
  O -->|inject.js POST /translate| P
  X[omp-bilingual 扩展] -->|POST /translate| P
```

- 四端各自的形态(摸底结论,依据各家官方文档与源码;都已端到端验证):**omp** 原生插件——有官方的消息渲染接口(`registerAssistantTextRenderer` / `registerAssistantThinkingRenderer`),译文内联在正文 / 思考下方;**Hermes** 原生插件——`post_card` 显示成回答后的一张整卡;**Codex** `Stop` 钩子——`systemMessage` 显示成 `↳ Hook · 译文`(仅整回合结束时);**Orca** 的插件系统没有消息级 UI 落点(贡献点只有面板 / 编辑器 / 状态栏 / 命令 / 动作前后钩子,宿主 API 不暴露助手消息),所以 Orca 端保留 CDP 注入,这是唯一能把译文画在消息旁的途径。
- 日志:所有组件写同构 JSON 行(`ts` / `level` / `component` / `rid` / `msg` + 事件字段),每条翻译请求一个请求 ID 贯穿宿主与内核(`omp-text-3` / `orca-7` / `proxy-12`),`./logs.sh rid <id>` 查全链路。
- CLI 流:`_Stream` 基类切段(围栏状态机 + tool_calls/tool_use 免疫)→ `Semaphore(4)` 并发翻译 → `asyncio.Event` 链保证每个通道内按段落顺序发射(通道间不保证);Anthropic 在 `content_block_stop`/`message_delta`/`message_stop` 前 hold 待译段落,保证 `message_stop` 最后,thinking 块的 `signature_delta` 也先等译文(它必须是该块最后一个 delta)。非流式响应纯透传。
- Orca 流:daemon 心跳(~5s `Runtime.evaluate` 读 `window.__BSC__.v`)检测页面重载重注;`fs.watchFile` 热重载 inject.js/config.yaml;inject.js 内 MutationObserver + click/toggle 300ms 补扫、1000ms 流式防抖、模式存 `localStorage["bsc-mode"]`。
- omp 扩展流:`registerAssistantTextRenderer`(返回要画的 markdown;受 `extensionRenderers.assistantText` 控制,扩展在用户未显式配置时用 `lookup(...).override` 在内存打开)与 `registerAssistantThinkingRenderer`(返回 rows 对象);译文缓存 `done` / 在途 `jobs` 两个 Map,译出后 `ctx.ui.rerenderMessage` / `requestRender()` 重画。

## Key Directories

- `packages/cli-sidecar-proxy/src/bsc_proxy/server.py` — FastAPI 双协议透传 + `/translate` + `/healthz`;`main()` 为 console script `bsc-proxy` 入口。
- `packages/translator-core/src/bsc_translator/translator.py` — 内核:`load_config` / `wrap_source` / `guard` / `cache_key` / `Cache` / `Translator`;`__init__.py` 再导出。
- `packages/translator-core/src/bsc_translator/logging_jsonl.py` — 统一日志:`setup(cfg, config_path)` 装配根 logger `bsc`(JSON 行文件 + stderr 简短格式 + 轮转),`get_logger(component)`、`open_sink(dir, name)`。
- `packages/orca-injector/daemon.js` + `inject.js` — CDP 守护与页面脚本(CommonJS / 浏览器 IIFE)。
- `packages/omp-bilingual/` — omp 插件(`index.ts` 单文件 TS,零 npm 依赖;`package.json` 的 `pi.extensions` 是 omp 认的入口字段,`omp install packages/omp-bilingual` 以 link 形态登记);`README.md` 是它自己的安装 / 配置 / 日志说明。
- `packages/hermes-bilingual/` — Hermes 插件(`plugin.yaml` + `__init__.py` 的 `register(ctx)` + `README.md`);零依赖,只用标准库。
- `packages/codex-bilingual/` — Codex `Stop` 钩子(`stop_hook.py` + 登记样例 `hooks.json` + `README.md`);零依赖,只用标准库。
- `checks/` — 可重复自检,自带 mock(无需真实模型或 Orca)。
- `logs.sh` + `scripts/logs.py` — 日志统一入口(`tail` / `errors` / `omp` / `rid` / `files`);shell 里不内嵌 Python(引号规则易错),`logs.sh` 只做分发。
- `docs/proposals/`、`docs/reviews/` — 提案与核实报告;`config.yaml` 根级统一配置;`logs/`、`data/` 运行产物(gitignore)。

## Development Commands

```bash
uv sync                          # 根 .venv;uv workspace 成员可编辑安装(勿用 pip)
npm install                      # 根 node_modules(npm workspaces:orca-injector + omp-bilingual)
./start.sh                       # 一键:代理 + daemon;首跑自举依赖;Ctrl+C 优雅退出;日志 logs/
.venv/bin/bsc-proxy              # 单起代理(或 .venv/bin/python -m bsc_proxy.server)
node packages/orca-injector/daemon.js
node checks/orca-mockcdp.js      # mock CDP 自检
node checks/orca-browser.js      # headless Chrome 真页面自检(需本机 Chrome)
.venv/bin/python checks/proxy-selfcheck.py   # mock 双协议上游集成自检
checks/omp-demo.sh                           # 真实 omp TUI + 真实翻译的端到端检查(联网,不花模型额度)
checks/hermes-demo.sh                        # 真实 Hermes TUI 的端到端检查(联网;首次在 .work 的沙箱里复制运行时,约 1.4G)
checks/codex-demo.sh                         # 真实 Codex TUI 的端到端检查(联网;隔离的 CODEX_HOME)
./logs.sh tail | errors | omp | rid <id>     # 日志统一入口
omp install packages/omp-bilingual           # 标准安装 omp 插件(写 ~/.omp/plugins/,用户级变更,需用户同意或由用户执行)
cp -R packages/hermes-bilingual ~/.hermes/plugins/ && hermes plugins enable hermes-bilingual   # 装 Hermes 插件(写 ~/.hermes,需用户执行;能力必须交互式授予)
# Codex 钩子:把 packages/codex-bilingual/hooks.json 的那一项并进 ~/.codex/hooks.json,再在 Codex 里 /hooks 信任(用户动作)
```

配置:`config.yaml`(根);`BSC_CONFIG` 环境变量覆盖路径;相对 `cache_path`、`log.dir` 相对该配置文件目录解析。

## Code Conventions & Common Patterns

- Python:`src/` layout + hatchling;包名 `bsc_proxy` / `bsc_translator`;`httpx.AsyncClient` 模块级单连接池 `HTTP`;配置走 `load_config()`(DEFAULTS 浅合并,`fallback` 唯一二级子树特殊合并);异步优先,`asyncio.Event` 链保序。
- 守卫模式:翻译输出一律过 `guard()`(拒答话术 / `source_text` 泄漏 / `{[`/JSON 形态 / ``` 包裹剥壳 / <2 字符或无汉字)→ `None` 即静默放行且不写缓存;新增校验只改 `guard`。
- 拒答判定:`_REFUSALS` 开头一律拒;`_PREAMBLE`(`好的` / `以下是` / `下面是`)开头仅当首行提到「译」才拒,免得误杀「以下是修复方案。」这类正常译文。
- 后端候选链(`Translator._translate`):`base_url` 配的模型 → `fallback` 配的回退模型 → 免登录翻译(`free`)。模型档连接异常(`httpx.HTTPError`)/ 非 200 / 守卫拒绝都试下一档,合计受 `timeout_s` 熔断;免登录档单独 `free_timeout_s`,不走 `guard()`(机翻没有拒答),完整性靠占位符审计。`base_url` 为空 = 不配模型,直接走后面几档。
- 免登录翻译(`free.py`):遮罩(围栏代码、行内代码、URL、路径、文件名、参数、标识符 → `{{n}}`)→ 通道轮询(微软 Edge、Google GTX,都不要密钥;上次成功的 10 分钟内优先)→ 占位符审计 → 还原。只收免密钥通道;上游的 Google HTML 通道内嵌了作者的第三方 API 密钥,不移植。改遮罩正则要对照上游 `lib/translator.mjs`,上游 `tests/ai-assist.test.mjs:1289-1424` 是验收基准。
- 请求/响应头都走 raw 逐条转发(同名重复头如 `anthropic-beta` / `Set-Cookie` 不折叠);响应头只做剔除(`_DROP_RESP_HEADERS`:hop-by-hop + `content-encoding` + `date`/`server`,键统一小写),不自造 `Connection`;请求头仅在配了 `upstream_api_key` 时替换 `authorization`。
- 切段状态机在 `_Channel.feed`:≥3 个反引号开围栏并记下长度,≥ 该长度的串才关围栏(4 反引号围栏里的 3 反引号只是内容),开围栏前的文字先成段、关围栏丢弃代码;`flush()` 在围栏内不提交并复位状态。
- 流收尾(`_Stream.run`):注入模式由 `seal(hold=True)` 等完在途译文再放行结束事件;旁路模式不取消在途任务——尾段译文在流结束后才到,要让它跑完写进 `logs/translations.log`。
- 日志:一律 `log.info("事件名", extra={"rid": rid, ...})`,消息是稳定的事件名(`translate.start` / `translate.ok` / `translate.miss` / `translate.tier` / `proxy.start` / `page.translate.ok`),细节放结构化字段,不拼进消息字符串。`rid` 由宿主生成并随 `/translate` 的 `rid` 字段传入内核;宿主没带时代理生成 `proxy-<n>`。内核默认 `info` 级只记 `start` / `ok` / `miss`,每一档的尝试细节是 `debug`。译文是产物不是日志:旁路译文走 `open_sink`,绝不进日志流。
- omp 插件的日志走 omp 官方通道 `pi.logger`(不自己写文件):消息带 `bsc.` 前缀,落在 `~/.omp/logs/omp.<日期>.<pid>.log`,omp 自动补 `sessionId`。页面脚本(`inject.js`)没有文件系统:事件推进 `window.__BSC_LOG__` 队列,daemon 在心跳的 `Runtime.evaluate` 里取走落盘。
- `omp install` 的登记位置固定在 `~/.omp/plugins/`(锁文件 `omp-plugins.lock.json` + `node_modules/` 下的符号链接),**`PI_CODING_AGENT_DIR` 隔离不了它**——那只影响会话与配置目录。所以任何"安装后生效"的验证都要么由用户执行,要么先 dry-run。
- Hermes 插件:`on_stream_end` 是 observer 钩子,在 Hermes 捕获的上下文里派发(队列项带 `contextvars.Context`),回调里 `bound_session_key()` 有值;但自己起的翻译线程不继承它,所以必须在回调里先读出会话键,再 `post_card(..., session_key=键)`。不传就报 `no_conversation`。卡片 text 上限 2000。能力(`conversation.cards`)清单里只是声明,必须用户在交互式终端授予(非交互一律 fail closed)。
- **`HERMES_HOME` 隔离不了 gateway 控制**:它隔离插件 / 配置 / 会话,但 `hermes gateway stop/restart` 看到的是用户真实的 gateway。沙箱 TUI 起的 gateway 要按它特有的命令行形态(`gateway run --quiet --idle-exit`)找进程清理,绝不跑 `hermes gateway stop`。
- Codex `Stop` 钩子(`packages/codex-bilingual/stop_hook.py`):退出 0 时 stdout **必须是 JSON**(纯文本非法),只输出 `{"systemMessage": …}` 或 `{}`;**绝不返回 `decision: "block"`**(会让 Codex 继续跑并把 `reason` 当新提示);同步执行,靠 `BSC_HOOK_TOTAL_TIMEOUT_S` 控总时长;stderr 默认静默(非空会被 TUI 当钩子错误显示)。钩子未信任不运行;沙箱验证用 `codex --dangerously-bypass-hook-trust`(只作用于该次沙箱进程)。Codex 0.177+ 只讲 Responses API(`wire_api = "responses"`),假上游见 `checks/codex-demo/fake-responses.py`。
- 缓存键:`sha256(model + "\x00" + text.strip())`;TTL 读时校验,开库与每第 100 次写时 prune。
- JS:daemon CommonJS(`ws` + `js-yaml`,无其他依赖);inject.js 浏览器 IIFE、`window.__BSC__` 幂等守卫;常量(防抖 1000ms、补扫 300ms、汉字阈值 4、最短长度 24)集中在文件头。
- daemon 的单次 CDP 调用有 5s 超时(`SEND_TIMEOUT_MS`),失败/超时都清 `pending`;热重载去抖累积窗口内所有变更原因,`inject.js` 与 `config.yaml` 同时改也会重注入。
- omp 扩展由 omp 内置的 Bun 运行:扫描加载只认 `.ts` / `.js`,不用 JSX,显示内容用 rows 对象;Bun 的正则不支持 `East_Asian_Width`,宽字符按码位区间做数值比较(别手抄 `\u` 转义);后台定时器只用 `ctx.setTimeout`(裸定时器抛错会拖垮整个会话)。
- 注释与文档用中文,标识符/命令/路径英文;非显然的"为什么"才注释。

## Important Files

- `config.yaml` — 各组件共享契约:`proxy.*`(port/upstream_url/inject_quotes)、`orca.*`(cdp_url/poll_interval_s)、`translator.*`(base_url/model/timeout_s/cache_ttl_days/cache_path/max_concurrency/fallback/free/free_timeout_s;默认零配置:`base_url` 空、`free: true`)、`log.*`(dir/level/max_bytes/backup_count/console)。代码里的 `DEFAULTS` 必须与它一致。
- `start.sh` — 首跑自举 + `/healthz` 就绪等待 + 9222 端口探测(提案 #7)+ trap 优雅退出;不重定向日志文件(各组件自己写),只吞 stderr。
- `pyproject.toml`(uv workspace 根,虚拟)、`package.json`(npm workspaces 根)。
- `checks/config.yaml`、`checks/config-browser.yaml` — 自检用替代配置(mock 上游端口等)。

## Runtime/Tooling Preferences

- Python ≥3.10,包管理只用 `uv`(workspace 可编辑安装);`requirements.txt` 仅作 pip 回退镜像,改依赖时与 `pyproject.toml` 同步。
- Node ≥18(全局 fetch);npm workspaces;orca-injector 依赖仅 `ws` + `js-yaml`;omp-bilingual 零依赖。omp 扩展 API 以本机 omp 19.8 为准。
- 代理端口 18080、CDP 9222(检查脚本另用 9333/18081 避开)。

## Testing & QA

- 无 pytest;自检即测试:`checks/orca-mockcdp.js`(daemon)、`checks/orca-browser.js`(inject.js 真浏览器)、`checks/proxy-selfcheck.py`(透传保真/围栏免疫/Anthropic 时序/缓存防污染)、`checks/free-port.py`(免登录翻译的遮罩/还原/should_skip,对照 `checks/fixtures/upstream-mask-expected.json`)。全部离线自带 mock,断言用 `assert`。
- 验收标准见提案"验收标准"节:三态控制条、300ms 补扫、1000ms 防抖、30 天缓存秒出、上游响应逐字节一致、CLI 历史零 `[译]`。
- 改动透传/切段逻辑后必须重跑 proxy-selfcheck;改 inject.js 后重跑 orca-browser.js。
- `checks/` 下的自检必须离线:配置里写 `free: false`(免登录档会打外网),`checks/orca-browser.js` 默认用自带假译文;要验真实翻译,设 `BSC_TRANSLATE_URL` 让它转发到真内核(第 D 步会换成真实译文断言)。
- 任何拉起 Chrome 的脚本都必须在收尾清掉它带起来的 crashpad / `GoogleUpdater`:它们不随 Chrome 退出(`--disable-crash-reporter`、`SIGTERM`、杀进程组都拦不住),会被 launchd 托管成孤儿,每次泄漏约 5 个进程。做法照 `checks/orca-browser.js`:运行前记下这些进程的 PID,结束后只结束新出现的(差集),这样不会碰到用户自己 Chrome 的同类进程。不要用 `Chrome --help` 探开关——它不会退出,会直接起一个完整实例。
- 改 `free.py` 后跑 `AGY_POWERTOOLS_DIR=<上游克隆> .venv/bin/python checks/free-port.py`:用 node 实时跑上游函数做对照,并刷新 `checks/fixtures/upstream-mask-expected.json`;没上游时用固定期望值。`BSC_LIVE=1` 才打真实免登录通道。`checks/astcheck.py <file>` 查未定义全局名与占位标记(写长文件后必跑)。
- omp 扩展由 `checks/omp-demo.sh` 端到端验证:真实 omp TUI(`checks/omp-demo/agent/` 隔离配置目录,不碰 `~/.omp`)+ 假上游出英文 + 真实内核(默认免登录,联网),tmux 抓屏后断言译文出现、代码块原样、发给模型的历史里无译文。改 `packages/omp-bilingual/index.ts` 后必须重跑。断言里的行前缀以扩展源码为准(正文 `▏ [译]`、思考 `│ 译`),改格式时一起改。
- Hermes 插件由 `checks/hermes-demo.sh` 端到端验证(真实 TUI + 假上游 + 真实内核)。断言只读**本次运行新增**的日志行(沙箱 home 的 `agent.log` 跨运行累积,读全量会被上一轮的成功骗过);`cleanup` 里要清沙箱 gateway,否则下一次因「已有 gateway」拒绝启动。假上游与 `omp-demo.sh` 共用 `checks/omp-demo/fake-upstream.py`,用 `BSC_FAKE_UPSTREAM_PORT` / `BSC_REQUESTS_LOG` 错开。
- Codex 钩子由 `checks/codex-demo.sh` 端到端验证(真实 TUI + 假 Responses API + 真实内核;断言在 `checks/codex-demo/assert.py`)。除译文上屏外,还断言译文**不在发给模型的历史里、不在落盘会话记录的任何一行、不在 `response_item` 里**。
- 写检查脚本的教训:`set -euo pipefail` 下,`X=$(find <可能不存在的目录> … | wc -l)` 这种赋值会在全新环境里直接退出,且**没有任何输出**(pipefail 把 find 的非零退出带进整条管道;而 `cmd | grep -q … && {}` 在 `&&` 列表里是被豁免的,实测不会退出)。脚本静默退出时先用 `bash -x` 看轨迹,别凭印象猜是哪一行;可能不存在的路径先判存在。断言一律写成 Python 文件,不在 shell 里内嵌。