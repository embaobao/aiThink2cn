# Changelog

本文件记录所有用户可见的变更,格式遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/),语义化版本。

## [Unreleased]

### 新增

- `tcn-gateway --version` / `-V` 打印版本,`--help` / `-h` 打印用法(此前这几个参数都报 `unknown argument`)。

### 文档

- **README 重写**:318 行 → 110 行,中英两个版本结构对称。只留是什么、三步上手、宿主表、MCP、文档索引;工作原理、端点、配置段、目录结构移出,它们在 `docs/` 与 `AGENTS.md` 里都有原处。页头加了仓库标识。
- **安装指南** `docs/install.md`:网关与适配器分开装、每个宿主装完还要做什么、让 agent 挂 MCP、更新、卸载、常见问题。
- **发布流程** `docs/release.md`:版本号、全量检查、打包、tag、发布后验证,以及当前的签名现状(ad-hoc,未公证)。
- **agent 交付文件** `skills/tcn/SKILL.md`:先看现状 → 安装 → 配置 → 验证 → 排查,以及不要做的事。

### 修复

- **tcn.app 的窗口不再先白一下**:第一次打开等页面画出来才显示窗口(此前先开窗再加载,头一秒是一块白);加载失败时直接弹出原因,不再摆一个空窗口。界面加载成功 / 失败、以及页面实际画出了什么,都记进 `logs/app.log`(`ui.loaded` / `ui.dom` / `ui.failed`),白屏时能直接看出是网关没应答还是页面脚本挂了。
- 安装向导的 omp 卸载:omp 19.8.11 起 `omp uninstall` 不再是顶层命令,改为 `omp plugin uninstall <name>`;卸载的名字按 `package.json` 的 `name` 取(`tcn-omp-bilingual`),不再按目录名。
- 安装向导不带 `--yes`(只打印计划)时,本机没装某个助手不再算「没装成」、不再以退出码 1 结束:计划照样打印,只在那个宿主下提示一句「本机找不到 omp」。带 `--yes` 真装时命令缺失仍然失败。
- 安装向导检查用的假 omp 桩在 dash 下语法不通(CI 的 `/bin/sh` 是 dash,本机是 bash),导致 CI 的 python 作业全红而本机绿;桩改为 dash 可解析的写法,并在写完后用 `dash -n` 自检。

## [0.2.3] - 2026-12-23

### 新增

- **MCP 变成一个地址**:网关自己挂 MCP(Streamable HTTP,`POST /mcp`),客户端不再需要知道网关装在哪——`pi mcp add tcn --url http://127.0.0.1:18080/mcp`、`claude mcp add --transport http tcn http://127.0.0.1:18080/mcp`、`o2ctl mcp mount tcn --url http://127.0.0.1:18080/mcp`。跑在网关进程里,不起子进程、不多开端口;工具经回环 keep-alive 调管理端点,实测每次约 3 ms。只认本机的 `Host` 和 `Origin`(防 DNS 重绑定、防网页驱动 agent 的工具)。stdio 形态 `tcn-gateway mcp` 保留给只会起子进程的客户端。
- **agent 快速配翻译策略**:`tcn_config_get { group: "policy" }` 只回该改的几个键和当前值;`tcn_config_set { set: {键: 值, …} }` 一次改多个键(要么全生效要么一个都不改);服务端说明里写了顺序(看策略分组 → 批量改 → 试译验证)。
- **设置页「MCP 与应用」**:MCP 状态(运行中、工具数)、地址,以及每种客户端一行接法(pi / Claude Code / omp / Cursor 等 / 只会起子进程的 stdio 命令——带当前可执行文件的绝对路径),一键复制。
- **设置页「翻译引擎」不用手填**:自动检测本机的 Ollama 和 magpie,点「自有」或「回退」把地址、密钥、第一个模型填进那一档;模型从下拉框里选(自动从网关的 `/models` 拉取)。只认本机地址,密钥只在地址和配置里那一档完全一致时才发。新端点 `GET /engines/discover`、`GET /engines/models`。
- **设置页「开机启动」**:登录项的真实状态,改了由 tcn.app 在心跳里应用(`PATCH /app` + `app.json` / `app.request` 两个文件的状态桥,不开端口)。菜单栏里的同一个开关还在。
- **pi 插件**:`tcn-omp-bilingual` 同一份代码现在也是 pi 的插件,`pi install ./packages/omp-bilingual`。pi 没有流式渲染器,译文是回答结束后挂在下面的一张卡(正文 `▏ 译`、思考 `│ 译`),只进界面不进模型上下文。新清单 `plugins/pi`,`checks/pi-demo.sh` 是它的端到端检查。安装向导多一个宿主 `pi`。

