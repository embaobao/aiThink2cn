# 提案：引擎链可见性、MCP 管理接口、插件配置说明

> 状态：**已落地**（2026-12-23）。第 1 项发在 [v0.2.1](https://github.com/embaobao/aiThink2cn/releases/tag/v0.2.1)，第 2 项发在 [v0.2.2](https://github.com/embaobao/aiThink2cn/releases/tag/v0.2.2)。四项待定全按建议。**与提案的两处出入**：版本号——MCP 那一项发的是 0.2.2 而不是 0.3.0，因为七份出厂清单是 `engine: "^0.2"`，0.x 的 `^` 锁 minor，升 0.3.0 会让用户已装的清单全变 incompatible（升 minor 前要先放宽清单范围）；`tcn_translate` 不带 `plugin` 发请求——带了网关就不再按 `User-Agent` 归类，归不到 `tcn-mcp`。落地时顺手修了一个不在提案里的 bug：app 首次启动不生成 `config.json5`，设置页整个存不了（见 0.2.2 的 CHANGELOG）。
> 来源：2026-12-22 v0.2.0 发布后的三个问题 —— 「插件的配置为啥没有」「有显示翻译状态和模型等配置的服务吗」「支持 MCP 让 agent 直接管理配置可以吗」。
> 范围：三项按优先级排列，每项独立成一个版本迭代、独立提交；本文只定做什么、为什么、做到什么程度。

## 0. 先回答「插件为啥没有配置」

这是设计，不是缺漏。tcn 的插件契约是**插件不存配置，只向网关要**：omp / Hermes / Codex 等适配器启动时拉一次 `GET /config`，拿到的 `display` / `policy` / `links` 就是它的全部配置。所以：

- **插件的配置 = 网关的配置**，统一在管理界面「设置」页改，一处改、所有宿主同时生效。
- 「插件」页只管三件事：清单状态（ready / incompatible / disabled）、启停、出错说明。它不列显示选项，因为那是「设置」页的内容。

**要改的只有一点**：这个关系在界面上没说。用户在「插件」页找不到配置，会以为没做。第 1 项顺手补一句指引。

## 1. 引擎链可见性（优先级最高，最小改动）

### 问题

「现在配了什么模型、哪档在干活、最近成功率怎样」在界面上**没有一处能直接看到**：

| 想知道 | 现在在哪 | 缺陷 |
|---|---|---|
| 配了什么模型 / API | 设置 → 「翻译引擎」组（11 个键） | 要进设置页才看得到 |
| 当前哪档在译 | **翻译页**试译一次后的引擎链 | 要跑一次试译 |
| 最近谁译的 | 概览「最近一条」的 `engine` | 只有一条 |

概览页有「译文 / 缓存命中 / P50 耗时」三个数，唯独没有引擎。用户的问题「有显示翻译状态和模型等配置的服务吗」答案是「有，但藏得深」。

### 做什么

**后端**（`/status` 的 `overview` 加两个字段，不改现有字段）：

```jsonc
"engines": [                                   // 最近 100 条里每一档(与现有统计同一窗口)
  { "engine": "openai",   "ok": 12, "failed": 3, "p50_ms": 900 },
  { "engine": "fallback", "ok": 0,  "failed": 1, "p50_ms": null },
  { "engine": "free",     "ok": 40, "failed": 0, "p50_ms": 2100 }
],
"chain": [                                     // 当前配置:每档配了什么(不含密钥)
  { "engine": "openai",   "configured": true,  "model": "gpt-4o-mini", "base_url": "https://…" },
  { "engine": "fallback", "configured": false, "model": "", "base_url": "" },
  { "engine": "free",     "configured": true,  "model": "", "base_url": "" }
]
```

- `engines` 按 `attempts` 聚合：一条记录里同一档最多出现一次（引擎链按序降级），直接数。`p50_ms` 只算成功那几次。固定三档顺序，没试过的也列出（计数 0）。
- `chain` 是 `translator` 段的投影，`api_key` **绝不出现**。
- 实现量：`records.rs` 一个纯函数 `engine_stats_of(&[Record])`（~30 行 + 一个单测），`http.rs` 一个 `chain_json(&Translator)`（~15 行）。

**前端**（概览页，`.nums` 三格下面加一行「引擎链」）：

```
引擎链   ● 自有模型  gpt-4o-mini @ api.openai.com   12 ok · 3 失败 · 900 ms
         ○ 回退模型  未配置
         ● 免登录    Edge → Google                  40 ok · 2100 ms          [设置 →]
```

- 复用「翻译页」引擎链的 `.pl` 行样式（`.st` 状态点 + `.n` 名 + `.m` 说明），不新造组件。
- 没配的档灰一行；全没配（`free=false` 且无模型）整行用警告色 + 「没有可用的引擎」。
- 右端「设置 →」跳设置页「翻译引擎」组。
- `checks/ui-rust.js` 加断言：三档都在、配了的档显示模型名、`chain` 里没有 `api_key` 字样。

### 不做

- 不做「按插件 / 按时间段」的引擎统计——现有统计窗口就是最近 100 条，够了。
- 不把引擎链做成可点开的历史图表。

### 验收

- `cargo test`：`engine_stats_of` 的单测覆盖「降级链各计一次、命中缓存不计、全败计失败、中位耗时只算成功、空输入」。
- `node checks/ui-rust.js`：概览页引擎链三行 + 配置的模型名 + 无密钥。
- 手动：设置页改 `translator.model` → 概览刷新后模型名跟着变。

### 提交

一个提交 `feat(status): engine chain card on overview`，CHANGELOG `[Unreleased]` 加一行。

## 2. MCP 管理接口（第二个迭代）

### 为什么现在做

PRODUCT.md 写过「不做 MCP 服务器」，当时的理由是「agent 装适配器读 README 就够了」。现在用户明确要 **agent 直接管理配置**（改模型、开关插件、管脚本），这个理由不再成立。

零污染原则不冲突：MCP 管的是**配置**，不碰发往模型的内容；`tcn_translate` 工具是「试译」，结果回给 agent，不进任何对话历史。

### 做什么

网关二进制加子命令 **`tcn-gateway mcp`**：stdio 传输的 MCP 服务器，不新开端口、不常驻——agent 工具拉起它，它退出即结束。它只是把已有的 HTTP 管理 API 包一层：

| 工具 | 对应 HTTP | 说明 |
|---|---|---|
| `tcn_status` | `GET /status` | 网关版本、运行时长、插件计数、引擎链（第 1 项的 `chain` / `engines`）、脚本计数 |
| `tcn_config_get` | `GET /config` | 整份配置（密钥打码 `***`）+ 注册表（每个键的说明、类型、取值范围） |
| `tcn_config_set` | `PATCH /config` | 入参 `{ key, value }` 逐键改；返回改后的值 + 「改了 `translator.*` 已重建引擎」之类提示。**`api_key` 可写不可读** |
| `tcn_plugins` | `GET /plugins` | 每条线路的状态 |
| `tcn_plugin_toggle` | `PATCH /plugins/{name}` | `{ name, enabled }` |
| `tcn_scripts` | `GET /scripts` | 列表 + 每个的钩子 / 参数 / 最近错误 |
| `tcn_script_set` | `PATCH /scripts/{name}` + `POST …/reload` | `{ name, enabled?, options?, reload? }` |
| `tcn_records_search` | `GET /records/search` | `{ q, limit? }` |
| `tcn_translate` | `POST /translate` | `{ text }` 试译；返回 `{ zh, engine, ms, cached }` |

设计约束：

- **只做这 9 个工具**，不做资源（resources）、不做提示（prompts）、不做订阅。
- 用官方 Rust SDK `rmcp`（3.17，Apache-2.0，rust-version 1.88 ≤ 本仓库工具链）。依赖只加这一个。
- 子命令解析：`main.rs` 现在是手写 `args` 匹配 `--check` / `--write-defaults`；加 `mcp` 分支沿用同一写法，**不引入 clap**（仓库没有它，9 个工具的参数在 `rmcp` 的宏里声明就够）。
- 网关地址：读 `TCN_GATEWAY_URL`，默认 `http://127.0.0.1:18080`（与 daemon 同一约定）。网关不在 → 每个工具返回结构化错误「网关未运行」，不崩。
- 鉴权：**不加**。网关只监听回环、MCP 是 stdio（只有拉起它的进程能说话）；与现有 HTTP 管理 API 同一信任边界。
- 零污染：`tcn_translate` 的返回只给调用方；它走的是 `/translate`，与适配器同一条路，记录里 `plugin` 为 `mcp`（会归为「脚本请求」类别，`User-Agent` 为 `tcn-mcp` → `client: "other"`；要不要把 `tcn-mcp` 加进 `LIBRARIES` 表，见「待定」）。

### 体验目标（agent 视角）

```
用户：把翻译模型换成 deepseek，key 是 sk-xxx
agent：tcn_config_get → 看到 translator.base_url / model / api_key 三个键和说明
       tcn_config_set(translator.base_url, "https://api.deepseek.com/v1")
       tcn_config_set(translator.model, "deepseek-chat")
       tcn_config_set(translator.api_key, "sk-xxx")
       tcn_status → chain 里自有模型 configured: true, model: deepseek-chat
       tcn_translate("The build finished.") → engine: openai  ← 验证真的在用新模型
```

全程 agent 不读 README、不改文件，每步都有返回值可核。

### 测试

- 单元：工具的输入校验（`tcn_config_set` 的 key 必须在注册表里，否则报出可用键；`value` 类型对不上注册表声明的类型就拒）。
- 集成：起真实网关 + 用 `rmcp` 的客户端（它自带 stdio client）连 `tcn-gateway mcp`，把 9 个工具各调一遍，断言返回。
- 手动：在 omp 里 `o2ctl mcp mount tcn -- tcn-gateway mcp`，对话里让 agent 改一次配置。

### 文档

README「快速开始」加一节「让 agent 管配置」：挂 MCP 的配置片段（omp / Claude Code / Codex 各一行）；`docs/core-architecture.md` §1 加「1.6 MCP」；`AGENTS.md` 加 `mcp` 子命令与「工具只做 HTTP 的薄封装，管理逻辑不加在 MCP 层」。

### 提交

一个提交 `feat(mcp): tcn-gateway mcp — manage config, plugins, scripts over MCP`。

## 3. 「插件」页的配置指引（并入第 1 项）

「插件」页标题下加一行说明（muted，一句话）：

> 插件不单独配置：显示方式、翻译策略、链接跳转都在「设置」里，改了对所有宿主生效。

「设置」页「显示」组顶部同样加一句反向指引：「这里的显示配置对 omp / Hermes / dsh 等所有宿主生效；各宿主支持哪几项见其 README 的能力表」。

零后端改动，两处文案 + `ui-rust.js` 两条断言。并入第 1 项的提交。

## 待定（要你定）

| 项 | 选项 | 建议 |
|---|---|---|
| `tcn_translate` 的请求归类 | (a) 归「脚本请求」，`client: "other"`；(b) 把 `tcn-mcp` 加进 `LIBRARIES` 表，单独计数 | **(b)**：agent 试译和人用 curl 调接口，排障时能分开 |
| MCP 工具是否暴露 `tcn_config_set` 写 `api_key` | (a) 可写（agent 代填 key 是刚需）；(b) 只许人填 | **(a)**：可写不可读，返回值打码 |
| 第 1 项的引擎链统计窗口 | (a) 最近 100 条（与现有统计一致）；(b) 最近 24 小时 | **(a)**：不引入时间窗口概念 |
| 版本号 | 第 1 项 = v0.2.1，第 2 项 = v0.3.0 | 按语义化：MCP 是新增能力面 → minor |

## 顺序与节奏

1. 你确认本提案（含「待定」四项的选择）。
2. 第 1 项（引擎链 + 插件页指引）：开发 → `cargo test` + `ui-rust.js` → 提交 → CHANGELOG → 推送 → 打 `v0.2.1`。
3. 第 2 项（MCP）：开发 → 集成测试 → 手动在 omp 里挂一次 → 提交 → CHANGELOG → 推送 → 打 `v0.3.0`。

每项结束时更新 `CHANGELOG.md` 与本文的「状态」行；本文在两项都落地后归档到 `docs/proposals/done/`。
