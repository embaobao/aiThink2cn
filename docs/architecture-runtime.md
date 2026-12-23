# tcn 运行架构:用户配置、插件生命周期、闭环

> 状态:本文按现状描述(`crates/tcn-gateway`)。已实施的部分按本文;未实施的部分在文末 §6 列出,每条附现状替代物。
> 产品事实见 [PRODUCT.md](../PRODUCT.md)。

## 0. 一句话

tcn = **一个翻译核心(Rust 单二进制 `tcn-gateway`)+ 七个插件(每个 agent 一个)+ 一个管理界面**。核心只管翻译,其余都是插件。译文永不进入模型上下文。

## 1. 用户级配置:目录与配置文件

### 1.1 目录布局

没有统一的家目录。所有可写路径都从**配置文件所在目录**出发(相对路径相对它解析,`http.rs` 的 `resolve_relative_paths`):

```
<配置文件所在目录>/
├── config.json5              # 配置(可选;没有就用内置默认值)
├── plugins/                  # 插件清单,每个插件一个子目录
│   ├── omp/tcn-plugin.json5
│   ├── codex/tcn-plugin.json5
│   └── plugins.state.json    # 被显式关掉的插件(重启后仍是关着的)
├── data/translate-cache.db   # SQLite 缓存:原文 ↔ 译文(translator.cache_path)
├── records/records.jsonl     # 翻译记录:每条译文的来历(records.dir)
└── logs/daemon.log           # 页面注入 daemon 的日志(inject.log.dir)
```

| 路径 | 怎么定 |
|---|---|
| 配置文件 | 环境变量 `TCN_CONFIG`;默认工作目录下的 `config.json5` |
| 插件目录 | 环境变量 `TCN_PLUGINS`;默认配置文件所在目录下的 `plugins/` |
| 缓存库 | `translator.cache_path`(默认 `data/translate-cache.db`) |
| 记录目录 | `records.dir`(默认 `records`) |
| daemon 日志 | `inject.log.dir`(默认 `logs`) |

**规矩**:网关只写上面这几处。往宿主目录写文件的只有 `scripts/install.py`(见 §2.2)。

### 1.2 配置文件:`config.json5`

为什么是 JSON5:能写 `//` 注释(用户理解每个键靠它)、尾逗号、无引号键;Rust(`json5` crate)、Node、Bun 都能解析。

生成一份带注释的完整默认配置(44 个键,每个键的说明来自注册表 `registry.rs`;已存在的文件不覆盖):

```
./target/release/tcn-gateway --write-defaults config.json5
```

默认值(`config.rs` 的 `defaults()`),按段:

| 段 | 键与默认值 |
|---|---|
| `gateway` | `host: "127.0.0.1"`,`port: 18080` |
| `display` | `mode: "bilingual"`(`bilingual` / `zh_only` / `off`),`style: "card"`(`card` / `inline` / `compact`),`translate_code: false`,`translate_thinking: true`,`max_chars: 2000`,`dsh_form: "card"`(`card` / `button` / `both` / `off`,只对 dsh 生效) |
| `policy` | `min_chars: 6`,`min_words: 2`,`han_run: 4`,`word_run: 3`,`request_timeout_s: 8`,`element_min_chars: 12`,`max_chars: 8000` |
| `links` | `enabled: true`,`providers: ["jump"]` |
| `inject` | `hosts`(Orca `http://127.0.0.1:9222`、WorkBuddy `http://127.0.0.1:9333`),`poll_interval_s: 2`,`log: { dir: "logs", level: "info", max_bytes: 2000000, backup_count: 5 }` |
| `scheduler` | `max_concurrency: 8`,`max_inflight_per_plugin: 4`,`queue_max: 256`,`debounce_ms: 400`,`single_flight: true` |
| `translator` | `base_url: ""`,`model: ""`,`api_key: ""`,`timeout_s: 8`,`free: true`,`free_timeout_s: 8`,`cache_ttl_days: 30`,`cache_path: "data/translate-cache.db"`,`fallback: { base_url: "", model: "", api_key: "" }` |
| `records` | `dir: "records"`,`level: "info"`,`max_bytes: 10485760`,`backup_count: 3` |

