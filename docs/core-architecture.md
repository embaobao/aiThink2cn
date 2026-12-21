# tcn 核心架构与协议

> **核心层守住四件事**：路由、插件管理、翻译服务、记录分析。
> 翻译这件事的全部——高并发、高可用地翻，翻了有据可查——都在这一层。
> 显示效果、DOM 选择器、终端样式**不在核心**，是插件自己的事。
>
> 状态：`[现行]` 已有实现；`[期一]` Rust 网关落地；`[待定]` 需你拍板。
> **不兼容老架构**：Python 网关只是参照，Rust 版按本文档从头做。

## 0. 一张图

```mermaid
flowchart TB
    subgraph plugins["插件（各自的宿主进程里）"]
        P1["omp"]; P2["Codex"]; P3["Claude"]; P4["Hermes"]; P5["dsh"]; P6["Orca"]; P7["WorkBuddy"]
    end

    subgraph core["tcn 核心（一个进程）"]
        direction TB
        R["① 路由<br/>策略 → 去重 → 缓存 → 背压"]
        T["③ 翻译服务<br/>遮罩 → 引擎链 → 完整性"]
        M["② 插件管理<br/>注册表 · 版本核对 · 状态"]
        A["④ 记录分析<br/>链路 · 检索 · 统计"]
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

| 端点 | 方法 | 用途 |
|---|---|---|
| `/translate` | POST | 单段 |
| `/translate/batch` | POST | 多段并发（**回答结束型插件必须用它**） |
| `/translate/async` `[期一]` | POST | 丢过去就返回 202，译好了经 `/events` 推 |
| `/events` `[期一]` | GET (SSE) | 推送译文、配置变更 |
| `/config` | GET | 下发策略（带 ETag） |
| `/healthz` | GET | `{ protocol, version }` |
| `/plugins` `[期一]` | GET | 注册表：每个插件的状态、版本 |
| `/plugins/{name}` `[期一]` | GET / PATCH | 单个插件的详情 / 启停 |
| `/records` `[期一]` | GET | 记录查询（按 rid / 插件 / 时间 / 引擎） |
| `/records/search` | GET | 在原文 / 译文里检索 |
| `/cache` | DELETE | 清缓存 |

### 1.2 翻译请求

```json
POST /translate/batch
{
  "plugin": "codex",
  "texts": ["<段1>", "<段2>"],
  "rids": ["codex-a1.1", "codex-a1.2"],
  "hint": { "kind": "body" }          // [期一] 可选: body | reasoning | ui,供路由排队用
}
```

```json
{ "items": [
  { "rid": "codex-a1.1", "zh": "…", "cached": false, "engine": "free", "ms": 2450 },
  { "rid": "codex-a1.2", "zh": null,  "skip": "already_zh" }
]}
```

**响应里每个条目带三样东西**：译文、**谁译的**（`engine`）、**多久**（`ms`）。没译的带 `skip` 或 `miss` 的原因——插件不用猜。

| 字段 | 必填 | 约束 |
|---|---|---|
| `plugin` | 是 | `[A-Za-z0-9_-]{1,32}`。注册表就位前只做格式校验；`/plugins` 上线后不在注册表里 → 401 |
| `text` / `texts` | 是 | 每段 ≤ 8000 字符，超 → 413 |
| `rids` | 否 | 与 `texts` 等长，≤ 64 字符 |
| `hint.kind` | 否 | 影响排队优先级，不影响结果 |

### 1.3 返回语义

| 情况 | HTTP | 条目 | 插件做什么 |
|---|---|---|---|
| 译出 | 200 | `zh` 非空 | 显示 |
| 不需要译 | 200 | `zh: null, skip: <原因>` | 不显示，**不重试** |
| 译不出 | 200 | `zh: null, miss: <原因>` | 不显示，**不重试**（三档都试过了） |
| 请求不合法 | 400 | — | 修请求 |
| 段太长 | 413 | — | 截断或拆段 |
| 插件未登记 | 401 | — | `tcn plugin add` |
| 网关过载 | 429 | `Retry-After` | 放弃这段 |

### 1.4 协议版本：插件声明依赖的内核版本

```json5
// tcn-plugin.json5
{ name: "codex", engine: ">=0.2.0 <0.3", protocol: 1 }
```

加载时：`GET /healthz` → 网关版本不在范围内、或 `protocol` 不等 → **拒绝工作**，打一条明确日志（`plugin "codex" needs engine >=0.2.0 <0.3, gateway is 0.1.4`），**不猜着跑**。

- `protocol` **只在破坏性变更时**升。加字段、加端点不升；插件**必须忽略**不认识的字段。
- 核心**不维护旧插件兼容表**。核心升级后旧插件自己拒绝加载——这是对的。

## 2. 路由 `[期一]`

每段原文走这条流水线，任何一步拦下就返回 `null` + 原因：

```
请求
 │
 ├─ ① 鉴权      plugin 在注册表里?启用了吗?          → 401 / 403
 ├─ ② 策略      min_chars / min_words / han_run       → skip
 ├─ ③ 限长      ≤ 8000 字符                            → 413
 ├─ ④ 去重      single-flight:同键在途请求共享结果     → (合并)
 ├─ ⑤ 缓存      SHA-256(v{管线} \0 {引擎} \0 {原文})  → 命中,0.3 ms
 ├─ ⑥ 背压      在途 ≤ max_concurrency?队列 ≤ max?    → 排队 / 429
 └─ ⑦ 引擎链    见 §3
