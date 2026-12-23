# Repository Guidelines

## Project Overview

tcn(仓库名 `aiThink2cn`,MIT,第三方归属见 `NOTICE`):零侵入的中英双语外挂套件,把 AI 回答里的英文正文 / 思考 / 代码说明翻译成中文,显示在**宿主自己的界面里**。monorepo,**微内核 + 可插拔适配器**架构:一个翻译网关(内核)是所有适配器的唯一入口,适配器只向网关要配置、调翻译接口。

- 翻译网关 `crates/tcn-gateway`(Rust,二进制 `tcn-gateway`,默认 `:18080`):`POST /translate`、`POST /translate/batch`、`GET /config`(下发策略 / 显示 / 快速跳转 / 页面注入配置,带版本号与 ETag,`If-None-Match` 未变则 304)、`PATCH /config`(管理界面改配置,逐行改写文件保留注释)、`GET /healthz`、`GET /status`、`GET /plugins` + `PATCH /plugins/{name}`(启停)、`GET /records`、`GET /records/search?q=`(在译过的原文 / 译文里检索)、`GET /records/text/{key}`。管理界面挂在 `/ui`,静态资源用 `include_str!` 编进二进制,五个视图 overview / translate / records / plugins / settings。配置文件是根目录 `config.json5`(JSON5),没有就用内置默认值。
- 适配器(八个宿主、六个包,都只认网关,不读配置文件;包名一律 `tcn-` + 目录名):`packages/omp-bilingual`(omp 原生插件,译文内联在正文 / 思考下方;**同一份代码也是 pi 插件**,`pi install ./packages/omp-bilingual`,pi 里没有流式渲染器、Markdown transformer 又按(文本,宽度)缓存,所以每条消息结束后批量译、`pi.appendEntry` 挂一张只进界面的译文卡;清单在 `plugins/pi/`)、`packages/hermes-bilingual`(Hermes Agent 原生插件,回答后一张译文卡)、`packages/codex-bilingual`(Codex `Stop` 钩子,`↳ Hook · 译文`)、`packages/claude-bilingual`(Claude Code 官方插件,`Stop` 钩子把纯文本写 stdout;插件名不能带 `claude-` 等宿主保留前缀)、`packages/dsh-bilingual`(DeepSeek Harness 的 Web 插件,浏览器内运行,**无需构建**)、`packages/orca-injector`(CDP 注入,同时服务 macOS Orca 与 WorkBuddy:daemon 按网关下发的 `inject.hosts[]` 逐个端点轮询,`url_match` 认领页面)。

零污染原则:不改发往模型的 Prompt / 参数 / 工具定义;译文只进界面,不进对话历史。端到端检查专门断言「译文不在发给模型的历史里」。

## Architecture & Data Flow

```mermaid
flowchart LR
  C[(config.json5)] -->|启动时读| G
  subgraph GW["tcn-gateway :18080"]
    G["/config 下发 policy · display · links · inject"]
    T["/translate /translate/batch"]
    K["router: 策略 → 去重 → 缓存 → 引擎链 → 记录"]
    T --> K
  end
  O[omp 插件] -->|每回合 GET /config 304| G
  O -->|逐段| T
  H[Hermes 插件] -->|回答结束 batch| T
  X[Codex Stop 钩子] -->|每回合新进程| T
  L[Claude Code 插件] -->|每回合新进程| T
  DS[dsh Web 插件] -->|index 注入表带网关地址| T
  D[daemon.js] -->|心跳带 ETag| G
  D -->|CDP 注入 __BSCFG__ + inject.js| P[Orca / WorkBuddy 页面]
  P --> T
  U[浏览器 /ui] -->|GET · PATCH config / status / plugins / records| GW
```

