# tcn 核心架构与协议

> **核心层守住四件事**：路由、插件管理、翻译服务、记录分析。
> 翻译这件事的全部——高并发、高可用地翻，翻了有据可查——都在这一层。
> 显示效果、DOM 选择器、终端样式**不在核心**，是插件自己的事。
>
> 状态：本文按现状描述，代码在 `crates/tcn-gateway/src/`。每一节都对照过代码；没做的能力在 §8 列出。

## 0. 一张图

```mermaid
flowchart TB
    subgraph plugins["插件（各自的宿主进程里）"]
        P1["omp"]; P2["Codex"]; P3["Claude"]; P4["Hermes"]; P5["dsh"]; P6["Orca"]; P7["WorkBuddy"]
    end

    subgraph core["tcn 核心（一个进程）"]
        direction TB
        R["① 路由<br/>限长 → 策略 → 缓存 → 去重"]
        T["③ 翻译服务<br/>遮罩 → 引擎链 → 完整性"]
        M["② 插件管理<br/>扫描清单 · 版本核对 · 状态 · 启停"]
        A["④ 记录分析<br/>检索 · 统计"]
        C[("缓存 SQLite")]
        L[("记录 JSONL")]
    end

    subgraph engines["引擎"]
        E1["自有模型"]; E2["回退模型"]; E3["免登录 Edge / Google"]
    end

    P1 & P2 & P3 & P4 & P5 & P6 & P7 -- "协议 1" --> R
    R --> T --> E1 & E2 & E3
    R -.-> C
    T -.-> C
    M -.-> P1
    R & T --> A
    A --> L
```

**边界**：插件经**协议**和核心说话，核心经**协议**和引擎说话。插件不在核心进程里，引擎也不在。

## 1. 协议（插件 ↔ 核心）

### 1.1 端点

插件契约（四个，插件只依赖这些）：

| 端点 | 方法 | 用途 |
|---|---|---|
| `/translate` | POST | 单段（omp、Orca / WorkBuddy 页面脚本用） |
| `/translate/batch` | POST | 多段并发，顺序与输入一致（**回答结束型插件用它**：Codex、Claude、Hermes、dsh） |
| `/config` | GET | 下发策略 / 显示 / 跳转 / 注入四块契约 + 配置与注册表（带 ETag） |
| `/healthz` | GET | `{ ok, protocol, version }`，`Cache-Control: no-store` |

管理端点（管理界面用，插件不依赖）：

| 端点 | 方法 | 用途 |
|---|---|---|
| `/config` | PATCH | 改配置并写回文件，见 §1.5 |
| `/status` | GET | 概览：网关版本 / 协议 / 运行时长 / 地址、配置版本与路径、插件计数、缓存与记录条数、最近 100 条的统计 |
| `/plugins` | GET | 注册表：每个插件的状态 + `doctor` 汇总 |
| `/plugins/{name}` | PATCH | 启停 `{ "enabled": bool }`，落盘 `plugins.state.json`；不认识的插件 → 404；关掉后该插件的 `/translate`、`/translate/batch` 一律 403 `{ "error": "plugin disabled" }` |
| `/scripts` | GET | 网关脚本列表（§4.3）：每个脚本的启停 / 钩子 / 参数 / 最近一次错误，加目录与限额 |
| `/scripts/{name}` | PATCH | `{ "enabled"?: bool, "options"?: object }`，立即生效并落盘 `middleware.state.json`；不认识 → 404；参数不是对象 → 400 |
| `/scripts/{name}/reload` | POST | 立刻重读脚本文件（文件改动本来 1 秒内自动生效） |
| `/mcp` | POST / GET / DELETE | MCP（Streamable HTTP，§1.6）：客户端只要一个地址 |
| `/engines/discover` | GET | 探测本机的 Ollama / magpie 并列出各自的模型（§1.7） |
| `/engines/models` | GET | `?url=` 列一个本机 base_url 的模型（§1.7） |
| `/app` | PATCH | `{ "launchAtLogin": bool }` → 202，由 tcn.app 在心跳里应用（§1.8） |
| `/records` | GET | `plugin` 按插件过滤（`plugin=scripts` = curl / SDK 直接调接口的请求，§4.3）；`limit` 默认 50、上限 500；`with_text=1` 每条附上原文 / 译文（从缓存库取）；`by_client` 按客户端库计数 |
| `/records/search` | GET | `q`（必填，空 → 400）在 rid / 插件 / 引擎以及缓存库的原文 / 译文里检索；`limit` 默认 20、上限 500 |
| `/records/text/{key}` | GET | 按缓存键取 `{ src, zh }`；不在缓存 → 404 |
| `/ui`、`/ui/`、`/ui.css`、`/ui.js`、`/ui.nav.js` | GET | 管理界面（编进二进制，`Cache-Control: no-store`） |