### 变更

- **适配器包名统一成 `tcn-` + 目录名**:`tcn-omp-bilingual`(原 `bsc-omp-bilingual`)、`tcn-dsh-bilingual`(原 `bsc-dsh-bilingual`)、`tcn-orca-injector`(原 `orca-injector`);Claude 的插件和 marketplace 都叫 `tcn`(`claude plugin install tcn@tcn`,原 `bilingual-sidecar-claude@bilingual-sidecar`)。**从旧名升级要先把旧的卸掉**:`claude plugin uninstall bilingual-sidecar-claude@bilingual-sidecar && claude plugin marketplace remove bilingual-sidecar`、`dsh plugin --profile <p> remove bsc-dsh-bilingual`,然后重跑 `python3 scripts/install.py --yes …`。环境变量名没动(`BSC_*` 照旧可用),omp / pi 插件新增 `TCN_GATEWAY_URL` 优先。
- `tcn_config_set` 的返回从 `{ key, value, engine_rebuilt }` 变为 `{ applied: {键: 值}, engine_rebuilt }`;`key` / `value` 现在可选(和 `set` 至少给一个)。
- 出厂清单从七份变八份(加 `pi`),omp / pi 清单版本 0.3.0。

### 文档

- `docs/proposals/2026-12-23-cross-platform.md`:跨平台(Linux / Windows)的可行性与成本评估——网关、界面、MCP、全部适配器已经是跨平台的,只有 `tcn.app` 是 macOS 专属;建议先发「网关 + 插件」的无应用档(约 2 天),tray 应用另起一版用 Tauri 做(约 1 周)。

## [0.2.2] - 2026-12-23

> 版本号说明:本次新增 MCP 服务器,按语义化本该是 0.3.0;但七份出厂清单写的是 `engine: "^0.2"`,0.x 阶段的 `^` 锁 minor,网关升到 0.3.0 会让用户已装的全部适配器变 incompatible。升 minor 之前要先把清单范围放宽并给用户一条迁移路径。

### 新增

- **MCP 服务器:`tcn-gateway mcp`**(stdio)。把管理 API 包成 9 个工具给 agent 用——`tcn_status`(版本、插件计数、引擎链、最近一条)、`tcn_config_get` / `tcn_config_set`(逐键读改,立即生效并写回文件;键不在注册表、类型不对会被拒并说清要什么;**密钥可写不可读**)、`tcn_plugins` / `tcn_plugin_toggle`、`tcn_scripts` / `tcn_script_set`、`tcn_records_search`、`tcn_translate`(试译,验证改过的配置真的生效)。挂进 omp / Claude Code / Codex 之后直接对 agent 说「把翻译模型换成…」就行。只是 HTTP 的薄封装,网关不在时每个工具返回明确的错误;**不碰任何发往模型的内容**。依赖只加官方 Rust SDK `rmcp`。
- MCP 的试译在记录里单独计为 `tcn-mcp`(`User-Agent`),和 curl 分开。

### 修复

- **`tcn.app` 首次启动没有 `config.json5` 时设置页整个存不了**(`PATCH /config` 回 400 `config file not found`)——v0.2.0 / v0.2.1 都有:app 的数据目录里不生成配置文件,网关靠内置默认值跑,但「改了即保存」要逐行改写那个文件。现在 app 首次启动先跑 `--write-defaults` 生成带注释的完整默认配置(不覆盖已有文件)。`checks/tcn-app.py` 多一条「全新安装」检查守着它;别的 `tcn.app` 开着时这个检查明确拒绝运行(单实例,还占着 18080),不再报一串不相干的失败。

## [0.2.1] - 2026-12-23

### 新增