`scheduler.max_inflight_per_plugin` 与 `scheduler.debounce_ms` 只是配置键,网关的调度逻辑不读它们(见 §6)。

**读取规则**(`config.rs`):

- 文件不存在 → 全部默认值,正常启动。
- 缺的键补默认值;多出来的键忽略。
- 枚举写错(`display.mode` / `display.style`)→ 退回默认值继续跑;`--check` 会把它报出来。
- 语法 / 类型错误 → 启动失败,错误带行号和列号。
- 负数、零、越界 → 不阻止启动;`--check` 集中报告(`validate`)。

**校验**(只校验、不启动):

```
./target/release/tcn-gateway --check
```

**写回规则**(管理界面设置页 → `PATCH /config`,`http.rs`):

- **按行改写**(`rewrite_config_lines`):只换目标键的值,注释、空行、顺序、行尾逗号都不动。
- 文件里没有的键:加进对应的段,段不存在就建;文件写得过于紧凑(全在一行)没法插行 → 400,并提示用 `--write-defaults` 生成新文件再拷值。
- 写盘前先把改完的文本解析一遍,解析失败 → 400,文件不动。
- 密钥类键(`translator.api_key` 等)PATCH 里送 `"***"` 表示不改。
- 生效:写回后立即重载,不用重启。只改策略 / 显示不重建引擎;改了 `translator.*` 的引擎字段才重建(`engine::config_changes_engines`)。`gateway.host` / `gateway.port` 改了要重启——监听地址只在启动时绑定。
- 手工编辑文件后也要重启:网关不监听文件变化(见 §6)。

### 1.3 日常使用

| 想做什么 | 现在怎么做 |
|---|---|
| 起网关 + 页面注入 daemon | `./start.sh`(首跑自动 `cargo build --release` 与 `npm install`) |
| 只起网关 | `./target/release/tcn-gateway` |
| 改配置 | 管理界面设置页(`PATCH /config`,立即生效);或直接编辑 `config.json5` 后重启 |
| 校验配置 | `./target/release/tcn-gateway --check` |
| 看状态 | 管理界面概览页 / `GET /status` |
| 查译文 | 管理界面记录页 / `GET /records/search?q=<关键词>` |
| 启停插件 | 管理界面插件页 / `PATCH /plugins/{name}` |
| 装适配器 | `python3 scripts/install.py`(默认只打印计划,`--yes` 才写) |
| 卸载适配器 | `python3 scripts/install.py --yes --uninstall <宿主…>` |
| 看日志 | 网关与 daemon 的输出都在 `./start.sh` 的终端;daemon 另写 `logs/daemon.log` |

## 2. 插件:运行时与生命周期

### 2.1 关键事实

**tcn 不运行插件。** 每个插件活在它宿主自己的进程 / 页面里,由宿主拉起和回收:

| 插件 | 运行在 | 谁拉起 | 活多久 | 怎么更新 |
|---|---|---|---|---|
| omp | omp 进程 | omp | 随会话 | 重开会话(link 形式安装,改源码即生效) |
| codex / claude | 独立进程 | 宿主每回合 | 单次钩子 | 下一回合 |
| hermes | Hermes 进程 | Hermes | 随会话 | 重启 Hermes |
| dsh | 浏览器页面 | dsh | 随页面 | 刷新页面(link 形式安装) |
| orca / workbuddy | 宿主页面 | **tcn 的 daemon 注入** | 随页面;页面重载后 daemon 重注 | daemon 检测到 `inject.js` 或网关配置版本变化即重注 |

所以 tcn 对插件能做的只有三件事:**登记**(插件目录里有什么)、**核对**(清单合不合法、版本对不对)、**启停**(关掉的插件,网关拒绝它的翻译请求,回 403)。它不探测宿主目录,不知道插件装没装、通不通(见 §6)。

### 2.2 安装 = 把文件放到宿主认的位置

每个宿主认的位置不同,这是宿主的规矩,tcn 照做。`scripts/install.py` 按这张表干活:默认 dry-run,`--yes` 才写;改已有文件先备份成 `<文件>.bsc-bak`;只增不删别人的东西;任何一步失败就停下并说明做到哪了。