跨源：在浏览器里跑的插件（dsh、Orca / WorkBuddy 的页面脚本）与网关不同源，所以 CORS 来源放开到任意（网关只监听本机回环）；允许 `POST` / `GET` / `PATCH`；请求头允许 `Content-Type`、`If-None-Match`；`ETag` 显式暴露给跨源脚本；预检 `OPTIONS` 由 CORS 层应答 204。未知路径 → 404 + JSON `{ "error": "not found" }`。

### 1.2 翻译请求

```json
POST /translate
{ "plugin": "codex", "text": "<段>", "rid": "codex-a1.1" }

→ 200
{ "rid": "codex-a1.1", "zh": "…", "cached": false, "engine": "free", "ms": 2450,
  "attempts": [ { "engine": "free", "ms": 2450, "result": "ok" } ] }
```

```json
POST /translate/batch
{ "plugin": "codex", "texts": ["<段1>", "<段2>"], "rids": ["codex-a1.1", "codex-a1.2"] }

→ 200
{ "items": [
  { "rid": "codex-a1.1", "zh": "…", "cached": false, "engine": "free", "ms": 2450, "attempts": [ … ] },
  { "rid": "codex-a1.2", "zh": null, "cached": false, "skip": "already_zh" } ] }
```

**响应里每个条目带三样东西**：译文、**谁译的**（`engine`）、**多久**（`ms`）。没译的带 `skip` 或 `miss` 的原因——插件不用猜。`skip` / `miss` / `engine` / `ms` / `attempts` 只在有的时候出现；命中缓存的条目只有 `zh` 和 `cached: true`。

| 字段 | 必填 | 约束 |
|---|---|---|
| `plugin` | 否 | `[a-z0-9][a-z0-9_-]{0,31}`，不合法 → 400，**不清洗**。给了就用它；没给就从 `rid` 前缀推断，且只认插件目录里真有清单的名字；推不出留空。**不在注册表里不是错误**——没有 401，归因缺了只是「未知」，不让翻译请求失败 |
| `text` / `texts` | 是 | `text` 去空白后为空 → 400；`texts` 不是数组 → 400。每段字符数 > `policy.max_chars`（默认 8000）：单段端点 → 413；批量端点 → 该条 `skip: "too_long"`，整体仍 200 |
| `rid` / `rids` | 否 | 单段：超过 64 字符截断。批量：必须与 `texts` 等长，否则 400。没给时网关生成 `gw-<序号>` |
| 请求体 | — | 不是合法 JSON → 400 |

### 1.3 返回语义

| 情况 | HTTP | 条目 | 插件做什么 |
|---|---|---|---|
| 译出 | 200 | `zh` 非空 | 显示 |
| 不需要译 | 200 | `zh: null, skip: short` / `already_zh` / `no_latin_words` | 不显示，**不重试** |
| 译不出 | 200 | `zh: null, miss: <最后一档的结果>`，`attempts` 带每一档 | 不显示，**不重试**（引擎链都试过了） |
| 请求不合法 | 400 | `{ "error": "…" }` | 修请求 |
| 段太长 | 413 | `{ "error": "text too long" }`（仅单段端点） | 截断或拆段 |
| 网关过载 | 429 | `{ "error": "overloaded" }` + `Retry-After: 1` | 放弃这段 |
| 插件被关掉 | 403 | `{ "error": "plugin disabled", "plugin": "<名字>" }`（只拦已登记且在插件页被关掉的插件；单段、批量都拦） | 不显示，**不重试** |
| 路径不存在 | 404 | `{ "error": "not found" }` | — |