- **概览页「引擎链」**:三个数下面多一块,三档各一行(自有模型 / 回退模型 / 免登录)——配了什么模型、在哪(只显示主机名),以及最近 100 条里这一档的 `ok · 失败 · 中位耗时`;没配的档淡显「未配置」,一档都没配时整块用警告色提示「没有可用的引擎」。右端「设置 →」直达「翻译引擎」组。数据来自 `GET /status` 新增的 `overview.chain`(当前配置,不含密钥)与 `overview.engines`(每档统计)。
- **「插件」页与「设置」页各加一句说明**:插件不单独配置,显示 / 策略 / 链接跳转都在「设置」里改,对所有宿主生效——之前这两处没说,像是插件没有配置。

## [0.2.0] - 2026-12-22

翻译网关从 Python 迁到 Rust:网关、翻译核心与管理界面合并成一个二进制 `tcn-gateway`(`crates/tcn-gateway`),Python 网关及其配置、检查、工具全部移除。宿主适配器不变,仍只通过 HTTP 调网关。

### 新增

- **网关脚本**:配置目录下 `middleware/<name>.middleware.js` 一个文件一个脚本(ES 模块,导出 `onRequest` 译前改写原文 / 跳过,`onResponse` 译后改写译文;同步或 async),在 QuickJS 沙箱里跑(无文件 / 网络 / 进程,一次调用 ≤ 2 秒、≤ 64 MB),**出错照原样翻译**;文件改动 1 秒内生效。管理 API `GET /scripts`、`PATCH /scripts/{name}`(启停 / 参数)、`POST /scripts/{name}/reload`;管理界面「插件」页下半多一个「脚本」区(开关 / 参数 / 重新加载 / 出错原因 / 「怎么写脚本」说明)。设计对照 yetone/magpie 的 gateway middleware。
- **脚本请求归类**:没归到任何已登记适配器的请求(curl、Python、各 SDK 直接调 HTTP 接口)在记录里按 `User-Agent` 认出的库记为 `client`,`GET /records?plugin=scripts` 筛选、`by_client` 计数,概览页有「脚本请求」卡,记录页有「脚本」筛选项。
- **macOS 应用 `tcn.app`**(`python3 scripts/build_app.py` → `dist/tcn.app` + `dist/tcn-<版本>-macos-<架构>.dmg`):菜单栏应用,不出 Dock 图标,窗口里是管理界面;网关与页面注入 daemon 由它带着跑,数据在 `~/Library/Application Support/tcn/`;菜单里可开「登录时启动」(`SMAppService`)。手动打开出窗口,登录项启动只出图标,与 magpie 一致。`checks/tcn-app.py` 是它的检查(只在 macOS 上跑)。
- 出厂插件的七份清单随仓库自带(`plugins/<name>/tcn-plugin.json5`:omp、codex、claude、hermes、dsh、orca、workbuddy),网关默认就读这个目录,所以管理界面插件页一开始就是七条线路,不再需要手工放进清单;在插件页关掉某个插件,网关拒绝它的翻译请求(403 `plugin disabled`),重新打开即恢复。
- Rust 网关 `tcn-gateway`(`cargo build --release -p tcn-gateway` → `target/release/tcn-gateway`):翻译核心(遮罩 / 守卫 / 策略 / SQLite 缓存 / 引擎链:自有模型 → 回退模型 → 免登录公共翻译)+ 配置下发(`GET /config` 带 `policy` / `display` / `links` / `inject` 四个插件契约块;`version` 是配置内容哈希,响应带 ETag,`If-None-Match` 命中回 304)。
- 管理界面 `http://127.0.0.1:18080/ui`,编译进二进制,五个视图:概览(overview)/ 试译(translate)/ 记录(records)/ 插件(plugins)/ 设置(settings);设置页的控件按配置项注册表生成,改动即保存。外壳与动效移植自 yetone/magpie(见 `NOTICE`)。
- 管理 API:`GET /status`(网关版本与运行时长、配置版本与路径、插件状态统计、缓存条数、最近记录的统计)、`GET /config`、`PATCH /config`(改配置并写回文件,只改目标行、保留注释)、`GET /plugins`、`PATCH /plugins/{name}`(启停,状态落盘)、`GET /records`、`GET /records/search?q=`(在原文 / 译文与 `rid` / 插件 / 引擎里检索)。
- 插件清单 `tcn-plugin.json5`(name / version / host / engine 版本范围 / protocol / translate 模式)与插件注册表:扫描插件目录(环境变量 `TCN_PLUGINS`,默认配置文件所在目录下的 `plugins/`),每份清单与网关版本核对,状态 ready / incompatible / invalid / disabled。
- 命令行:`tcn-gateway --check` 只校验配置、不启动服务(非法枚举、越界值都会报出);`tcn-gateway --write-defaults <path>` 生成带注释的完整默认配置;配置文件路径由环境变量 `TCN_CONFIG` 指定(默认 `./config.json5`)。
- `inject` 配置段由网关下发:页面注入 daemon 的宿主清单(`inject.hosts`)、轮询间隔(`inject.poll_interval_s`)、日志设置(`inject.log`)都在网关配置里,daemon 向 `GET /config` 要。
- `display.dsh_form`:dsh 上译文的显示形态(`"card"` / `"button"` / `"both"` / `"off"`),由网关配置下发。
- CI 新增 Rust 作业(`rust (stable)`):`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。

### 变更

- 网关配置文件改为 `config.json5`(JSON5;原 `config.yaml`),文件不存在时用内置默认值;每个配置项的说明写在 `--write-defaults` 生成的注释里与注册表(`crates/tcn-gateway/src/registry.rs`)。
- 配置不再监听文件变化:网关只在启动时和管理界面改配置(`PATCH /config`)时重新加载。在设置页改的立即生效并写回文件;手改 `config.json5` 后要重启网关才生效。
- 管理 API:写配置由 `PUT /config` 改为 `PATCH /config`;检索由 `GET /search` 改为 `GET /records/search?q=`。
- 页面注入 daemon(`packages/orca-injector/daemon.js`)不读配置文件:除网关地址(环境变量 `TCN_GATEWAY_URL`,兼容旧名 `BSC_GATEWAY_URL`)外,宿主清单、轮询间隔、日志目录都来自网关 `GET /config` 的 `inject` 段;网关不在时用内置默认值,网关配置版本变了就重注入页面。
- `inject.log.dir` 经 `/config` 下发时已是绝对路径(相对配置文件所在目录解析):daemon 不读配置文件、不知道它在哪,由网关代为解析。
- `checks/all.sh` 与端到端检查(`checks/omp-demo.sh`、`checks/omp-display.sh`、`checks/hermes-demo.sh`、`checks/codex-demo.sh`、`checks/dsh-demo.sh`)改用 Rust 网关,统一经 `checks/lib.sh` 的 `start_gateway` / `stop_gateway` 起 release 构建;管理界面的端到端检查是 `checks/ui-rust.js`。
- `./start.sh` 只起 Rust 网关与页面注入 daemon,不再接受参数;首跑自动 `cargo build --release` 与 `npm install`。
- 检查脚本与适配器钩子读网关地址的环境变量统一为 `BSC_GATEWAY_URL`(网关根地址);`checks/orca-browser.js` 是最后一个还在读旧名的,现在两个名字都认(旧名 `BSC_TRANSLATE_URL` 指完整的 `/translate` 地址,仍可用)。

### 移除

- Python 网关 `bsc-gateway`(`packages/translate-gateway`)、翻译内核 `bsc-translator`(`packages/translator-core`)、SSE 旁路代理 `bsc-proxy`(:18081,`packages/cli-sidecar-proxy`)。
- 配置文件 `config.yaml` 与环境变量 `BSC_CONFIG`;`./start.sh --with-proxy`。
- uv 工作区:`pyproject.toml`、`uv.lock`、`.venv/`。
- `./logs.sh`、`scripts/logs.py`、`scripts/hosts.py`。
- 只测 Python 网关的检查:`checks/body-coverage.py`、`checks/free-port.py`、`checks/proxy-selfcheck.py`、`checks/proxy_mocks.py`、`checks/fixtures/upstream-mask-expected.json`;Python 版管理界面检查 `checks/ui-browser.js`。
- Python 时期的设计文档:`docs/prompts/`、`docs/proposals/`、`docs/reviews/`。
- 管理 API 的 `DELETE /cache`(清空译文缓存)。

### 修复

- 页面注入的日志此前把页面地址连查询串一起记下,而 WorkBuddy 的页面地址带着会话令牌(`?wbSeedToken=…`),会明文落盘;现在 daemon(`target` / `connected` 两行)和页面脚本(`page.injected`)都只记到路径为止。已经写下的日志不会自动改,需要的话手动清一下 `logs/daemon.log`。
- `translate_code` 开关此前在网关里没有生效:适配器把代码块送来了,网关却把整个代码块当一个整体遮罩,注释行译不出来。现在网关按行遮罩,只译独立的注释行,代码行与行尾注释逐字原样。
- 页面注入 daemon 对网关配置版本号的比较:网关下发的 `version` 是内容哈希(字符串),daemon 此前只认数字,配置变了也不会重注入页面。现在按字符串比较。
- 浏览器里跑的插件(dsh、Orca / WorkBuddy 的页面脚本)与网关不同源:网关补上 CORS,预检 `OPTIONS` 直接应答,并把 `ETag` 暴露给跨源脚本(插件靠它做 304)。
- 缓存库:沿用 0.1.0 留下的 `translate-cache.db` 时,旧库缺 `src` 列(原文是后来为检索加的),每次写入都因「no column」失败并被路由层静默吞掉。现在打开时自动补列(`crates/tcn-gateway/src/cache.rs` 的 `add_src_column_if_missing`)。
- 页面注入 daemon 拉不到网关配置时,日志里原来只有一句 `config fetch failed: fetch failed`,看不出原因;现在带上底层错误(如 `fetch failed (ECONNREFUSED)`)。

## [0.1.0] - 2026-12-21

首个公开版本。

### 变更(架构)

- **微内核 + 可插拔适配器**:翻译网关独立成 `packages/translate-gateway`(`bsc-gateway`,:18080),是所有适配器的唯一入口;只做翻译,不含任何 LLM 流转发。代理 `bsc-proxy` 降级为可选适配器(:18081,`./start.sh --with-proxy` 才启动),自己不再暴露 `/translate`。
- **配置统一下发**:「什么该译 / 怎么显示 / 哪些链接可跳转」只在 `config.yaml` 定义一次(`policy` / `display` / `links` 三段),由网关 `GET /config` 下发;适配器不读配置文件。`config.yaml` 改了**保存后下一回合生效**,不用重启任何东西(热重载;非法的枚举值退回默认,语法错误保留上一份可用配置)。各宿主的刷新时机:omp 在回合开始、Hermes 在回合结束、Codex 每回合、Orca 由 daemon 比对版本后重注入。

### 新增

- **三个新宿主**(共七个):
  - **Claude Code**:官方插件形态(`.claude-plugin/plugin.json` + `hooks/hooks.json`),`Stop` 钩子把最终回答译成中文、以纯文本写在回答之后(零污染)。
  - **DeepSeek Harness(dsh)**:官方 Web 插件。回复下方一块译文卡(默认),或每条回复一个「译」按钮——`display.dsh_form`:`card` / `button` / `both` / `"off"`。正文与思考都译。dsh 的内建消息渲染器不对外导出,所以做不到在正文每段下面内联。
  - **WorkBuddy**:与 Orca 同路径(页面注入)。用 `WORKBUDDY_REMOTE_DEBUGGING_PORT=9333 open -a WorkBuddy` 启动即可。页面选择器只对照应用包里的类名验证过,还没在真实运行的 WorkBuddy 上核实。
- **管理界面** `http://127.0.0.1:18080/ui`:
  - 概览:网关是否在线、七个宿主各自装没装、开始引导条(装完即消失)、试译一句。
  - 显示:六项显示设置,改动即保存;右侧用**真实译文**实时预览。
  - 检索:在译过的原文和译文里找,中英文都行。