- **配置契约**:所有「什么该译、怎么显示、哪些链接可跳转」只在 `config.json5` 定义一次,由网关经 `/config` 下发(四个插件契约块 `policy` / `display` / `links` / `inject`,加给管理界面用的 `config` / `registry` / `version`;`version` 是配置内容哈希)。适配器启动(或每回合 / 每次心跳)拉一次,带 `If-None-Match`,版本没变就是 304。适配器做不到的项(如 Codex 钩子没有样式可言)**静默忽略**,不报错。网关不在时适配器用内置的保守默认值继续工作(网关侧判定才是权威)。
- **配置段**(`config.rs`):`gateway`(host / port)、`display`(`mode` bilingual / zh_only / off、`style` card / inline / compact、`translate_code`、`translate_thinking`、`max_chars`、`dsh_form` card / button / both / off 只对 dsh 生效)、`policy`(该不该译:`min_chars` 只拦碎片、`min_words` 判是不是英文句子、`han_run` 已是中文、`word_run` 长单词、`element_min_chars` 仅页面注入的 DOM 元素级、`request_timeout_s` 只捎带给适配器、`max_chars` 单段上限超了回 413)、`links`(`enabled` + `providers`,即可插拔的跳转扩展)、`inject`(页面注入 daemon 的宿主清单 / 轮询间隔 / 日志)、`scheduler`、`translator`、`records`。
- **生效时机**:网关启动时读配置;经管理界面 `PATCH /config` 改的立即生效(写回文件,改了 `translator.*` 才重建引擎,只改策略 / 显示不碰它);手改 `config.json5` 要重启网关。页面注入 daemon 不读配置文件,网关配置版本变了就在下一次心跳重注入页面。
- **回答结束型适配器**(Hermes / Codex / Claude / dsh)一次把整篇的段落经 `/translate/batch` 并发送出;**流式型**(omp)逐段经 `/translate` 送,最后一段等流结束。
- **请求 ID**:`rid` 由宿主生成并随请求传入网关,贯穿宿主日志、网关记录与管理界面;宿主没带时网关生成 `gw-<n>`。请求里的 `plugin` 字段可选,不给就从 `rid` 前缀推断(`omp-text-3`、`hermes-text-1.2`),只认已知的插件名。
- **路由流水线**(`router.rs`):插件归属(没带 `plugin` 就从 `rid` 前缀推断)→ 限长 → 策略 → 缓存 → 去重(single-flight)→ 背压 → 引擎链 → 记录。最坏结果是「这一段没译文」,不是进程崩、不是宿主卡住。

## Key Directories