```

### 2.1 去重（single-flight）

两个插件同时送同一句、或流式场景同一段反复触发——**只打一次上游**。相同缓存键的在途请求共享同一个 future。

### 2.2 背压

- 在途到 `max_concurrency` → 排队。
- 队列到 `queue_max` → 429。
- 单插件到 `max_inflight_per_plugin` → 该插件排队，别的插件不受影响。
- `hint.kind`：`ui` > `body` > `reasoning`（用户先看到正文）。

### 2.3 参数

```json5
{
  policy: { min_chars: 6, min_words: 2, han_run: 4, word_run: 3, max_chars: 8000 },
  scheduler: {
    max_concurrency: 8,
    max_inflight_per_plugin: 4,
    queue_max: 256,
    debounce_ms: 400,          // 流式文本稳定多久才发(服务端防抖)
    single_flight: true,
  },
}
```

## 3. 翻译服务 `[现行]` + `[期一]`

### 3.1 引擎链

```
自有模型(OpenAI 兼容)  →  回退模型  →  免登录(Edge → Google)
     timeout_s               同左          free_timeout_s
```

逐档降级。一档失败（超时 / 连不上 / 返回垃圾 / 完整性不过）就试下一档。全败 → `miss`。

### 3.2 每档的处理

```
原文 → 遮罩(代码/路径/URL/#issue → {{n}}) → 引擎 → 守卫(剥拒答前后缀)
     → 完整性(占位符全还原?有汉字?不等于原文?) → 还原 → 译文
```

任何一步不过 → 这一档失败。**绝不让半成品进缓存**。

### 3.3 可用性

| 故障 | 行为 |
|---|---|
| 某档挂起 | 熔断（各自的 timeout），降级 |
| 某档返回原文 | 判失败，降级 |
| 译文丢占位符 | 判失败，降级 |
| 全败 | `miss`，**不写缓存** |
| 缓存库损坏 | 禁用缓存，继续服务 |
| 配置坏了 | 保留上一份 |

**最坏结果永远是「这一段没译文」，不是「宿主卡住」或「返回错的东西」。**

### 3.4 性能——时间花在哪

| 环节 | 耗时 | 怎么优化 |
|---|---|---|
| 核心自身（路由 + 缓存 + 序列化） | 0.57 ms（Python）→ **≤ 0.3 ms**（Rust） | 换语言 |
| 免登录通道 | 2000–3000 ms | 连接复用、通道粘性 |
| 本地模型 | 300–800 ms | 配 `base_url` |
| 解释器启动（钩子） | 50 ms → **2 ms** | 编译成二进制 |

**网关不是瓶颈**。有效的优化按收益：缓存（4400×）> 批量并发（2.4×）> 本地模型（3–8×）> 策略预筛（不发请求）> single-flight（请求数 < 1/3）。

## 4. 插件管理 `[期一]`

### 4.1 核心管什么

| 做 | 不做 |
|---|---|
| 注册表：每个插件的清单、状态、版本要求 | **不加载插件代码**（宿主加载） |
| 清单校验：`tcn plugin validate` | 不控制加载时机 |
| 版本核对：`tcn doctor` 报哪个插件不兼容 | 不管插件内部实现 |
| 状态探测：装了没、通不通（只读宿主的登记文件） | |
| 启停：`PATCH /plugins/{name} { enabled: false }` | |

### 4.2 生命周期（五种，各由宿主管）

| 插件 | 运行在 | 加载时机 | 崩了 |
|---|---|---|---|
| omp | omp 扩展运行时 | omp 启动 | omp 捕获，该扩展失效 |
| Codex / Claude | 回合结束的子进程 | 每回合 | 进程退出，该回合没译文 |
| Hermes | Hermes 插件加载器 | Hermes 启动 | Hermes 捕获 |
| dsh | 浏览器 | 页面加载 | 浏览器捕获 |
| Orca / WorkBuddy | 浏览器 | **tcn daemon** 发现页面 | 浏览器捕获 |

**崩溃隔离是白捡的**：插件不在核心进程里。核心自己不崩靠 §3.3 的防线。

### 4.3 沙箱

跑在核心进程里的第三方代码（翻译引擎插件、后处理器）——如果将来支持——**必须**是 WASM（wasmtime）：内存隔离、无文件 / 网络、CPU 可限。原生动态库不行。`[待定]` 要不要支持。

## 5. 记录分析 `[期一]`

### 5.1 记什么

每条翻译一条记录（JSONL + 缓存库）：

```json
{ "ts": 1734500000.123, "rid": "codex-a1.1", "plugin": "codex",
  "engine": "free", "channel": "edge", "ms": 2450, "cached": false,
  "chars": 63, "quality": { "placeholders_ok": true, "refusal": false, "changed": true },
  "attempts": [ { "engine": "openai", "ms": 4001, "result": "timeout" }, { "engine": "free", "ms": 2450, "result": "ok" } ] }
```

- **原文只进缓存库**（`src` 列），不进日志——日志会轮转，缓存库才是可检索的。
- `quality` 是**自动信号**，零成本：占位符完整性、是否空、是否等于原文、是否拒答。不调用模型打分。
- `attempts` 记每一档的结果——「谁译的、试了几次、前面为什么失败」一目了然。

### 5.2 查什么

| 需要 | 怎么查 |
|---|---|
| 这段为什么没译 | `tcn logs rid <id>` |
| 哪个插件用得多 | `GET /records?group=plugin` |
| 哪个引擎最快 / 最常失败 | `GET /records?group=engine` |
| 缓存命中率 | `tcn cache stats` |
| 某句话怎么翻的 | `tcn search "<关键词>"` |
| 质量趋势 | `GET /records?metric=quality&window=7d` |

### 5.3 闭环

| 事件 | 动作 |
|---|---|
| 日志到 `max_bytes` | 轮转，保留 `backup_count` 份 |
| 缓存到 `ttl_days` | 读时判过期；每 100 次写入修剪 |
| 缓存 > `cache_max_mb` `[期一]` | LRU 淘汰最旧的 |
| `tcn clean` | 清过期缓存、旧日志、`.work/` 临时文件 |

## 6. 验证矩阵

每个属性配一个**可执行的证明**。详见 `docs/quality-verification.md`。

```
        端到端  7 个插件 × 真实宿主
      契约     每个端点一组请求→响应快照
    属性测试  遮罩往返 / 键唯一 / 策略单调
   单元      58 黄金 + 17 回归 + 参数有效性
```

**参数不是「配了」，是「配了且有效」**——每个性能参数都有一条「改了它，行为确实变」的测试。

## 7. 模块划分（高内聚）

```
crates/tcn-gateway/src/
├── mask.rs       遮罩与还原(纯函数)          ← 黄金数据
├── policy.rs     要不要译(纯函数)            ← 回归用例
├── guard.rs      完整性与拒答(纯函数)
├── cache.rs      SQLite
├── router.rs     ① 路由流水线(鉴权 → 策略 → 去重 → 缓存 → 背压)
├── engine/       ③ 引擎链
│   ├── mod.rs    调度:降级、超时、attempts
│   ├── openai.rs 自有模型 / 回退
│   └── free.rs   免登录两通道 + 粘性
├── plugins.rs    ② 注册表、清单校验、版本核对
├── records.rs    ④ JSONL、检索、统计
├── config.rs     JSON5 读、校验、热重载
├── http.rs       路由(薄)
└── main.rs
```

`mask` / `policy` / `guard` 不得 `use` 任何 I/O。`http.rs` 不得含业务逻辑。

## 8. 待你定

1. **`/translate/async` + `/events`** 做不做？做了钩子类插件能「丢过去就走」。
2. **WASM 第三方引擎插件**要不要？不要的话 §4.3 删掉。
3. **超长段**：413 拒绝，还是截断后翻？
4. **`hint.kind` 优先级**要不要？不要的话调度更简单。
