# Changelog

本文件记录所有用户可见的变更,格式遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/),语义化版本。

## [Unreleased]

### 变更

- 检查脚本读取网关地址的环境变量统一为 `BSC_GATEWAY_URL`(网关根地址);`checks/orca-browser.js` 是最后一个还在读旧名的,现在两个名字都认(旧名 `BSC_TRANSLATE_URL` 指完整的 `/translate` 地址,仍可用)。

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

[Unreleased]: https://github.com/embaobao/aiThink2cn/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/embaobao/aiThink2cn/releases/tag/v0.1.0