- `crates/tcn-gateway/src/` — `main.rs`(二进制入口:`--check` / `--write-defaults` / `mcp` / 起服务)、`http.rs`(全部端点 + 管理界面静态资源)、`config.rs`(JSON5 配置、默认值 `defaults()`、校验 `validate()`)、`registry.rs`(配置项注册表:管理界面按它生成设置页,`--write-defaults` 按它写注释)、`policy.rs`(该不该译的判定,只在网关定义一次)、`mask.rs`(遮罩 / 还原 / 完整性审计)、`guard.rs`(模型输出的守卫)、`cache.rs`(SQLite 缓存,键含 `PIPELINE_VERSION`)、`router.rs`(路由、去重、背压、引擎链调度)、`engine/{mod,free,openai}.rs`(引擎链:自有模型 → 回退模型 → 免登录公共翻译)、`manifest.rs`(插件清单 `tcn-plugin.json5`:name / version / host / engine 版本范围 / protocol / translate 模式)、`plugins.rs`(扫描插件目录,状态 ready / incompatible / invalid / disabled)、`records.rs`(JSONL 记录)、`semver.rs`。纯函数模块(policy / mask / guard / semver / cache_key)不做 I/O。
- `crates/tcn-gateway/tests/` — 集成测试(`cargo test --workspace` 跑):协议契约、配置、注册表、遮罩黄金样例、路由、引擎链(假上游)、管理端点、插件登记;`tests/mcp.rs` 用 SDK 的 stdio client 真连 `tcn-gateway mcp`。
- `crates/tcn-gateway/ui/` — 管理界面 `index.html` / `ui.css` / `ui.js` / `nav.js`,外壳与动效移植自 yetone/magpie,规格见 `docs/ui-spec-magpie.md`。
- `plugins/` — 出厂插件的七份清单(`omp` / `codex` / `claude` / `hermes` / `dsh` / `orca` / `workbuddy`,各一个目录、一份 `tcn-plugin.json5`)。网关默认就读这个目录,所以干净检出下插件页就是七条线路;`plugins.state.json` 是网关写的启停状态(不入库)。目录名 = 清单 `name` = 适配器发出请求的 `rid` 前缀,三者必须一致;改了适配器版本要同步清单(`tests/builtin_plugins.rs` 守着)。**升网关的 minor 要先放宽七份清单的 `engine` 范围**:它们都是 `^0.2`,0.x 阶段的 `^` 锁 minor,网关到 0.3.0 时用户已装的清单(种子逻辑「已有的不动」)全变 incompatible、七条线路一起断——所以 2026-12-23 加 MCP 也只发 0.2.2。
- `packages/hermes-bilingual/_bsc_kit.py` = `packages/codex-bilingual/_bsc_kit.py` = `packages/claude-bilingual/_bsc_kit.py` — 回答结束型适配器**共用工具**(纯标准库:`fetch_config` / `split_paras` / `needs_translation` / `wants` / `translate_batch` / `clip`)。三个宿主都直接加载目录,所以各自带一份**逐字节相同**的拷贝;`checks/kit-sync.py` 挡漂移。**改了一份必须 cp 到另外两份**。网关请求用空 `ProxyHandler` 的 opener(不走代理:shell 设了 `http_proxy` 而没把 `127.0.0.1` 写进 `no_proxy` 时,译文会静默消失)。部署时两个文件要一起拷(`stop_hook.py` `import` 同目录的 `_bsc_kit`):少一个文件时钩子被自己的兜底静默接住,表现为「没有译文」而不是报错——`checks/codex-demo.sh` 有部署完整性守卫。
- `packages/omp-bilingual/index.ts` — omp **和 pi** 共用的插件(单文件 TS;包名 `tcn-omp-bilingual`;`package.json` 的 `pi.extensions` 是两个宿主认的入口字段)。按宿主能力分支:有 `registerAssistantTextRenderer` 的是 omp(译文内联,边流边译;omp 独有的设置闸门 `config/registry` 只能**动态 import**,静态 import 会让 pi 加载失败),否则是 pi(每条助手消息结束后 `POST /translate/batch`,`pi.appendEntry` 挂一张只进界面的译文卡)。**pi 的 `message_end` 处理器必须立刻返回**:它在助手消息落盘之前派发,在里面 `await` 翻译会让回答落盘等几秒、卡片排到回答前面(条目父节点成了用户消息)。pi 里不走 Markdown transformer:它按(文本,宽度)缓存,流式结束后才回来的最后一段永远等不到重画。链接 provider 表 `LINK_PROVIDERS` 在这里,新增一种跳转 = 往表里加一项 + 在 `links.providers` 里列出。
- `packages/orca-injector/daemon.js` + `inject.js` — CDP 守护与页面脚本(Orca + WorkBuddy)。daemon 把网关下发的配置经 `window.__BSCFG__`(含 `host`)塞进页面,心跳时带 ETag 问网关「配置变了没」,变了就重注入;`inject.js` 改了保存后自动重注入。WorkBuddy 的选择器只对照应用包里的类名验证过,未在真实运行的 WorkBuddy 上核实。
- `scripts/install.py` — 安装向导(默认 dry-run,`--yes` 才写用户目录,`--uninstall` 卸载;改已有文件前备份 `.bsc-bak`;只增不删)。
- `apps/tcn-app/main.swift` + `scripts/build_app.py` — macOS 菜单栏应用 `tcn.app`(Swift/AppKit 单文件壳:状态栏项、WKWebView 窗口装 `/ui`、网关与 daemon 作为子进程、`SMAppService` 登录项);`build_app.py` 组装 `dist/tcn.app` + DMG,数据目录 `~/Library/Application Support/tcn/`(`TCN_CONFIG` 指向别处时是它的父目录)。**生命周期镜像 magpie**:手动打开出窗口、登录项启动只出图标。`checks/tcn-app.py` 是它的检查(只在 macOS 跑,CI 上 SKIP) **首次启动没有 `config.json5` 时先跑 `--write-defaults` 生成**:`PATCH /config` 是逐行改写文件,文件不存在一律 400 `config file not found`,设置页整个存不了(v0.2.0 / v0.2.1 都有这个 bug)。
- `crates/tcn-gateway/src/scripts.rs` — 网关脚本:配置目录 `middleware/*.middleware.js` 一个文件一个脚本,QuickJS(`rquickjs`,**不要开 `macro` feature,本机编不过**)沙箱,译前 / 译后钩子,**fail open**,1 秒热加载;`client_of` 把 `User-Agent` 归到 HTTP 库(「脚本请求」)。限制必须在进 `ctx.with` 之前设(运行时锁在里面被持有,再调 `rt.set_*` 会死锁);一次钩子调用前后都要清中断标志(看门狗晚一步拉起的标志会污染下一次调用)。
- `crates/tcn-gateway/src/mcp.rs` — MCP 服务器,两种传输同一套 9 个工具:**Streamable HTTP `POST /mcp`**(挂在网关进程里,客户端只要一个地址)+ stdio 子命令 `tcn-gateway mcp`。**只是 HTTP 的薄封装,管理逻辑不加在 MCP 层**;配置键校验用编进二进制的 `registry::entries()`。性能:共用一个带 keep-alive 的 `reqwest::Client`(无会话模式每个请求新建工具实例)、回环 `no_proxy()`、`with_json_response(true)`。安全:`with_allowed_origins` 只认本机源(默认空 = 不校验!),`Host` 默认只认回环。工具参数:可选的 `bool` 要 `#[serde(default)]`(`#[schemars(default)]` 只管 schema);`tcn_translate` **不带 `plugin`**(带了就不再按 `User-Agent` 归到 `tcn-mcp`)。三个 rmcp 的坑:`ServerHandler` 的 impl 上必须加 `#[tool_handler]`,否则 `list_tools` 返回空;`tool_router` 字段要 `#[allow(dead_code)]`;`StreamableHttpServerConfig` 是 `non_exhaustive`,只能 `Default` + `with_*()`。stdout 是协议通道,stdio 形态的日志只能去 stderr。
- 管理端点里给设置页用的三样(`http.rs`):`GET /engines/discover` 探测本机 Ollama / magpie 并列模型(`LOCAL_GATEWAYS`);`GET /engines/models?url=` 列一个 base_url 的模型——**只认回环地址,密钥只在 url 和某一档配置的 `base_url` 完全一致时才带**;`PATCH /app` 改登录项——靠数据目录里的 `app.json`(app 写,`gatewayPid` 等于本进程才算受管)和 `app.request`(网关写,app 在心跳里应用)两个文件,不开端口。
- `checks/` — 可重复自检(见 Testing);`checks/lib.sh` 是端到端检查共用的网关起停(**`start_gateway` 的返回值别接管道**:它在当前 shell 设 trap,放进管道就成了子壳,网关随子壳一起被收走);`checks/tcn-app.py` 是 macOS 应用的检查,别的 `tcn.app` 开着时明确拒绝运行(app 单实例,还占着 18080);`checks/pi-demo.sh` 是 pi 插件的端到端(网关 18090、假上游 19097,断言在 `checks/pi-demo/assert.py`)。
- `docs/` — `install.md`(安装、更新、卸载、常见问题;读者是用户,不写实现细节)、`release.md`(发布流程:版本号、打包、tag、发布后验证)、`core-architecture.md`(协议与模块划分)、`architecture-runtime.md`、`quality-verification.md`、`ui-spec-magpie.md`;`docs/proposals/` 是待确认的开发提案(状态写在文首,落地后归档到 `proposals/done/`)。
- `skills/tcn/SKILL.md` — 交给 agent 的交付文件:安装、配置、验证、排查。它引用的命令、工具名、宿主名必须与仓库一致;改了 `scripts/install.py` 的宿主名或 `mcp.rs` 的工具名要同步改它。
- `README.md` / `README.en.md` — 面向来访者的门面,两个版本结构对称:是什么、三步上手、宿主表、MCP、文档索引。**细节不进 README**,放进 `docs/`;工作原理、端点、目录结构这类内容在 `docs/` 和本文件里都有原处。
- 运行产物(gitignore):`config.json5`、`records/`(记录 JSONL)、`data/`(缓存库 `translate-cache.db`)、`logs/`(daemon 日志)、`target/`、`.work/`。