- **安装向导** `python3 scripts/install.py`:一条命令列出各助手的安装计划,`--yes` 才动手,`--uninstall` 卸载。改到的已有文件先备份成 `.bsc-bak`,只增不删。
- 网关新增 `GET /status`(各宿主安装状态)、`PUT /config`(写回 `config.yaml`,**保留你的注释**;只允许改显示 / 策略 / 链接,含密钥的段一律拒绝)、`DELETE /cache`(清空译文缓存)。
- `display.dsh_form`:dsh 上译文的显示形态(见上)。
- 页面注入器支持多个宿主:`config.yaml` 的 `inject.hosts[]`(每个宿主一个 CDP 端点 + 匹配页面的正则)。

- 显示效果可配(`display`):
  - `mode`:`bilingual`(原文下跟译文)/ `zh_only`(只显示译文)/ `"off"`。
  - `style`:`card`(卡片)/ `inline`(紧贴原文)/ `compact`(单行)。
  - `translate_code`:译代码块里**独立的注释行**(`#` / `//` / `--` 开头);代码行与行尾注释逐字原样,没有注释的代码块不译。omp 里代码块只显示一次(译文版)。
  - `translate_thinking`:思考内容是否译。
  - `max_chars`:单条译文的显示上限。
  - 各宿主按能力实现:omp 全部支持;Hermes / Codex 支持 `mode` / `translate_code` / `max_chars`;Orca 的 `mode` 是「手选优先、配置是默认值」(工具条新增「自动」= 跟随配置)。