`miss` 的取值是最后一档的 `result`：`timeout` / `error:<上游错误>` / `rejected:<原因>`（如 `placeholder_left`）；一档引擎都没配 → `no_engine`。批量端点里某个任务 panic → 该条 `miss: "internal_error"`（release 构建配置了 `panic = "abort"`，这种情况实际会是进程退出）。

### 1.4 协议版本：清单声明依赖的内核版本

```json5
// <插件目录>/<name>/tcn-plugin.json5
{ name: "codex", version: "0.1.0", host: "codex", engine: ">=0.2.0 <0.3", protocol: 1, translate: { mode: "batch" } }
```

| 字段 | 必填 | 规则 |
|---|---|---|
| `name` | 是 | `[a-z0-9][a-z0-9_-]{0,31}`，必须等于目录名 |
| `version` | 是 | `major.minor.patch` |
| `host` | 是 | 宿主名 |
| `engine` | 是 | 版本范围（`^0.2` 或 `>=0.2.0 <0.3`） |
| `protocol` | 是 | 正整数 |
| `translate.mode` | 否 | `batch` / `stream` / `scan`，默认 `batch`；写别的值是错，不猜 |

**核对在网关侧做**：扫描插件目录时（`plugins.rs` 的 `Plugin::check` → `Manifest::check_against`）拿网关版本和 `http.rs` 的 `PROTOCOL` 核对每份清单。对不上 → 该插件 `incompatible`，原因带修法（`plugin "codex" needs engine >=0.2.0 <0.3, this tcn is 0.1.4 — upgrade tcn`；协议不等 → `upgrade` / `downgrade tcn`），**不猜着跑**。

- `protocol` **只在破坏性变更时**升。加字段、加端点不升；插件**必须忽略**不认识的字段。
- 核心**不维护旧插件兼容表**。核心升级后旧插件在 `GET /plugins` 里就是 `incompatible`。
- 插件自己启动时调 `/healthz` 比版本、不匹配就拒绝工作——**没有做**：没有任何插件这么做，见 §8。

### 1.5 配置下发

`GET /config` → `{ config, registry, version, policy, display, links, inject }`：

- `policy` / `display` / `links` / `inject` 是插件契约块（snake_case）。`inject` 给页面注入 daemon：宿主清单、轮询间隔、日志设置——daemon 不读配置文件，全靠这一块。
- `config` 是整份配置，密钥打码为 `***`；`registry` 是每个键的说明、取值范围、控件类型，设置页按它生成。
- `version` 是配置内容的 SHA-256 前 16 位，同时放在 `ETag`。带 `If-None-Match`（弱校验 `W/` 和 `*` 也认）且未变 → 304。插件靠它做配置热更新。

`PATCH /config`，请求体 `{ "set": { "<键>": <值> } }`，键用短名（`policy.min_chars`）。按注册表校验每个值（类型、范围、选项；`file-only` 的键拒改并说明去哪改），不认识的键 → 400；然后按行改写文件、写前解析、写盘、重载。响应同 `GET /config`，带新的 `ETag`。

### 1.6 MCP（agent 管配置）

MCP 服务直接挂在网关上：**`POST /mcp`（Streamable HTTP）**，客户端只要一个地址，和网关装在哪无关——`pi mcp add tcn --url http://127.0.0.1:18080/mcp`。给只会起子进程的客户端另留 stdio 形态：子命令 `tcn-gateway mcp`。两种传输同一套工具（`mcp.rs`）。

**只是 §1.1 管理 API 的薄封装**：每个工具对应一个端点，管理逻辑都在端点里，MCP 层不加；网关不在时每个工具返回 `is_error` 带原因。

