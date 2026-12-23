# tcn

[English](README.en.md) · 中文

零侵入的中英双语外挂套件:把 AI 编码助手回答里的英文**正文、思考过程、代码说明**翻译成中文,显示在**宿主自己的界面里**。
不改发往模型的 Prompt / 参数 / 工具定义;**译文只进界面,不进对话历史,也不进模型上下文**。**不配置任何翻译模型也能用。**

```text
• The build finished without errors, and all three checks passed.      ← 原文
  ↳ Hook · 构建顺利完成，三项检查均通过。                                  ← Codex
  │ 译 让我先检查一下仓库的当前状态。                                       ← omp(思考)
  ▏ [译] 详情请参见 https://github.com/embaobao/aiThink2cn/pull/7 ，       ← omp(正文,链接可点)
```

## 八个宿主,一个翻译网关

六个适配器目录覆盖八个宿主。它们都只向同一个翻译网关(`tcn-gateway`)要配置、调翻译接口。

| 宿主 | 机制 | 运行时 | 适配器 |
|---|---|---|---|
| omp | 原生插件(`package.json` 的 `pi.extensions`,单文件 `index.ts`) | omp 内置 Bun | [`packages/omp-bilingual`](packages/omp-bilingual/README.md) |
| pi | 同一份插件,`pi install ./packages/omp-bilingual`;回答后一张译文卡 | Node ≥22 | [`packages/omp-bilingual`](packages/omp-bilingual/README.md) |
| Hermes Agent | 原生插件,回答后一张译文卡 | Python 3(标准库) | [`packages/hermes-bilingual`](packages/hermes-bilingual/README.md) |
| Codex | `Stop` 钩子,回合结束后 `↳ Hook · 译文` | Python 3(标准库) | [`packages/codex-bilingual`](packages/codex-bilingual/README.md) |
| Claude Code | 走宿主的插件机制,`Stop` 钩子把纯文本写 stdout | Python 3(标准库) | [`packages/claude-bilingual`](packages/claude-bilingual/README.md) |
| DeepSeek Harness(dsh) | Web 插件(浏览器内,无需构建) | 浏览器 | [`packages/dsh-bilingual`](packages/dsh-bilingual/README.md) |
| Orca | CDP 注入:`daemon.js` + 页面脚本 `inject.js` | Node ≥18 + 浏览器 | [`packages/orca-injector`](packages/orca-injector/README.md) |
| WorkBuddy | 同上 | 同上 | 同上 |

各适配器做不到的配置项会**静默忽略**,不会报错;细节与限制见各自的 `README.md`。

## 架构

```mermaid
flowchart LR
  C[("config.json5")] --> GW
  subgraph AD["宿主内的适配器(只认网关)"]
    O["omp 原生插件"]
    H["Hermes 原生插件"]
    X["Codex Stop 钩子"]
    L["Claude Code 插件"]
    DS["dsh Web 插件"]
    D["orca-injector daemon"] -->|CDP 注入| P["Orca / WorkBuddy 页面脚本"]
  end
  B["浏览器"] --> UI
  subgraph GW["tcn-gateway(Rust,:18080)"]
    UI["/ui 管理界面"]
    CFG["GET /config · PATCH /config"]
    R["/status · /plugins · /records · /records/search"]
    T["POST /translate · /translate/batch"]
    RT["路由:策略判定 · 去重 · 缓存 · 背压"]
    E1["自有模型(可选)"]
    E2["回退模型(可选)"]
    E3["免登录公共翻译"]
    T --> RT
    RT --> E1
    E1 -->|未配置或失败| E2
    E2 -->|未配置或失败| E3
  end
  O --> T
  H --> T
  X --> T
  L --> T
  DS --> T
  P --> T
  AD -.->|GET /config 没变则 304| CFG
  UI --> CFG
  UI --> R
  UI --> T
```

- **适配器只认网关。** 适配器不读配置文件,只做两件事:向 `GET /config` 要配置(带 `If-None-Match`,内容没变就是 304),向 `POST /translate`(或 `POST /translate/batch`)要译文。「什么该译、怎么显示、哪些链接可跳转」只在网关定义一次,所有宿主拿到同一份。网关地址默认 `http://127.0.0.1:18080`,环境变量 `BSC_GATEWAY_URL` 可改;页面注入 daemon 优先读 `TCN_GATEWAY_URL`。
- **引擎链逐档降级**:自有模型 → 回退模型 → 免登录公共翻译(微软 Edge / Google GTX,不需要密钥)。前两档的 `base_url` 留空就是零配置;每一档的结局都记进返回值的 `attempts`。
- **技术片段遮罩**:送翻译前把代码、路径、URL、`#issue` 这类标记换成占位符,译后还原并审计;守卫不过就换下一档,所以机翻不会把可跳转的标记改坏。
- **零污染**:端到端检查专门断言译文不在发给模型的历史里、不在落盘的会话记录里。