## Development Commands

```bash
cargo build --release -p tcn-gateway   # → target/release/tcn-gateway(start.sh 首跑会自动构建)
./target/release/tcn-gateway mcp        # MCP 服务器(stdio):把管理 API 包成 9 个工具给 agent 用;挂进 omp 用 o2ctl mcp mount tcn -- <这个命令>
npm install                            # 根 node_modules(npm workspaces:orca-injector、omp-bilingual;daemon 要用 ws)
./start.sh                             # 网关 :18080 + 页面注入 daemon;Ctrl+C 优雅退出
./target/release/tcn-gateway           # 单起网关(TCN_CONFIG=<路径> 指定配置文件,默认 ./config.json5)
./target/release/tcn-gateway --check   # 只校验配置,不起服务
./target/release/tcn-gateway --write-defaults config.json5   # 生成带注释的完整默认配置(不覆盖已有文件)
http://127.0.0.1:18080/ui               # 管理界面:总览 / 试译 / 记录检索 / 插件 / 显示设置
python3 scripts/install.py              # 安装向导(dry-run 列计划;--yes 才写用户目录;--uninstall 卸载)
checks/all.sh                           # 全部离线自检(本地与 CI 共用);--fast 跳过需要 Chrome 的两个
cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
# 端到端(真实宿主 + 真实翻译,联网,不花模型额度;各自用隔离的配置目录;需要先有 release 构建):
checks/omp-demo.sh  checks/omp-display.sh  checks/hermes-demo.sh  checks/codex-demo.sh  checks/dsh-demo.sh  checks/ui-rust.js
curl http://127.0.0.1:18080/config      # 网关实际下发的配置(密钥打码为 ***)
```