| 插件 | 放哪 | 怎么登记 | 需要用户本人做的 |
|---|---|---|---|
| omp | `packages/omp-bilingual`(link 形式,写 `~/.omp/plugins/`) | `omp install <目录>` | — |
| pi | 同一份 `packages/omp-bilingual`(本机路径) | `pi install <目录>`(登记到 `~/.pi/agent/settings.json` 的 `packages`) | — |
| codex | `~/.codex/bsc-bilingual/` 两个文件(`stop_hook.py`、`_bsc_kit.py`) | 并进 `~/.codex/hooks.json` 的 `Stop`(只增不删) | 在 Codex 里 `/hooks` 信任这个钩子 |
| claude | `packages/claude-bilingual` | `claude plugin marketplace add <目录>` + `claude plugin install tcn@tcn` | — |
| hermes | `~/.hermes/plugins/hermes-bilingual/` | `hermes plugins enable hermes-bilingual` | 交互终端里授予 `conversation.cards` |
| dsh | `packages/dsh-bilingual`(link 形式) | `dsh plugin --profile <p> add <目录>` + 激活条目追加到 `~/.dsh/profiles/<p>/cordis.patch.yml` | — |
| orca | (无文件) | daemon 轮询 CDP 端口 | `open -a "Orca" --args --remote-debugging-port=9222` |
| workbuddy | (无文件) | 同上 | `WORKBUDDY_REMOTE_DEBUGGING_PORT=9333 open -a WorkBuddy` |

### 2.3 插件清单:`tcn-plugin.json5`

每个插件一份清单,放在插件目录下的 `<name>/tcn-plugin.json5`。它是网关看插件的**唯一**依据——加一个插件 = 加一份清单,不改核心代码。

```json5
{
  name: "omp",
  version: "0.1.0",
  host: "omp",                  // 宿主
  engine: "^0.2",               // 内核版本范围,如 "^0.2" 或 ">=0.2.0 <0.3"
  protocol: 1,                  // 说的协议版本
  translate: { mode: "stream" }, // batch | stream | scan,默认 batch
}
```

| 字段 | 必填 | 规则 |
|---|---|---|
| `name` | 是 | `[a-z0-9][a-z0-9_-]{0,31}`;**必须等于目录名**(装进去的路径和请求里的 `plugin` 字段要对得上) |
| `version` | 是 | `major.minor.patch` |
| `host` | 是 | 宿主名 |
| `engine` | 是 | 版本范围 |
| `protocol` | 是 | 正整数 |
| `translate.mode` | 否 | `batch` / `stream` / `scan`,默认 `batch`;写错是错,不猜 |

清单坏了插件也不会从表里消失:`GET /plugins` 照样列出它,状态 `invalid`,`problem` 带原因。

启停状态单独落在插件目录的 `plugins.state.json`:只记被显式关掉的插件;文件坏了当作全开。

出厂的七份清单随仓库自带,放在默认插件目录 `plugins/<name>/tcn-plugin.json5`,所以干净检出下 `GET /plugins` 就是七条 ready。没有安装清单的命令(见 §6):第三方清单手工放进插件目录。

### 2.4 状态机

网关眼里每个插件只有四个状态(`plugins.rs` 的 `PluginState`),每次 `GET /plugins` / `GET /status` 扫描插件目录时现算:

```mermaid
stateDiagram-v2
    [*] --> ready: 清单能解析、目录名等于 name、engine 与 protocol 对得上
    [*] --> incompatible: engine 范围或 protocol 对不上
    [*] --> invalid: 清单解析不了 / 目录名对不上
    ready --> disabled: PATCH /plugins/{name} { enabled: false }
    disabled --> ready: PATCH /plugins/{name} { enabled: true }
```

| 状态 | 含义 | `problem` |
|---|---|---|
| `ready` | 装了、核对通过 | 无 |
| `incompatible` | 版本 / 协议对不上 | 人能读的原因,带修法:`plugin "omp" needs engine ^0.2, this tcn is 0.1.4 — upgrade tcn` |
| `invalid` | 清单解析不了或自相矛盾 | 原因(语法错误带行号) |
| `disabled` | 被用户关了 | 无;先看启停,再看清单,所以关着的插件不再报不兼容。它的 `/translate`、`/translate/batch` 一律 403 `plugin disabled`,重新打开即恢复 |