| 工具 | 对应 | 封装层做的事 |
|---|---|---|
| `tcn_status` | `GET /status` | 原样 |
| `tcn_config_get` | `GET /config` | `key` 只回这一个键；`group` 只回一个分组的每个键（说明、取值范围、当前值，如 `policy`）；都不给回整份。密钥回 `***` |
| `tcn_config_set` | `PATCH /config` | 单键 `key` + `value`，或多键 `set {键: 值}`（要么全生效要么一个都不改，由端点保证）。先按**编进二进制的注册表**逐个校验（键不在表里 → 列出可用键；类型 / 范围 / 选项不对 → 说清要什么），再打端点；回显网关保存后的值，密钥回 `***` |
| `tcn_plugins` / `tcn_plugin_toggle` | `GET /plugins`、`PATCH /plugins/{name}` | 原样 |
| `tcn_scripts` / `tcn_script_set` | `GET /scripts`、`PATCH /scripts/{name}`、`POST /scripts/{name}/reload` | `enabled` / `options` / `reload` 至少给一个 |
| `tcn_records_search` | `GET /records/search` | `limit` 默认 20、上限 200 |
| `tcn_translate` | `POST /translate` | **不带 `plugin`**：没归到适配器的请求按 `User-Agent` 归类，记录里 `client` 是 `tcn-mcp`（和 curl 分开计） |

服务端说明（`instructions`）里写了 agent 的常用顺序和「快速配翻译策略」：`tcn_config_get {group: "policy"}` → `tcn_config_set {set: {…}}` → `tcn_translate` 验证。

**运行方式（性能）**：服务在网关进程内，不起子进程、不多开端口；工具经回环调自己的管理端点，共用一个带 keep-alive 的 `reqwest::Client`（无会话模式下每个请求新建工具实例，客户端绝不跟着建）、回环不走代理；简单的一问一答用 JSON 应答不起 SSE（`json_response`）。实测 `tcn_status` 每次 p50 约 3 ms（debug 构建，`tests/mcp.rs` 打印基线）。

**安全**：这个端口浏览器页面也够得着，所以按 MCP 规范做两道校验（rmcp 自带）：`Host` 只认回环（防 DNS 重绑定）；带 `Origin` 的请求只认本机源（`http://localhost:*`、`http://127.0.0.1:*`、`http://[::1]:*`）——MCP 客户端不发 `Origin`，浏览器才发。不鉴权：网关只监听回环，与 HTTP 管理 API 同一信任边界。

stdio 形态：stdout 是协议通道，日志只能去 stderr；网关地址读 `TCN_GATEWAY_URL`（`BSC_GATEWAY_URL` 次之，默认 `http://127.0.0.1:18080`）。`/status` 的 `mcp` 给设置页显示：`url`、`tools`、`stdio`（当前可执行文件的绝对路径 + ` mcp`）。

零污染：这些工具管的是配置、插件、脚本和记录；`tcn_translate` 是试译，结果只回给调用方，不进任何对话历史。

### 1.7 本地网关检测（设置页「翻译引擎」用）

- `GET /engines/discover`：并发探测已知的本地 OpenAI 兼容网关（`http.rs` 的 `LOCAL_GATEWAYS`：Ollama `http://127.0.0.1:11434/v1`、magpie `http://127.0.0.1:3425/v1`），各回 `up` / `error`（`not_running` / `needs_key` / `no_models` / `timeout`）、`ms`、`models`、选它时要填的 `api_key`。每个探测最多 2.5 s。
- `GET /engines/models?url=&key=translator|fallback`：列一个 base_url 的模型（`GET {base}/models` 取 `data[].id`）。**只认回环地址**（不让网关替页面去探别的机器）；只有 `url` 和某一档配置的 `base_url` 是同一个地方时才带那一档的密钥——密钥不发给别处。

### 1.8 tcn.app 的状态桥（「开机启动」）

登录项只有 `tcn.app` 能改（`SMAppService` 要在 app 进程里调）。网关和 app 之间靠数据目录（配置文件旁边）里的两个文件说话，不开端口：

- `app.json`：app 写。`gatewayPid` 是它带起来的网关——等于本进程，`/status` 的 `app.managed` 才是 `true`；`launchAtLogin` 是登录项的真实状态；`supported` 为 `false` 表示这台机器不支持。
- `app.request`：`PATCH /app { "launchAtLogin": bool }` 写 `{ id, launchAtLogin }` 并回 202；app 在心跳（2 s）里读到就调 `SMAppService`、改写 `app.json`、删掉请求文件。页面轮询 `/status` 看状态翻过来。不是 app 带的网关 → 409。