配置:`config.json5` 放仓库根(没设 `TCN_CONFIG` 时读它;文件不存在用内置默认值,所以全新克隆能直接起)。相对的 `translator.cache_path`、`records.dir` 相对配置文件所在目录解析;`inject.log.dir` 经 `/config` 下发时一律是绝对路径(daemon 不知道配置文件在哪);`TCN_PLUGINS` 指定插件目录,默认配置文件所在目录下的 `plugins/`。JSON5 里 `display.mode` 的 `off` 是字符串 `"off"`。**网关不监听配置文件**:只在启动时和管理界面设置页(`PATCH /config`)改配置时重新加载;手改 `config.json5` 后要重启网关才生效。

## Code Conventions & Common Patterns

- Rust(`crates/tcn-gateway`,edition 2024,lib + bin):一个模块一件事,判定类逻辑写成纯函数、I/O 留给 `http.rs` / `router.rs`;非显然的「为什么」用中文注释。`cargo fmt` 与 `clippy -D warnings` 必须干净。
- **判定只在网关定义一次**(`policy.rs` 的 `should_translate`);适配器里的预筛(`_bsc_kit.py` 的 `needs_translation`、`inject.js` 的汉字门)只是省掉必然被拒的往返,语义必须与网关一致。改阈值先想清楚它在防什么:`min_chars` 防碎片(`OK` / `2`),不是判「是不是一句话」——那靠 `min_words`。
- **新增配置键时三处同步**:`config.rs`(结构体字段 + `defaults()` 默认值 + `validate()` 校验)、`registry.rs` 的 `entries()`(每个叶子都要有条目,`tests/registry.rs` 守着)、读它的适配器;再更新适配器 README 的能力说明。
- 守卫模式(`engine/mod.rs`):每一档引擎统一走 遮罩 → 请求 → 剥拒答 → 还原 → 守卫。还原时审计占位符完整性(`placeholder_left`),`guard.rs` 拒掉 `no_han`(译文里没有汉字)/ `unchanged`(原样返回原文)/ `placeholder_missing`;任何一步不过就换下一档,全败返回 `zh: None`。**被拒的译文绝不缓存、绝不展示**,缓存只写成功的。
- **缓存键含 `PIPELINE_VERSION`**(`cache.rs`):遮罩规则 / 提示词 / 守卫的逻辑一变就升它(旧缓存自动失效,用户不用清库)。改了这三样却没升版本 = 用户继续看到坏译文 30 天。缓存键与表结构是既定协议(sha256(版本 \0 模型 \0 原文.strip()),表 `cache(key, model, zh, created, src)`):用户已有的 `translate-cache.db` 要能继续用,改算法先看 `tests/cache_key.rs`。
- 遮罩(`mask.rs`):围栏代码、行内代码、URL、路径(+`:行号` / `#L行号`)、文件名、参数、标识符、issue 引用(`#42`)→ `{{n}}`,译后还原并审计完整性。黄金样例在 `tests/mask_golden.rs`;改遮罩必须对照样例并升 `PIPELINE_VERSION`。
- 宿主侧日志要保留**逐段的请求 ID**(`translate.request rid=<id>`),即使请求是批量发的:记录视图、`GET /records/search?q=<id>` 要能从宿主侧对账。
- 显示配置在各宿主落地时按能力取舍,写进各适配器 README 的「能力」表:Hermes / Codex 只有 `mode` / `translate_code` / `max_chars`(`style` / `translate_thinking` 不适用);Orca 的 `mode` 是「手选优先,配置是默认值」(工具条上的「自动」= 跟随配置,不往 `localStorage` 写)。
- 快速跳转(可插拔):`LINK_PROVIDERS` 每项一条规则,`links.providers` 列出谁谁生效。omp 渲染 markdown——**原始 OSC 8 序列会被剥掉**(实测),要包成 `[text](url)`;文件路径 omp 原生就识别,不要显式包。译文的「可跳转」依赖遮罩保住技术标记(机翻会把 `#42` 译成「第 42 期」、把 `:` 换成全角)。
- 日志:消息是稳定的事件名,细节放结构化字段,`rid` 放字段里;译文是产物不是日志。omp 插件的日志走 omp 官方通道 `pi.logger`(消息带 `bsc.` 前缀,落在 `~/.omp/logs/omp.<日期>.<pid>.log`)。页面脚本(`inject.js`)没有文件系统:事件推进 `window.__BSC_LOG__`,daemon 在心跳里取走落盘(`<inject.log.dir>/daemon.log`,JSON 行)。
- Hermes 插件:`on_stream_end` 在 Hermes 捕获的上下文里派发,回调里 `bound_session_key()` 有值;自己起的翻译线程不继承它,所以必须在回调里先读出会话键,再 `post_card(..., session_key=键)`,否则 `no_conversation`。能力(`conversation.cards`)必须用户在交互式终端授予(非交互 fail closed)。**`HERMES_HOME` 隔离不了 gateway 控制**:沙箱 TUI 起的 gateway 按命令行形态(`gateway run --quiet --idle-exit`)清理,绝不跑 `hermes gateway stop`。
- Codex `Stop` 钩子:退出 0 时 stdout **必须是 JSON**,只输出 `{"systemMessage": …}` 或 `{}`;**绝不返回 `decision: "block"`**;同步执行,靠 `BSC_HOOK_TOTAL_TIMEOUT_S`(默认 9 秒)控总时长;stderr 默认静默(`BSC_HOOK_DEBUG=1` 才写)。钩子未信任不运行;沙箱验证用 `codex --dangerously-bypass-hook-trust`。
- Claude Code 插件:stdout 只写纯文本,不输出 `systemMessage` / `additionalContext`(会进模型上下文),绝不 `decision: "block"`、绝不 exit 2;插件名不能带宿主保留前缀(`claude-`、`anthropic-`、`cc-plugin-` 等),改插件名前先过一遍 `claude plugin validate`。
- omp 插件:`omp install` 的登记位置固定在 `~/.omp/plugins/`,**`PI_CODING_AGENT_DIR` 隔离不了它**:任何"安装后生效"的验证要么由用户执行,要么先 dry-run。扩展由 omp 内置的 Bun 运行:只认 `.ts` / `.js`,Bun 的正则不支持 `East_Asian_Width`(宽字符按显式码位区间算),后台定时器只用 `ctx.setTimeout`。
- JS:daemon CommonJS,只依赖 `ws`;inject.js 浏览器 IIFE、`window.__BSC__` 幂等守卫。daemon 发现有两条路——轮询 `/json` 与心跳,谁先到不确定。dsh 插件:走两个 list 插槽 `conversation.chat.turnTail` / `conversation.chat.assistant-actions`,不替换官方渲染器;浏览器半用 `window.__ModuleLoader__.load` 包裹;网关地址在 dsh 进程里读 `BSC_GATEWAY_URL`,经 index 注入表带进页面。
- 注释与文档用中文,标识符 / 命令 / 路径英文;非显然的"为什么"才注释。