- 快速跳转,可插拔(`links.providers`):`url`(链接可点)、`issue`(`#42` → 仓库 issue 页,需 `BSC_REPO_URL`)、`path`(`路径:行号`,omp 原生支持;设 `BSC_EDITOR_URL` 可跳进编辑器)、`jump`(Orca 卡片上的「↑ 原文 / 复制」,卡片 ↔ 原文互跳)。在 omp 里新增一种跳转 = 往 `LINK_PROVIDERS` 表加一项(离线检查 `checks/omp-links.py`)。Hermes / Codex 的译文是宿主渲染的纯文本,链接由宿主自己识别,不做这项处理。
- 快速检索:`./logs.sh search <关键词>` 在译过的原文与译文里找,最近的在前(网关 `GET /search`)。
- `POST /translate/batch`:多段一次并发。回答结束型宿主(Hermes / Codex)的译文等待时间从三段串行约 7.5 秒降到约 3.2 秒(实测)。
- 统一的离线自检入口 `checks/all.sh`;CI(Python 3.10–3.13、Node 18/20/22)。
- `LICENSE`(MIT)、`NOTICE`(agy-powertools 的归属)、`CONTRIBUTING.md`、`CODE_OF_CONDUCT.md`(Contributor Covenant 2.1)、`SECURITY.md`、issue / PR 模板。
- `checks/omp-links.py`:omp 插件「快速跳转」可插拔性的离线测试(providers 启停、各 provider 的目标、不重复包、三种排版、截断)。