## 2. 路由

每段原文走这条流水线（`router.rs` 的 `Router::translate`），任何一步拦下就返回 `null` + 原因。背压在它之前，由 HTTP 层的 `admit` 做：

```
HTTP 层 admit   并发许可 max_concurrency → 满了排队(队列上限 queue_max)→ 队列满 429
 │
 └─ Router::translate
     ├─ ① 限长   字符数 > policy.max_chars          → 413(单段)/ skip too_long(批量)
     ├─ ② 策略   min_chars / min_words / han_run / word_run → skip
     ├─ ③ 缓存   键 = sha256("v4\0v1\0" + 原文.trim());translate_code 开着时是 "v4c\0…"   → 命中直接返回
     ├─ ④ 去重   single-flight:同键在途请求共享结果
     └─ ⑤ 引擎链 见 §3;成功才写缓存
```

缓存键的 `v4` 是管线版本 `PIPELINE_VERSION`（`cache.rs`）：改了遮罩 / 提示词 / 守卫的任何逻辑就要升它，否则修好的 bug 在缓存里永远是坏的。

### 2.1 去重（single-flight）

两个插件同时送同一句、或流式场景同一段反复触发——**只打一次上游**。相同缓存键的在途请求订阅同一个结果（`broadcast`）；发起者半路崩了，订阅者自己再跑一次。`scheduler.single_flight = false` 时各打各的。

### 2.2 背压

- 在途到 `max_concurrency` → 排队等并发许可。
- 排队数到 `queue_max` → 429 + `Retry-After: 1`。
- 没有按插件的配额：`max_inflight_per_plugin` 只是配置键，调度不读它。
- 没有优先级：请求体里没有 `hint`。

### 2.3 参数

```json5
{
  policy: { min_chars: 6, min_words: 2, han_run: 4, word_run: 3, request_timeout_s: 8, element_min_chars: 12, max_chars: 8000 },
  scheduler: {
    max_concurrency: 8,
    max_inflight_per_plugin: 4,   // 配置键存在,调度不读
    queue_max: 256,
    debounce_ms: 400,             // 配置键存在,调度不读
    single_flight: true,
  },
}
```

`policy.request_timeout_s` / `element_min_chars` 网关自己不用，随 `/config` 的 `policy` 块下发给插件，由插件用。

## 3. 翻译服务

### 3.1 引擎链

```
自有模型(OpenAI 兼容,timeout_s)  →  回退模型(timeout_s)  →  免登录(Edge → Google GTX,free_timeout_s)
```

逐档降级（`engine/mod.rs` 的 `Engines::translate`）。`base_url` 空的模型档不建、不记 attempt；`translator.free = false` 关掉免登录档。一档失败（超时 / 连不上 / 返回垃圾 / 完整性不过）就试下一档。全败 → `miss`。

### 3.2 每档的处理

```
原文 → 遮罩(代码/路径/URL/#issue → {{n}}) → 引擎 → 剥拒答前后缀
     → 还原(占位符全在?)→ 守卫(有汉字?不等于原文?)→ 译文
```

任何一步不过 → 这一档失败，原因记进 `attempts`。**绝不让半成品进缓存**（`router.rs` 只在 `zh` 非空时写）。

### 3.3 可用性

| 故障 | 行为 |
|---|---|
| 某档挂起 | 熔断（各自的 timeout），降级 |
| 某档返回原文 / 没有汉字 | 守卫判失败，降级 |
| 译文丢占位符 | 判失败，降级 |
| 全败 | `miss`，**不写缓存**，下次还会重试 |
| 缓存库打不开 | 告警，禁用缓存继续服务（`Store::ephemeral`） |
| 配置语法坏了 | 启动时报行列号后退出；运行中只有 `PATCH /config` 会改配置，写盘前校验，坏了不写 |

每一条对应的测试见 `docs/quality-verification.md` §2。

**最坏结果永远是「这一段没译文」，不是「宿主卡住」或「返回错的东西」。**

### 3.4 性能——时间花在哪