## Important Files

- `config.json5` — 共享契约,顶层段 `gateway` / `display` / `policy` / `links` / `inject` / `scheduler` / `translator` / `records`。默认值在 `config.rs` 的 `defaults()`,每个键的说明在 `registry.rs`;文件本身 gitignore,用 `--write-defaults` 生成。
- `start.sh` — 首跑自举(cargo build / npm install)+ `/healthz` 就绪等待 + CDP 端口探测 + trap 优雅退出。
- `checks/lib.sh` — 端到端检查共用的 `start_gateway` / `stop_gateway`(release 构建起网关,隔离的配置 / 缓存 / 记录目录)。
- `Cargo.toml`(workspace 根,成员只有 `crates/tcn-gateway`)与 `Cargo.lock`(提交)、`package.json`(npm workspaces 根)。
- `docs/core-architecture.md` §1 — 插件 ↔ 网关协议(请求字段、返回语义、错误码)。
- 各适配器的 `README.md` — 安装方式、能力表(哪些显示项能配)、限制。

## Runtime/Tooling Preferences

- Rust 工具链(stable)、Node ≥18(dsh 的离线检查要 ≥22)、Python 3(只用标准库:钩子型适配器与安装向导);bun 只在跑 `checks/omp-links.py` 时需要;Chrome 只在 `checks/orca-browser.js`、`checks/inject-sel.py`、`checks/ui-rust.js` 需要。
- 网关地址:适配器读环境变量 `BSC_GATEWAY_URL`(网关根地址,默认 `http://127.0.0.1:18080`);页面注入 daemon 读 `TCN_GATEWAY_URL`(优先)或 `BSC_GATEWAY_URL`。
- 配置生效时机:网关只在启动时读 `config.json5`;经管理界面设置页(`PATCH /config`)改的立即生效;手改文件后要重启网关。依赖清单只看 `crates/tcn-gateway/Cargo.toml`。
- 插件启停是真的:`PATCH /plugins/{name}` 关掉的插件,它的 `/translate`、`/translate/batch` 一律 403 `plugin disabled`(显式 `plugin` 与 `rid` 前缀推断两条路都拦);没登记清单的插件不受影响。
- 端口:网关 18080;CDP:Orca 9222、WorkBuddy 9333;检查脚本用 18085–18099 / 19095–19099 / 19222–19226 错开(页面脚本与管理界面检查的 CDP 另用 19333 / 19336)。**omp 隔离配置的上游写死在 `checks/omp-demo/agent/models.yml`(19095)**——起假上游必须用这个端口,否则 omp 连的是别的进程(曾因此排查了半小时)。 pi-demo 用 18090 / 19097。