### 端点

| 端点 | 作用 |
|---|---|
| `POST /translate` | 译一段:请求 `{ text, plugin?, rid? }`;译出回 `{ zh, cached, rid, engine, ms, attempts }`,不需要译回 `{ zh: null, skip }`,译不出回 `{ zh: null, miss }` |
| `POST /translate/batch` | 译多段:请求 `{ texts, plugin?, rids? }`,回 `{ items }`,顺序保持 |
| `GET /config` | 下发 `policy` / `display` / `links` / `inject` 四个插件契约块,加 `config`(密钥打码)、`registry`、`version`;响应带 ETag |
| `PATCH /config` | 请求 `{ "set": { "display.mode": "zh_only" } }`:只接受注册表里的已知键,逐行写回 `config.json5` 并立即生效 |
| `GET /status` | 概览:网关版本 / 运行时间 / 地址、配置版本与路径、插件统计、缓存条数、记录统计 |
| `GET /plugins` · `PATCH /plugins/{name}` | 扫描插件目录里的 `tcn-plugin.json5` 清单(出厂七份随仓库自带);启停某个插件 —— 关掉的插件,网关拒绝它的翻译请求(403) |
| `GET /records` · `GET /records/search` · `GET /records/text/{key}` | 翻译记录列表、检索、按缓存键取原文与译文 |
| `GET /healthz` | `{ ok, protocol, version }` |
| `/ui` | 管理界面(静态资源编进二进制) |

请求不合法 400,超长 413,过载 429(带 `Retry-After`)。字段细节以 `docs/core-architecture.md` 与 `crates/tcn-gateway/src/http.rs` 为准。

## 快速开始