`GET /plugins` 另给一个 `doctor` 汇总:四种状态各多少个,`all_good` = 没有 `incompatible` 也没有 `invalid`。这就是「哪个插件不兼容」的出处;管理界面插件页画的是同一份数据。

### 2.5 运行时:插件和核心怎么交互

**只有一条通道:HTTP。** 插件不 import 核心的代码,不共享内存。

```
插件启动 / 每回合 ──→ GET /config(带 If-None-Match)──→ 拿到策略 + 自己的配置
                                                      │  304 = 没变,复用
有文本要译 ────────→ POST /translate 或 /translate/batch ──→ { zh, cached, rid, engine, ms, … }
                                                      │
管理界面改配置 ──→ PATCH /config 写回并重载 ─→ version 变 ─→ 插件下次 GET /config 拿到新值
```

**契约(4 个端点,插件只依赖这些)**:

| 端点 | 用途 | 谁用 |
|---|---|---|
| `GET /config` | 下发策略 / 显示 / 跳转 / 注入四块契约 + 配置与注册表 | 全部 7 个(Orca / WorkBuddy 由 daemon 代取) |
| `POST /translate` | 单段 | omp、Orca / WorkBuddy 页面脚本 |
| `POST /translate/batch` | 多段并发,顺序与输入一致 | Codex、Claude、Hermes、dsh |
| `GET /healthz` | 探活,`{ ok, protocol, version }` | 管理界面、`./start.sh`、检查脚本 |

**`rid` 规约**:插件发的每个请求带 `rid`,格式 `<插件名>-<类型>-<序号>`,如 `omp-text-3`。网关原样回显并记进翻译记录——这是「谁用了翻译」能追溯的唯一依据。`plugin` 字段可省略:网关从 `rid` 前缀推断归因,但只认插件目录里真有清单的名字;推不出就留空,不让翻译请求失败。没带 `rid` 时网关生成 `gw-<序号>`。协议细节见 `docs/core-architecture.md` §1。

**零污染**:插件只读宿主的消息、只往显示层写。不碰模型请求、不写会话记录。这条无法靠测试穷举,靠结构保证——插件代码里没有任何往输入框派发或改写消息数据的路径。

## 3. 闭环:配置、记录、清理

### 3.1 配置的一生

```
--write-defaults 生成模板 ─→ 用户编辑(改完重启)或界面改(PATCH /config,立即重载)
                                      │
                                      └─→ 插件下一轮 GET /config 拿到新值
```

| 事件 | 发生什么 |
|---|---|
| 启动 | 读 `config.json5`;不存在用默认值;语法错 → 报行列号后退出 |
| 界面改(`PATCH /config`) | 校验值 → 按行改写 → 写前解析 → 写盘 → 重载;改了引擎字段才重建引擎链;响应带新的 `version` 与 `ETag` |
| 手工编辑文件 | 不生效,直到重启(没有文件监听) |
| 版本升级带来新键 | 文件里没有的键用默认值;界面上改它时 PATCH 会把它加进文件;要带注释的完整版就 `--write-defaults` 生成新文件手工拷值 |

### 3.2 记录的一生(一份 JSONL)

| 文件 | 记什么 | 谁写 | 谁读 |
|---|---|---|---|
| `records/records.jsonl` | **每条翻译的元数据**:谁发起、哪档引擎、每档试了多久、结局 | 网关 | 管理界面概览 / 记录页、`GET /records`、`GET /records/search`、`GET /status` |

网关没有运行日志文件:启动打一行 `tcn-gateway listening on http://<addr>` 到 stdout,之后的告警也只在 stderr(`tracing`)。

翻译记录的一行(`records.rs` 的 `Record`):

```jsonl
{"ts":1797900000.123,"rid":"omp-text-3","plugin":"omp","engine":"free","ms":2140,"cached":false,"chars":63,"quality":{"placeholders_ok":true,"refusal":false,"changed":true},"attempts":[{"engine":"free","ms":2140,"result":"ok"}],"cache_key":"<sha256 十六进制>","outcome":{"kind":"ok"}}
```