## Testing & QA

三层:

- **Rust 测试**(秒级,**改了 crate 必跑**):`cargo test --workspace`,单元测试在模块里,集成测试在 `crates/tcn-gateway/tests/`;提交前 `cargo fmt --all -- --check` 与 `cargo clippy --workspace --all-targets -- -D warnings` 必须干净。
- **离线自检**(`checks/all.sh`,本地与 CI 共用,不联网、不需要真实宿主):`kit-sync.py`(三份 `_bsc_kit.py` 逐字节一致;`--selftest` 自检)、`dsh-demo/kit-test.js`(dsh 纯函数)、`codex-hook.py` / `claude-hook.py`(钩子契约 + 显示配置 + 网关缺席 + 代理环境变量,假网关)、`install-wizard.py`(安装向导:装 / 幂等 / 卸载,沙箱 HOME)、`hermes-plugin.py`(钩子契约 + 会话键 + 显示配置,假网关 + 假 ctx)、`omp-links.py`(链接 provider 可插拔 + 排版,需 bun)、`orca-mockcdp.js`(daemon:首次注入 / 心跳丢失重注入 / `inject.js` 热重载 / 网关版本变更 / 断线重连);需要本机 Chrome 的 `inject-sel.py`(Orca + WorkBuddy 选择器)、`orca-browser.js`(`inject.js` 真实 headless Chrome,默认假译文,设 `BSC_TRANSLATE_URL` 走真实网关)。
- **端到端**(真实宿主界面,联网,不进 CI):`checks/omp-demo.sh`(译文 / 零污染 / 日志)、`checks/omp-display.sh`(display / links 配置的真实渲染,断言在 `checks/omp-display-assert.py`)、`checks/hermes-demo.sh`、`checks/codex-demo.sh`(另断言译文不在模型历史 / 落盘会话)、`checks/dsh-demo.sh`(真实 dsh web,隔离 `DSH_HOME`)、`checks/ui-rust.js`(管理界面,真实点击)。 `checks/pi-demo.sh`(真实 pi TUI:译文卡在回答下面、挂在助手消息下、请求历史和落盘会话里都没有汉字、网关归到 pi 线路)。
- CI(`.github/workflows/checks.yml`):`rust`(fmt / clippy / test)、`python` 3.10–3.13(适配器钩子检查)、`node` 18 / 20 / 22(语法、dsh 纯函数、mock CDP、真实 Chrome 里的页面脚本与选择器)。新增离线检查要同时加进 `checks/all.sh` 和 CI。

写检查的纪律:

- `checks/` 下的离线自检**必须离线**:不打外网;真实翻译只在端到端检查里。
- 断言一律写成 Python 文件,**不在 shell 里内嵌**(引号一多就坏;今天犯了三次)。shell 只负责起进程、收产物。
- 每条端到端断言只读**本次运行新增**的产物(日志与 `records.jsonl` 跨运行累积,读全量会被上一轮的成功骗过;`checks/lib.sh` 的 `start_gateway` 会先删旧的记录);抓屏要抓完整滚动缓冲区(`capture-pane -S -`),长回答会滚出可见区域。
- 改了显示配置 / 遮罩后**先清缓存或升 `PIPELINE_VERSION`**——缓存命中微秒级返回,会让「修好了」变成假象。怀疑缓存时看记录里的 `cached` 字段。
- 排查「配置没生效」的顺序:先确认**网关服务的值**(`curl http://127.0.0.1:18080/config`)→ 再确认**宿主拉到的值**(宿主日志的 `config.loaded`)→ 最后看渲染。别从渲染往回猜。另外先看端口上是谁:`lsof -iTCP:<port>`——清理按端口找进程。
- **shell 里不要内嵌 Python**(单行 `-c`、heredoc 里再嵌引号):在 macOS 自带的 bash 3.2 下反复出问题(`ambiguous redirect`、`unterminated s command`、f-string 里的转义)。逻辑放进 `scripts/*.py` 或 `checks/*/*.py`,shell 只做一次普通调用。同理,断言不要用 `check "…" '<命令串>'` 再 `"$2"` 执行——整串会被当成一个命令名,所有断言假失败;要么 `eval`,要么读一个脚本输出的 JSON 再比较。
- **断言不能绑死一条发现路径**:daemon 发现页面重载有轮询和心跳两条路,谁先到不确定;只认其一的断言在 CI 上会假失败(两种方向都发生过)。同样,**恒真断言比没有更糟**(`check(…, True, "")`、拿纯中文输入测「汉字判定」),写完每条关键断言都做一次反向验证(把 bug 放回去,它必须变红)。
- **模拟 CI 要在全新克隆里跑**:`git clone <本仓库> .work/fresh-clone && 在里面按工作流的顺序逐条跑`。本机的目录里有 `.work/`、缓存和各种残留,会掩盖"全新克隆里没有某个目录"这类问题(`kit-sync --selftest` 曾因假设 `.work/` 存在而在 CI 的三个作业上全红,本机怎么跑都是绿的)。
- **`#!/bin/sh` 的桩和脚本要过 dash**:macOS 的 `/bin/sh` 是 bash,CI 的 `/bin/sh` 是 dash。双引号里嵌反引号 bash 当文本、dash 当未闭合的命令替换,整个文件第 1 行就语法错——本机绿、CI 四个作业全红(`install-wizard.py` 的假 omp 桩犯过)。写完用 `dash -n <文件>` 验一遍(`brew install dash`;`install-wizard.py` 现在自己会验)。本机复现 CI 的环境用 `env -i HOME=$HOME PATH=/usr/bin:/bin:/opt/homebrew/bin python3 checks/<检查>.py`。
- **反向验证的恢复只用 `cp`,不对未提交的文件 `git checkout --`**:未提交的新内容不在 git 里,`checkout` 会把它还原成仓库里的旧版(README.en.md 犯过,靠重写救回)。先 `cp X .work/<探针>/X.keep`,验完 `cp` 回去并 `cmp` 核对;也不要把恢复命令的输出 `2>/dev/null` 吞掉。另外反向用例要先确认**替换真的发生了**(`grep -c`),sed 没匹配上时检查照样绿,等于空跑。
- **`checks/install-wizard.py` 的沙箱是固定路径 `.work/install-wizard/`**,开头和结尾各 `rmtree` 一次:两个实例并行会互相清目录(表现为 `FileNotFoundError … hooks.json`)。顺序跑(`all.sh`、CI 都是这样);要并行跑先改成每次独立的临时目录。
- **沙箱变量只给单条命令,绝不 `export`**:验证安装向导时 `export HOME=<沙箱>` 之后忘了清,后面三个端到端检查全红(Chrome 的 profile、dsh 的 profile、假上游的端口全走错地方),`git push` 还报「无法读取用户名」—— 看起来像凭据失效,其实是 gh 和 git 在沙箱 HOME 里找不到凭据。沙箱变量一律写成 `VAR=… command`(只对那一条命令生效)。大面积失败时先 `echo $HOME` 等几个关键变量,再怀疑代码。
- **等「就绪」而不是等固定秒数**:端到端检查里的 `sleep 3` / `sleep 1.5` 在机器忙时不够,后面的步骤读到 `null` 或空结果,表现为一串"译文没出现"的误导性失败(dsh-demo、ui 检查、omp-demo 三个都犯过,本机快的时候看不出来)。要轮询一个确定的状态:页面里插件挂上的标志、输入框出现、假上游的 `/v1/models` 应答、网关的 `/healthz`。就绪检查的结果必须能**停住流程**——只打印 `ready: False` 然后继续,等于没有检查。Chrome 的 CDP 页面同理:`/json` 里有 page 不代表页面渲染完。
- **默认 dry-run 的脚本绝不能以「完成」收尾**——用户会以为已经做了。`scripts/install.py` 犯过:卸载不带 `--yes` 时只打印,却报「完成」。
- **检查用的端口不要和真实应用撞**:WorkBuddy 的调试端口默认 9333,`orca-browser.js` 原来也用 9333 —— 用户开着 WorkBuddy 时检查会把脚本注入真实应用。已改为 19333,并在 9333 被占用时拒绝运行。新增检查先 `grep` 一遍 `checks/` 里已用的端口。
- **`gh` / `git push` 的认证失败就停下来报告**,不换令牌、不走别的通道;本地提交完好,等凭据恢复再推。
- 任何拉起 Chrome 的脚本都必须在收尾清掉它带起来的 crashpad / `GoogleUpdater`(不随 Chrome 退出,每次泄漏约 5 个进程):运行前记下这些进程的 PID,结束后只结束新出现的(差集)。不要用 `Chrome --help` 探开关。
- `.github/` 下的 YAML 要用**严格解析器**也合法(本机用 macOS 自带的 Ruby:`ruby -ryaml -e 'YAML.safe_load(File.read(ARGV[0]))' <文件>`):`permissions: contents: read` 这种紧凑写法 GitHub 认、严格解析器不认;以反引号开头的值要加引号。