一次翻译的时间几乎全在引擎：免登录通道是秒级，本地模型是百毫秒级，网关自身（路由 + 缓存 + 序列化）的开销远小于它们。基线数字与测法见 `docs/quality-verification.md` §1（Rust 网关落地后没有再测）。

能缩短等待的手段，代码里都有：缓存命中不打上游、批量端点并发处理、配 `base_url` 用本地模型、策略预筛不发请求、single-flight 合并在途请求。

## 4. 插件管理

### 4.1 核心管什么

| 做 | 不做 |
|---|---|
| 注册表：扫描插件目录，每份清单的状态、版本要求（`GET /plugins`） | **不加载插件代码**（宿主加载） |
| 清单校验：能解析、名字合规、目录名 = `name` | 不控制加载时机 |
| 版本核对：`doctor` 汇总报哪个插件不兼容 | 不管插件内部实现 |
| 启停：`PATCH /plugins/{name} { enabled: false }`，落盘；关掉的插件翻译请求回 403 | 不探测宿主目录（装没装、通不通） |

### 4.2 生命周期（五种，各由宿主管）

| 插件 | 运行在 | 加载时机 | 崩了 |
|---|---|---|---|
| omp | omp 扩展运行时 | omp 启动 | omp 捕获，该扩展失效 |
| Codex / Claude | 回合结束的子进程 | 每回合 | 进程退出，该回合没译文 |
| Hermes | Hermes 插件加载器 | Hermes 启动 | Hermes 捕获 |
| dsh | 浏览器 | 页面加载 | 浏览器捕获 |
| Orca / WorkBuddy | 浏览器 | **tcn daemon** 发现页面 | 浏览器捕获 |

**崩溃隔离是白捡的**：插件不在核心进程里。核心自己不崩靠 §3.3 的防线。

### 4.3 网关脚本（进程内第三方代码）

**脚本**是唯一跑在网关进程里的第三方代码：配置目录下 `middleware/<name>.middleware.js`（或 `.mjs`）一个文件一个脚本，ES 模块，导出一或两个钩子：

```js
export function onRequest(text, ctx) {   // 译前：原文进策略 / 缓存 / 引擎之前；返回字符串 = 改写原文
  return text.replace(/\bLLM\b/g, "大模型")
}
export function onResponse(zh, ctx) {    // 译后：拿到译文之后（缓存命中也经过）；返回字符串 = 改写译文
  return zh.replace("大语言模型", "大模型")
}
// ctx = { name, rid, plugin, options, state, log(...msgs), skip(reason) }
// 译后还能读到 ctx.cached / ctx.engine / ctx.ms
```

- 顺序：启用的脚本按名字序依次过；每个脚本每次请求一个 `ctx.state`，两个钩子共享。`ctx.options` 是管理界面「参数」里存的 JSON 对象。`ctx.skip(reason)`（只在译前有效）：这一段不译，响应 `{ "zh": null, "skip": "script" }`。
- 译前改写后的文本才是策略、缓存、去重和引擎看到的（缓存键随之）；改写后超过 `policy.max_chars` 的改写被丢弃并记为脚本错误。译后改写原样返回，不守卫、不进缓存。
- 沙箱：QuickJS（`rquickjs`），没有文件、网络、进程、定时器，不能 `import`；模块顶层代码只在加载时跑一次。每个脚本一次钩子调用 ≤ 2 秒、堆 ≤ 64 MB、栈 1 MB——同步死循环、async 死循环、内存超限都会被掐断。
- **fail open**：钩子抛错、超时、被掐断、脚本正忙，这一段照原样翻译；错误记进网关日志（`script.error`，字段 `name` / `hook` / `error` / `ms`）和脚本的最近一次错误，管理界面显示。加载失败的脚本列出来、永不运行。
- 热加载：文件新增 / 改动 / 删除最迟 1 秒被下一次请求看到；启停与参数写在 `middleware.state.json`（网关写，不入库）。
- 记录：经过的脚本名进 `scripts`，译前改写后的文本算 `cache_key`，`src_head` 仍是适配器发来的原文。