### 修复

- **设了 `http_proxy` 时译文静默消失**:shell 里有 `http_proxy` 但没把 `127.0.0.1` 写进 `no_proxy` 时,钩子发往本机网关的请求会被送进代理——网关收不到、译文不出现、不报任何错(Hermes / Codex / Claude 都受影响)。网关请求现在不走代理。
- **`./start.sh` 起不来**:页面注入器的配置改成多宿主后,`start.sh` 还在读旧键(`orca.cdp_url`),启动即报错。现在按 `inject.hosts` 逐个检查调试端口,并给出各宿主自己的启动命令;在 macOS 自带的 bash 3.2 下可用。
- **dsh 的显示形态无法配置**:`display.dsh_form` 只在插件里读,内核不认识、配置文件里也没有。
- **检查脚本会注入真实的 WorkBuddy**:浏览器检查用的调试端口(9333)和 WorkBuddy 的默认端口相同,用户开着 WorkBuddy 时检查会把脚本注入真实应用。检查改用 19333,并在 9333 被占用时拒绝运行。
- **安装向导**:重跑会重复登记 Codex 钩子、卸载删不掉(比对用了 `json.dumps` 的字符串,引号被转义后永远匹配不上);不带 `--yes` 的卸载只打印却以「完成」收尾。
- **管理界面**:改设置后预览不更新(保存提示处的笔误让后续渲染没有执行);安装按钮里常驻着一行隐藏的「已复制」(读屏器会读到)。