| 字段 | 取值 |
|---|---|
| `engine` | 胜出的那一档:`openai`(自有)/ `fallback` / `free`;命中缓存是 `cache`;没译是 `none` |
| `attempts[]` | 每档一次:`engine`、`ms`、`result`(`ok` / `timeout` / `error:<上游错误>` / `rejected:<原因>`) |
| `outcome` | `{"kind":"ok"}` / `{"kind":"skip","reason":"short" | "already_zh" | "no_latin_words" | "too_long"}` / `{"kind":"miss","reason":"<最后一档的 result>"}` |
| `quality` | `changed`:译文去空白后不等于原文;`placeholders_ok` 恒为 `true`、`refusal` 恒为 `false`——守卫不过的候选到不了记录 |
| `cache_key` | 指向缓存库的键,译出来的条目才有;界面靠它去缓存库取「原文 → 译文」 |
| `src_head` | 原文前 ≤ 120 个字符,**只在跳过 / 失败时记**(它们没有缓存键可指) |

**隐私**:记录里没有原文和译文,它们只在缓存库(`data/translate-cache.db` 的 `src` / `zh` 列),只存本机、不上传。唯一的例外是跳过 / 失败条目的 `src_head`。没有开关可以关掉它(见 §6)。

### 3.3 清理

| 对象 | 现状 |
|---|---|
| `records.jsonl` | 每次写入前判断:再加这一行会超过 `records.max_bytes`(默认 10 MiB)→ 轮转成 `.1`,旧的往后挪,超过 `records.backup_count`(默认 3)份的删掉;`backup_count = 0` 时直接删。没有按天数的保留策略,也没有手动轮转的命令 |
| 缓存库 | 读时判过期:`created` 早于 `translator.cache_ttl_days`(默认 30 天)的条目当作不存在。没有启动时清理、没有大小上限、没有 `VACUUM`;`Cache::prune` / `Cache::clear` 有实现但没有调用方 |
| daemon 日志 | 按 `inject.log.*` 由 daemon 自己轮转 |

**启动时不做任何清理。**

### 3.4 体检

| 想知道 | 看哪里 |
|---|---|
| 配置能解析吗 | `./target/release/tcn-gateway --check`(报全部问题,带键名);语法错带行列号 |
| 插件都兼容吗 | `GET /plugins` 的 `doctor` 块 / 管理界面插件页 |
| 网关在跑吗、跑了多久、用的哪份配置 | `GET /status` / 概览页 |
| 译文通不通 | 概览页最近一条、`overview` 的 `p50_ms` / `p95_ms`;或「翻译」视图试译 |
| 缓存多少条、记录多少条 | `GET /status` 的 `cache.entries`、`records.count` |

没有 `tcn doctor` 这条命令,也没有试译自检、日志告警扫描、新版本检查(见 §6)。

## 4. 升级与卸载

| 做什么 | 现在 |
|---|---|
| 升级网关 | `cargo build --release -p tcn-gateway` 重新构建,重启 `./start.sh`(`./start.sh` 发现二进制不在会自动构建)。没有下载、原子替换、旧版本保留、失败回滚 |
| 卸载适配器 | `python3 scripts/install.py --yes --uninstall <宿主…>`:只删自己的文件和登记(从 `hooks.json` 里只删自己那一项),改已有文件前备份 `.bsc-bak` |
| 彻底移除 | 没有 `--purge`:卸完适配器后,手动删配置文件所在目录下的 `data/`、`records/`、`logs/`、`plugins/`;各宿主目录里的 `.bsc-bak` 也由用户自己决定留不留 |

## 5. 两种使用方式,同一套数据

| 方式 | 给谁 | 怎么工作 |
|---|---|---|
| **HTTP API** | 写脚本的人 | `GET /config`、`POST /translate`、`GET /status`、`GET /records` 等,协议见 `docs/core-architecture.md` §1 |
| **界面** `/ui` | 想点按钮的人 | 同一套 API,浏览器里(概览 / 翻译 / 记录 / 插件 / 设置五个视图,编进二进制) |

两者等价:界面按钮背后就是这些 API。CLI 子命令(`tcn …`)和 `SKILL.md` 没有做,见 §6。