**「脚本请求」是另一回事**：没归到任何已登记适配器的请求（curl、Python、各 SDK 直接调 HTTP 接口）在记录里归为脚本客户端，`client` 是从 `User-Agent` 认出的库名（`curl` / `python-httpx` / `node` …，认不出 `other`，没头 `unknown`）。`GET /records?plugin=scripts` 按它筛，`by_client` 按库计数，`GET /status` 的 `overview.script_requests` 给概览页。

## 5. 记录分析

### 5.1 记什么

每条翻译一条记录（JSONL，`records/records.jsonl`），原文与译文只在缓存库：

```json
{ "ts": 1797900000.123, "rid": "codex-a1.1", "plugin": "codex",
  "engine": "free", "ms": 2450, "cached": false, "chars": 63,
  "quality": { "placeholders_ok": true, "refusal": false, "changed": true },
  "attempts": [ { "engine": "openai", "ms": 4001, "result": "timeout" }, { "engine": "free", "ms": 2450, "result": "ok" } ],
  "cache_key": "<sha256>", "outcome": { "kind": "ok" },
  "client": null, "scripts": ["glossary"] }
```

- **原文只进缓存库**（`src` 列），不进记录——记录文件会长期保留、轮转、被复制去排查。记录靠 `cache_key` 指回缓存库取「原文 → 译文」。
- 跳过 / 失败的条目没有缓存键，记 `outcome` 的原因和原文前 ≤ 120 个字符（`src_head`）。
- `quality` 是**自动信号**，零成本：`changed`（译文不等于原文）；`placeholders_ok` / `refusal` 在记录里恒为 `true` / `false`——守卫不过的候选到不了记录。不调用模型打分。
- `attempts` 记每一档的结果——「谁译的、试了几次、前面为什么失败」一目了然。
- `client`：脚本请求认出的 HTTP 库，普通适配器为 `null`；`scripts`：改写过这一段或跳过了它的网关脚本名，没经过为 `[]`。两个字段是后加的，老记录没有，读到时按空值补。

### 5.2 查什么

| 需要 | 怎么查 |
|---|---|
| 这段为什么没译 | `GET /records/search?q=<rid>`，看 `outcome` / `attempts`；`with_text=1` 附原文 |
| 某句话怎么翻的 | `GET /records/search?q=<关键词>`（缓存库的原文 / 译文 + 记录的 rid / 插件 / 引擎，取并集） |
| 哪个插件用得多 | `GET /records` 的 `by_plugin`；`?plugin=<name>` 只看一个 |
| 译文总数、命中率、P50 / P95 | `GET /status` 的 `overview`（最近 100 条） |
| 缓存里多少条 | `GET /status` 的 `cache.entries` |
| 按缓存键取原文 / 译文 | `GET /records/text/{key}` |

没有按引擎分组、没有质量趋势、没有 `tcn logs rid` / `tcn cache stats` 这类命令，见 §8。

### 5.3 闭环

| 事件 | 动作 |
|---|---|
| 记录文件再加一行会超过 `records.max_bytes` | 轮转成 `.1`，旧的往后挪，保留 `records.backup_count` 份 |
| 缓存条目早于 `translator.cache_ttl_days` | 读时判过期，当作不存在 |
| 启动 | 不清理任何东西（`Cache::prune` 有实现但没有调用方） |

## 6. 验证矩阵

每个属性配一个**可执行的证明**。详见 `docs/quality-verification.md`。

```
checks/all.sh(本地与 CI 共用;不联网、不需要真实宿主)
  cargo fmt --all -- --check · cargo clippy --workspace --all-targets -- -D warnings · cargo test --workspace
  checks/kit-sync.py(+ --selftest)· checks/dsh-demo/kit-test.js · checks/codex-hook.py · checks/claude-hook.py
  checks/install-wizard.py · checks/hermes-plugin.py · checks/omp-links.py(需要 bun)· checks/orca-mockcdp.js
  --fast 之外:checks/inject-sel.py、checks/orca-browser.js(需要本机 Chrome)
CI(.github/workflows/checks.yml)
  rust(stable):fmt / clippy / test
  py 3.10–3.13:kit-sync、omp-links、codex-hook、claude-hook、hermes-plugin、install-wizard
  node 18 / 20 / 22:语法、dsh 纯函数、mock CDP、真实 Chrome 里的页面脚本与选择器
端到端(真实宿主,联网,不进 CI)
  checks/omp-demo.sh · checks/omp-display.sh(断言在 checks/omp-display-assert.py)· checks/codex-demo.sh
  checks/hermes-demo.sh · checks/dsh-demo.sh · checks/ui-rust.js(管理界面)
Rust 测试(crates/tcn-gateway/tests/)
  遮罩黄金 58 例(mask_golden.rs)· 策略回归 17 例(policy.rs)· 契约(router.rs / admin_api.rs / http_contract.rs)
  引擎链(engine.rs,wiremock 假上游)· 清单 / 注册表 / 记录 / 配置 / CLI / semver
```