**macOS 用户可以不装工具链**:在 [Releases](https://github.com/embaobao/aiThink2cn/releases) 下载 `tcn-<版本>-macos-<架构>.dmg`,把 `tcn.app` 拖进「应用程序」双击即可——菜单栏多一个图标,网关和页面注入 daemon 都在后台跑,点「打开管理界面」就是 <http://127.0.0.1:18080/ui>,数据在 `~/Library/Application Support/tcn/`。登录自启在菜单里勾。自己打包:`python3 scripts/build_app.py`。

环境要求:

- **Rust 工具链(stable)**:构建网关;workspace 是 edition 2024。
- **Node ≥18 与 npm**:页面注入 daemon 和它的依赖(`ws`);`start.sh` 首跑自动 `npm install`。
- **Python 3**:钩子型适配器(Hermes / Codex / Claude Code)与安装向导,只用标准库;CI 跑 3.10–3.13。

```bash
git clone https://github.com/embaobao/aiThink2cn.git && cd aiThink2cn
cargo build --release -p tcn-gateway          # 产物 target/release/tcn-gateway
./start.sh                                    # 网关 :18080 + 页面注入 daemon(Ctrl+C 优雅退出)
```

网关起来后打开 <http://127.0.0.1:18080/ui>:概览、翻译、记录、插件、设置五个视图。然后把适配器装进你用的宿主:

```bash
python3 scripts/install.py                    # 列出各宿主的安装计划(默认 dry-run,不动任何文件)
python3 scripts/install.py --yes omp codex    # 加 --yes 才真的装(只装你用的);--uninstall 卸载
```

安装向导改到的每个已有文件先备份成 `.bsc-bak`,只增不删。页面注入型宿主(Orca / WorkBuddy)不用装插件,带调试端口冷启动即可:

```bash
open -a "Orca" --args --remote-debugging-port=9222
WORKBUDDY_REMOTE_DEBUGGING_PORT=9333 open -a WorkBuddy
```

**零配置即可用**:默认配置里 `translator.base_url` 为空(不用模型),`translator.free` 为 `true`(最后一档免登录公共翻译开着),不需要任何密钥。前提是能访问 `edge.microsoft.com` 和 `translate.googleapis.com`。想要更好的译文,在 `config.json5` 的 `translator` 段填 `base_url` / `model` / `api_key`,会优先用你的模型。

## 配置(`config.json5`)

配置是仓库根的 `config.json5`(JSON5,可写注释;环境变量 `TCN_CONFIG` 可指向别的路径)。文件不存在时网关用内置默认值,所以不建文件也能跑。要改就先生成一份带注释的完整默认配置:

```bash
./target/release/tcn-gateway --write-defaults config.json5   # 每个键都带说明;文件已存在则拒绝覆盖
./target/release/tcn-gateway --check                          # 只校验配置、不起服务;通过打印 config ok
```

| 段 | 管什么 | 默认要点 |
|---|---|---|
| `gateway` | 监听地址 | `127.0.0.1:18080`;改了要重启网关,并让适配器知道新地址 |
| `display` | 怎么显示 | `mode: bilingual`(`zh_only` / `off`)、`style: card`(`inline` / `compact`)、`translate_code: false`、`translate_thinking: true`、`max_chars: 2000`、`dsh_form: card`(`button` / `both` / `off`,只对 dsh 生效) |
| `policy` | 什么该译;只在网关定义一次 | `min_chars: 6`、`min_words: 2`、`han_run: 4`、`request_timeout_s: 8`、`max_chars: 8000` |
| `links` | 译文卡片上哪些快速跳转可用 | `enabled: true`、`providers: ["jump"]` |
| `inject` | 页面注入 daemon 的运行参数;它不读配置文件,只向网关要这一段 | `hosts`:Orca `http://127.0.0.1:9222`、WorkBuddy `http://127.0.0.1:9333`;`poll_interval_s: 2`;`log.dir: "logs"` |
| `scheduler` | 并发、队列、防抖、在途去重 | `max_concurrency: 8`、`queue_max: 256`、`debounce_ms: 400`、`single_flight: true` |
| `translator` | 引擎链与缓存 | 自有模型与回退模型的 `base_url` 为空;`free: true`;缓存 `data/translate-cache.db`,保留 30 天 |
| `records` | 翻译记录 | 目录 `records/`,`level: "info"`,单文件 10 MiB,保留 3 份 |

每个键的说明在注册表 `crates/tcn-gateway/src/registry.rs`;`--write-defaults` 生成的文件里就是这些注释。

**怎么生效:**

- **管理界面的「设置」页**(走 `PATCH /config`):改了立即生效,并逐行写回 `config.json5`,保留你的注释;非法值回 400,写盘前先确认改完还能解析。设置页的控件按 `/config` 里的 `registry` 自动生成(八个分组:网关 / 显示 / 快速跳转 / 页面注入 / 翻译策略 / 调度 / 翻译引擎 / 记录),密钥项打码成 `***`,`inject.hosts` 只在文件里改。保存要求 `config.json5` 已存在(没有文件回 400 `config file not found`)。
- **手改 `config.json5`**:重启网关后生效。网关只在启动时读文件,没有文件监听;监听地址、缓存库路径、记录目录本来就要重启才换。
- 两种情况适配器都不用重装:它们每次要用配置时带 `If-None-Match` 向 `GET /config` 要,`version`(配置内容哈希)变了才拿新值;页面注入 daemon 每 5 秒心跳比对一次,变了就重注入页面。
- 非法的枚举值退回默认,语法错误时网关启动失败并报出行号;`--check` 把这两类问题都报出来。

## 让 agent 管配置(MCP)

网关自带一个 MCP 服务器,把管理 API 包成 9 个工具。挂进 omp / Claude Code / Codex 之后,直接对 agent 说「把翻译模型换成 deepseek,key 是…」「停掉 omp 插件」「看看最近哪档引擎在失败」,它就能做——不读 README、不改文件,每步都有返回值可核:

| 工具 | 做什么 |
|---|---|
| `tcn_status` | 版本、运行时长、插件计数、引擎链(每档配了什么模型、最近 100 条的 ok / 失败 / 中位耗时)、最近一条 |
| `tcn_config_get` | 整份配置(密钥打码)+ 每个键的说明和取值范围;`key` 只看一个键;`group` 只看一个分组(`"policy"` 就是翻译策略),比整份短得多 |
| `tcn_config_set` | 改配置,立即生效并写回 `config.json5`。单个键 `key` + `value`;多个键一次改 `set: { "policy.min_words": 3, "policy.min_chars": 8 }`,要么全生效要么一个都不改。键不在注册表、类型不对会被拒并说清要什么;密钥可写不可读 |
| `tcn_plugins` / `tcn_plugin_toggle` | 列插件、启停 |
| `tcn_scripts` / `tcn_script_set` | 列脚本、启停 / 改参数 / 重载 |
| `tcn_records_search` | 在译过的原文 / 译文 / rid 里检索 |
| `tcn_translate` | 试译一段,返回译文、哪档译的、耗时、每档的尝试——用来验证刚改的配置真的生效 |

MCP 直接挂在网关上,是一个地址,和装在哪、源码在哪无关:

```bash
pi mcp add tcn --url http://127.0.0.1:18080/mcp                  # pi
claude mcp add --transport http tcn http://127.0.0.1:18080/mcp   # Claude Code
o2ctl mcp mount tcn --url http://127.0.0.1:18080/mcp             # omp
```

别的客户端填同一个地址(`{"type":"http","url":"http://127.0.0.1:18080/mcp"}`);设置页的「MCP 与应用」里每种客户端一行,复制就行。只会起子进程的客户端用 stdio 形态:`tcn-gateway mcp`(网关地址读 `TCN_GATEWAY_URL`,默认 `http://127.0.0.1:18080`)。

它跑在网关进程里,不起子进程、不多开端口;工具经回环调用管理端点,每次约 3 ms。只认本机的 `Host` 和 `Origin`(防 DNS 重绑定、防网页驱动 agent 的工具)。它管的只是配置、插件、脚本和记录——**不碰任何发往模型的内容**。

**翻译引擎不用手填**:设置页会检测本机的 Ollama 和 magpie,点一下把地址、密钥填进「自有模型」或「回退模型」,模型从下拉框里选(自动从网关的 `/models` 拉取;只认本机地址,远程的 API 自己填模型名)。

## 记录与检索

每次翻译(译出 / 跳过 / 失败)追加一条记录到 `records/records.jsonl`(`records.dir` 可配)。记录只存元数据:时间、`rid`、插件、引擎、耗时、是否命中缓存、每一档的结局、跳过原因。**原文与译文在缓存库**(`data/translate-cache.db`),记录用 `cache_key` 指过去;跳过 / 失败的条目额外留原文前 120 个字符。

```bash
curl -s 'http://127.0.0.1:18080/records?limit=50&with_text=1'   # 最近 50 条(上限 500),附原文与译文
curl -s 'http://127.0.0.1:18080/records?plugin=orca'            # 按插件筛选
curl -s 'http://127.0.0.1:18080/records/search?q=build'         # 在原文 / 译文 / rid / 插件 / 引擎里检索,新的在前
```

管理界面的「记录」视图是同一份数据:搜索框、按插件筛选、条数。「概览」看最近 100 条的统计(译文数、缓存命中率、P50 / P95 耗时)与最近一条;「翻译」视图可以试译一句,并看引擎链每一档的结局。

## 开发与检查

`checks/all.sh` 是全部离线自检:不联网、不需要真实宿主,本地与 CI 共用。

```bash
checks/all.sh          # 全部;通过打印 ALL CHECKS PASSED
checks/all.sh --fast   # 只跑不需要 Chrome 的
```

它跑:`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`;`checks/kit-sync.py`(三份 `_bsc_kit.py` 逐字节相同)及其 `--selftest`;`checks/dsh-demo/kit-test.js`(dsh 插件的纯函数:切段 / 预筛 / 截断);`checks/codex-hook.py`、`checks/claude-hook.py`、`checks/hermes-plugin.py`(钩子与插件契约,假网关);`checks/install-wizard.py`(安装向导:装 → 幂等 → 卸载,沙箱 HOME);`checks/omp-links.py`(需要 PATH 里有 bun,没有则跳过);`checks/orca-mockcdp.js`(daemon:假 CDP + 假网关);`checks/inject-sel.py` 与 `checks/orca-browser.js`(真实 Chrome 里的页面脚本与选择器,`--fast` 不跑)。

端到端检查驱动真实宿主:联网,但模型是本地假上游(不花模型额度),配置目录隔离在 `.work/` 下,不碰你自己的 `~/.omp`、`~/.hermes`、`~/.codex`、`~/.dsh`:

| 脚本 | 验证什么 | 需要 |
|---|---|---|
| `checks/omp-demo.sh` | 真实 omp TUI:译文出现、代码块原样、译文没进模型历史 | omp、tmux |
| `checks/omp-display.sh` | 显示 / 链接配置在真实 omp 里的渲染;断言在 `checks/omp-display-assert.py` | omp、tmux;要先过 `omp-demo.sh` |
| `checks/codex-demo.sh` | 真实 Codex TUI(隔离的 `CODEX_HOME`):`↳ Hook · 译文`、译文没进历史也没进落盘会话 | codex、tmux |
| `checks/hermes-demo.sh` | 真实 Hermes TUI(隔离的 `HERMES_HOME`):译文卡片出现;首次在沙箱里复制运行时(约 1.4 GB) | hermes、tmux |
| `checks/dsh-demo.sh` | 隔离的 `DSH_HOME` + 假模型 + 真实浏览器里译文卡出现 | dsh、Google Chrome、node ≥22 |
| `checks/ui-rust.js` | 管理界面在真实 headless Chrome + 真实网关里点遍各视图与设置页 | Chrome(`CHROME` 可指定路径) |

它们经 `checks/lib.sh` 的 `start_gateway` 起 release 构建的网关(`TCN_GATEWAY` 可换成别的二进制)。

CI(`.github/workflows/checks.yml`)三个作业:`rust`(stable:fmt / clippy / test)、`python`(3.10–3.13:适配器钩子检查)、`node`(18 / 20 / 22:语法检查、dsh 纯函数、mock CDP、真实 Chrome 里的页面脚本与选择器)。端到端依赖本机宿主,不进 CI。

## 目录结构

```text
aiThink2cn/
├── Cargo.toml · Cargo.lock     # Rust workspace,成员只有 crates/tcn-gateway
├── package.json                # npm workspaces:packages/orca-injector、packages/omp-bilingual
├── start.sh                    # 起网关 + 页面注入 daemon
├── config.json5                # 运行时配置(不入库;--write-defaults 生成)
├── plugins/                    # 出厂插件的七份清单(<name>/tcn-plugin.json5);网关写的启停状态不入库
├── crates/tcn-gateway/         # 翻译网关(Rust)
│   ├── src/                    # http.rs 端点 · config.rs 配置 · registry.rs 配置项注册表 · policy.rs 该不该译
│   │                           # router.rs 路由 / 去重 / 背压 · engine/ 引擎链 · mask.rs 遮罩 · guard.rs 守卫
│   │                           # cache.rs SQLite 缓存 · records.rs JSONL 记录 · plugins.rs + manifest.rs 插件清单
│   ├── tests/                  # 集成测试:协议契约、CLI、缓存键、各模块
│   └── ui/                     # 管理界面:index.html · ui.css · ui.js · nav.js(编进二进制)
├── packages/                   # 六个适配器目录(见上表)
├── checks/                     # 离线自检与端到端检查
├── scripts/install.py          # 安装向导
├── scripts/build_app.py        # 打 macOS 应用 tcn.app + DMG
├── apps/tcn-app/               # tcn.app 的壳(main.swift)与图标生成(gen_icon.swift)
└── docs/                       # 架构、运行架构、界面规格
```

运行时还会生成 `data/`(缓存库)、`records/`(记录)、`logs/`(daemon 日志),三者与 `config.json5` 一样不入库。

## 已知限制

- 机翻质量是公共翻译的水平;想要更好的译文,在 `translator` 段配自己的模型。
- Hermes 是**一张整卡**,不逐段穿插;Codex 与 Claude Code 只在**整回合结束时**触发、只译最后一条回答;Codex 的思考内容是加密的,拿不到。
- Orca / WorkBuddy 依赖 CDP 注入:要带调试端口冷启动;WorkBuddy 的页面选择器没有在真实页面上核实过。
- 免登录翻译依赖公共接口的可用性;全部通道都失败时网关回 `{ zh: null, miss }`,插件不显示译文、不重试。

## 延伸阅读

- [`AGENTS.md`](AGENTS.md):仓库指南——架构、代码约定、宿主契约。
- [`docs/core-architecture.md`](docs/core-architecture.md):核心架构与协议(端点、请求 / 返回语义、路由、引擎链、记录)。
- [`docs/architecture-runtime.md`](docs/architecture-runtime.md):运行架构——配置、插件生命周期、闭环。
- [`docs/ui-spec-magpie.md`](docs/ui-spec-magpie.md):管理界面的界面规格。
- [`PRODUCT.md`](PRODUCT.md):产品定位与原则。

## 社区

参与前请读 [行为准则](CODE_OF_CONDUCT.md)(Contributor Covenant 2.1);安全问题请走[私密报告通道](SECURITY.md),不要开公开 issue。

## 许可证

[MIT](LICENSE)。免登录翻译通道移植自 [WhiteBr1ck/agy-powertools](https://github.com/WhiteBr1ck/agy-powertools)(MIT);管理界面的外壳与导航动效移植自 [yetone/magpie](https://github.com/yetone/magpie)(MIT)。归属与原始许可全文见 [NOTICE](NOTICE)。