## 6. 未实现

下表每条都是本文旧版写成计划、但代码里没有的能力。「现状」一列是现在怎么达到同样的目的。

| 能力 | 现状 |
|---|---|
| `tcn init`:建 `~/.tcn`、写模板、扫描本机 agent、起网关、试译自检 | `./target/release/tcn-gateway --write-defaults config.json5` 生成带注释配置;缓存 / 记录目录在打开时自动建;`./start.sh` 起服务;不扫描本机宿主 |
| `TCN_HOME` 与 `~/.tcn` 统一目录、`run/tcn.pid`、`backups/`、`bin/tcn-<旧版本>` | 数据落在配置文件所在目录(§1.1);没有 pid 文件、没有备份目录、没有旧版本二进制 |
| `tcn install <插件…>` / `tcn uninstall` | `python3 scripts/install.py`(`--yes` 才写;`--uninstall` 卸载) |
| `tcn status` / `tcn doctor` | `GET /status`、`GET /plugins`(含 `doctor` 块)、`./target/release/tcn-gateway --check`、管理界面概览与插件页 |
| `tcn logs` / `tcn logs --rotate` | 网关日志只在终端 stdout;daemon 日志在 `logs/daemon.log` |
| `tcn search` / `tcn records` / `tcn records --purge` | `GET /records`、`GET /records/search?q=`、管理界面记录页;记录只按大小轮转,没有 purge |
| `tcn cache clear` / `tcn cache stats` | 没有;`Cache::clear` 有实现但没有端点和命令;条目数看 `GET /status` 的 `cache.entries` |
| `tcn config rollback`、配置写前备份(保留 20 份)、新键追加并标注来源 | `PATCH /config` 写盘前只做解析校验,不备份;新键由 PATCH 直接加进对应段 |
| 配置文件监听热重载(手工编辑保存即生效) | 没做。网关只在启动时和 `PATCH /config` 时重新加载配置;手工改完要重启 |
| 运行日志 `logs/tcn.jsonl`(启动、`config.invalid`、请求失败、告警,自动轮转) | 网关日志只在 stdout / stderr;记录目录里只有 `records.jsonl` |
| 启动时清理(过期缓存、旧日志、旧备份) | 不做。记录按 `records.max_bytes` / `backup_count` 轮转;缓存按 `cache_ttl_days` 读时判过期;`Cache::prune` 没有调用方 |
| 缓存库 50 MB 上限 + `VACUUM` | 没有 |
| `records.keep_src_zh` 开关 | 记录从不写原文 / 译文;跳过 / 失败条目固定留 ≤ 120 字符的 `src_head`,关不掉 |
| 插件清单的安装流程(`tcn install` 之类) | 出厂七份清单随仓库自带(`plugins/<name>/`);第三方清单手工放进 `<配置目录>/plugins/<name>/` |
| 清单字段 `kind` / `capabilities` / `install` / `detect` / `manual` / `config` | 清单只有 `name` / `version` / `host` / `engine` / `protocol` / `translate.mode`;「需要用户本人做」的步骤由 `scripts/install.py` 在终端里提示 |
| 插件状态「未安装 / 已安装 / 需确认 / 失联」(探测宿主目录、信任状态) | 只有 `ready` / `incompatible` / `invalid` / `disabled`;网关不读宿主目录 |
| `tcn upgrade`(下载、原子替换、回滚) | 重新 `cargo build --release`;没有回滚 |
| `tcn uninstall --purge`(卸全部、停网关、问一次、删目录) | `python3 scripts/install.py --yes --uninstall <宿主…>` 只卸适配器;网关数据目录与 `.bsc-bak` 手动处理 |
| CLI 子命令整体(`tcn …` 直接调 HTTP API) | 二进制只有 `--check` 与 `--write-defaults`;其余用 HTTP API 或界面 |
| `SKILL.md`(agent 照着装) | 没有;agent 要装适配器只能照各 `packages/*/README.md` 或直接调 `scripts/install.py` |
| `tcn doctor` 里的试译、近期告警、新版本检查 | 试译用管理界面「翻译」视图;告警与新版本检查没有 |