**参数不是「配了」，是「配了且有效」**——`router.rs` 里有一组「改了它，行为确实变」的测试：`policy_min_words_change_flips_a_short_sentence`、`policy_max_chars_change_moves_the_413_boundary`、`cache_ttl_zero_expires_immediately`、`single_flight_off_deduplicates_nothing`。哪些参数还没有这种测试见 `docs/quality-verification.md` §1.3。

## 7. 模块划分（高内聚）

```
crates/tcn-gateway/src/
├── main.rs       二进制入口:--check / --write-defaults / 起服务
├── http.rs       全部端点 + 管理界面静态资源(薄)
├── config.rs     JSON5 读、默认值、校验
├── registry.rs   配置项注册表:设置页与 --write-defaults 按它生成
├── policy.rs     要不要译(纯函数)            ← 回归用例
├── mask.rs       遮罩与还原(纯函数)          ← 黄金数据
├── guard.rs      完整性与拒答(纯函数)
├── cache.rs      缓存键 + SQLite
├── router.rs     ① 路由流水线(限长 → 策略 → 缓存 → 去重)
├── engine/       ③ 引擎链
│   ├── mod.rs    调度:降级、每档 attempts
│   ├── openai.rs 自有模型 / 回退
│   └── free.rs   免登录两通道 + 粘性
├── manifest.rs   清单 tcn-plugin.json5 的解析与核对
├── plugins.rs    ② 注册表:扫描、状态、启停、doctor
├── records.rs    ④ JSONL 记录、检索、统计、轮转
├── semver.rs     版本与范围
└── lib.rs
crates/tcn-gateway/ui/   管理界面(index.html、ui.css、ui.js、nav.js),编进二进制
```

`mask` / `policy` / `guard` 不得 `use` 任何 I/O。`http.rs` 不得含业务逻辑。这两条没有自动化检查，靠评审。

## 8. 未实现与待定

| 项 | 现状 |
|---|---|
| `/translate/async` + `/events`（SSE） | 没做。钩子类插件用 `/translate/batch` 同步等。**待定**：值不值得做 |
| `hint.kind` 优先级（`ui` > `body` > `reasoning`） | 没做。请求体没有 `hint`，调度没有优先级。**待定**：要不要 |
| 引擎插件（WASM） | 没做，也没有需求。进程内第三方代码现在只有 §4.3 的网关脚本（JS） |
| 配置文件监听热重载 | 没做。网关只在启动时和 `PATCH /config` 时重新加载配置，手工改 `config.json5` 后要重启。**待定**：要不要做 |
| `scheduler.max_inflight_per_plugin` / `scheduler.debounce_ms` | 配置键与注册表条目都在，设置页上能改，调度不读。**待定**：实现，还是删掉 |
| 插件启动时自己核对 `/healthz` 的 `protocol` / `version` | 没做。版本核对只在网关侧（`GET /plugins`） |
| 按插件鉴权（不在注册表 → 401 / 403） | 没做。`plugin` 只做格式校验；归因靠 `rid` 前缀推断 |
| `GET /plugins/{name}` 单个详情、`GET /records?group=` / `?metric=` | 没做。详情看 `GET /plugins` 的列表，统计看 `GET /status` |
| `DELETE /cache`、`tcn cache stats` / `tcn clean` / `tcn logs rid` / `tcn search` / `tcn plugin validate` / `tcn doctor` | 没做。`Cache::clear` / `prune` 有实现但没有调用方 |