- **回复的正文不翻译**:`min_chars` 曾是 24,列表项、代码前的引导句、两词短句(`Looks good.`)全被跳过——整个列表一条都不译。现在 `min_chars` 只拦真正的碎片(默认 6),一句话是不是英文靠新增的 `min_words`(默认 2)判断。回归检查 `checks/body-coverage.py`。
- 机翻破坏「可跳转」的技术标记:`#42` 被译成「第 42 期」、`路径:行号` 的冒号被换成全角。遮罩现在保护 `路径:行号`、`#L行号` 范围和 issue 引用。
- 修了翻译逻辑却被旧缓存挡住:缓存键现在含 `PIPELINE_VERSION`,遮罩 / 提示词 / 守卫一变旧缓存自动失效,不用手动清库。
- `mode: off` 不加引号时被 YAML 读成布尔 `false` 而判为非法:网关与适配器都做了纠正。
- Codex / Hermes 在 `translate_code: true` 时代码块仍未送译(切段时把围栏内容丢了)。
- **`translate_code` 在整条链路上从未真正工作过**:宿主把代码块送来了,但内核把整个围栏遮罩成一个占位符,翻译通道只看到一个占位符 —— 注释也一起被"保护"掉,结果永远为空。现在开启时围栏按行遮罩(注释行留着译、注释前缀也保护),内核的三道判定(`_no_translatable_text` / `should_skip` / `mask`)都认这个开关。
- **Hermes 插件热重载不生效**:插件只在加载时拉一次配置,网关热重载后要重启 Hermes 才用得上。现在每次回答结束时重拉(带 `If-None-Match`,配置没变是 304 的本地往返;钩子里的超时上限 0.5 秒,网关挂起也不会拖住回合)。
- **Orca daemon 每个心跳记一条假警告**:`fetch` 对 `304` 的 `ok` 是 `false`,daemon 把它排在 `ok` 判断之后,于是网关正确回答「配置没变」也被记成 `config fetch failed: http 304`。现在先判 304。
- **mock-CDP 自检曾有两处假通过**(产品行为不受影响):mock 按旧的心跳表达式比较,心跳「永远丢失」,「心跳丢失 → 重注入」的断言靠它通过;新增「网关配置版本变了 → 重注入」「健康心跳不重注入」「304 不产生假警告」三条断言,心跳表达式改为从 `daemon.js` 源码读取,两边不会再脱节。
- omp 在 `mode: off` 时思考内容仍在翻译。
- 端到端检查的若干假通过 / 假失败(断言执行了 PATH 上的外部命令、读了上一轮的日志、抓屏只抓可见区域、omp 连到了别的端口上的假上游)。
- Codex 钩子改用共用的 `_bsc_kit.py` 后,README 与检查脚本只拷 `stop_hook.py`,钩子一启动就 `ModuleNotFoundError` 并被兜底静默接住(表现为「没有译文」)。现在两个文件一起部署,检查脚本开头有部署完整性守卫。

### 新增

- 翻译内核 `bsc-translator`:`<source_text>` XML 防劫持提示词、输出侧守卫、SQLite 30 天缓存、熔断与候选链(模型 → 回退模型 → 免登录公共翻译)。
- 免登录公共翻译(移植自 [WhiteBr1ck/agy-powertools](https://github.com/WhiteBr1ck/agy-powertools),MIT):技术片段遮罩 + 微软 Edge / Google GTX 通道轮询 + 占位符完整性审计。**不配置任何模型也能用。**
- 宿主适配器(首个公开版本共七个,见上「三个新宿主」):
  - **omp** 原生插件:译文内联在正文 / 思考块下方(`omp install packages/omp-bilingual`)。
  - **Hermes** 原生插件:回答结束后一张译文卡片。
  - **Codex** `Stop` 钩子:`↳ Hook · 译文`。
  - **Orca**(macOS):CDP 注入页面脚本,译文卡片 + 三态悬浮条。
- CLI 旁路代理 `bsc-proxy`:OpenAI / Anthropic 双协议 SSE 透明转发。
- 统一日志:同构 JSON 行 + 请求 ID 贯穿宿主与内核;`./logs.sh tail | errors | omp | rid <id>`。
- 零污染:译文只进界面,不进对话历史(端到端检查专门断言)。

[Unreleased]: https://github.com/embaobao/aiThink2cn/compare/v0.2.3...HEAD
[0.2.3]: https://github.com/embaobao/aiThink2cn/releases/tag/v0.2.3
[0.2.2]: https://github.com/embaobao/aiThink2cn/releases/tag/v0.2.2
[0.2.1]: https://github.com/embaobao/aiThink2cn/releases/tag/v0.2.1
[0.2.0]: https://github.com/embaobao/aiThink2cn/releases/tag/v0.2.0
[0.1.0]: https://github.com/embaobao/aiThink2cn/releases/tag/v0.1.0
