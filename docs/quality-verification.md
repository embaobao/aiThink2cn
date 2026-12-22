# tcn 质量属性与验证矩阵

> 每个质量属性都配一个**可执行的证明**。没有测试支撑的属性不算成立。
> 状态只有两种：**已有测试**（注明测试文件）/ **未实现**（代码里没有，或代码有但仓库里没有测试证明）。Rust 测试都在 `crates/tcn-gateway/tests/`，除非写了别的路径。

## 1. 性能：每个参数都有基线和回归线

### 1.1 基线

迁移前的基线于 2026-12 在 M 系列 Mac 上实测，对象是已删除的 Python 网关。Rust 网关（`tcn-gateway`）落地后**没有再测**：仓库里没有 `benches/`，`checks/all.sh` 与 CI 也不跑基准。下表的 Rust 列是当时定的目标，不是测量值。

| 指标 | 迁移前基线（已删除的 Python 网关，2026-12 实测） | Rust 目标 | 测法 | 状态 |
|---|---|---|---|---|
| 冷启动到 `/healthz` 200 | 541 ms | ≤ 20 ms | 起进程 → 轮询 healthz → 计时 | 未实现 |
| RSS（稳态） | 60 MB | ≤ 10 MB | 就绪后读 `ps -o rss` | 未实现 |
| `/translate` 缓存命中 P50 | 0.57 ms | ≤ 0.3 ms | 预热后打 2000 次 | 未实现 |
| `/translate` 缓存命中 P99 | 1.8 ms | ≤ 1.0 ms | 同上 | 未实现 |
| `/config`（304 路径） | ~2 ms | ≤ 0.5 ms | 带 `If-None-Match` 打 1000 次 | 未实现 |
| 钩子每回合的解释器启动 | ~50 ms | ≤ 5 ms | `time ./hook </dev/null` | 未实现（钩子型适配器仍是 Python 进程） |

### 1.2 回归线

`cargo bench`（criterion）测 `mask` / `should_translate` / `cache_key` 三个纯函数热点，阈值 `mask(1 KB)` ≤ 50 µs、`cache_key` ≤ 5 µs：未实现——`Cargo.toml` 里没有 criterion，CI 不跑基准。

### 1.3 参数有效性（不是「配了」，是「配了且有效」）

每个性能参数都要有一条**「改了它，行为确实变」**的测试：

| 参数 | 验证 | 状态 |
|---|---|---|
| `scheduler.max_concurrency` | 超并发的请求排队等到 200，不被拒绝 | 已有测试：`router.rs::max_concurrency_caps_inflight_engine_calls`（只断言不拒绝，没有断言同时在途的上限） |
| `scheduler.queue_max` | 队列满 → 429 + `Retry-After` | 已有测试：`router.rs::queue_overflow_is_429_with_retry_after` |
| `scheduler.single_flight` | 同一段并发只打一次上游；关掉后各打各的 | 已有测试：`router.rs::concurrent_identical_requests_share_one_engine_call`、`single_flight_off_deduplicates_nothing` |
| `translator.timeout_s` | 模型档挂起 → 在设定时间内放弃，降级到下一档 | 已有测试：`engine.rs::timeout_in_first_tier_falls_back_to_second` |
| `translator.free_timeout_s` | 免登录档挂起 → 放弃 | 未实现（代码把 `free_timeout_s` 传给了免登录引擎，没有测试） |
| `translator.cache_ttl_days` | `created` 早于 cutoff → `get` 返回 None；ttl = 0 → 第二次仍未命中 | 已有测试：`cache.rs::expired_entries_are_not_returned`、`router.rs::cache_ttl_zero_expires_immediately` |
| `policy.min_words` / `policy.max_chars` | 改了它，同一句话的判定翻转 / 413 边界移动 | 已有测试：`router.rs::policy_min_words_change_flips_a_short_sentence`、`policy_max_chars_change_moves_the_413_boundary` |
| `scheduler.debounce_ms` | — | 未实现（配置键存在，网关不读它） |
| `scheduler.max_inflight_per_plugin` | — | 未实现（配置键存在，调度不读它；`router.rs::per_plugin_cap_queues_only_that_plugin` 只断言请求不被拒绝） |

## 2. 可用性：故障注入

原则：**任何一档失败，用户最坏的结果是「这一段没译文」，绝不是「宿主卡住」或「返回错的东西」。**

故障注入靠两样现成的东西：`router.rs` 里可遥控的 `FakeEngine`（恒译 / 恒败 / 可调延迟）和 `engine.rs` 里的 wiremock 假上游（挂起 / 拒答 / 返回垃圾）。

| 故障 | 期望 | 状态 |
|---|---|---|
| 自有模型挂起 | 熔断，降级到下一档 | 已有测试：`engine.rs::timeout_in_first_tier_falls_back_to_second` |
| 两个模型档都失败 | 用免登录档 | 已有测试：`engine.rs::free_is_used_when_both_model_tiers_fail` |
| 免登录返回垃圾（没有汉字） | 判为失败，不缓存，换通道 | 已有测试：`engine.rs::garbage_without_han_is_rejected_and_falls_back` |
| 免登录返回原文（没译动） | 判为失败 | 已有测试：`guard.rs::candidate_equal_to_source_after_trim_fails_unchanged` |
| 译文丢了占位符（`{{0}}` 没还原） | 判为失败，换通道 | 已有测试：`engine.rs::dropped_placeholder_is_rejected_as_placeholder_left_and_falls_back` |
| 译文含拒答话术（「以下是翻译：」） | 剥掉前后缀；剥完为空则失败 | 已有测试：`engine.rs::refusal_prefix_is_stripped_before_unmask_and_guard`、`guard.rs::strip_refusal_removes_three_chinese_refus` / `strip_refusal_removes_three_english_refus` |
| 所有引擎全败 | `zh: null` + `miss`，不写缓存，下次还会重试 | 已有测试：`router.rs::engine_failure_returns_null_with_miss_reason`、`engine.rs::all_engines_failing_returns_none_and_records_every_attempt` |
| 缓存库打不开（测试用只读目录模拟） | 告警，禁用缓存继续服务 | 已有测试：`cli.rs::readonly_cache_path_still_starts_and_translates` |
| 缓存库能开但写失败 | 只记日志，译文照常返回 | 未实现（代码忽略了写错误，没有测试） |
| 配置文件语法坏了（启动时） | 报出行列号，退出；`--check` 也报 | 已有测试：`config.rs::syntax_error_is_an_error_with_a_line_number`、`cli.rs::check_syntax_error_reports_line` |
| 配置值非法（运行中 `PATCH /config`） | 400，文件不动 | 已有测试：`admin_api.rs::patch_config_invalid_choice_is_400_and_file_unchanged`、`patch_config_number_out_of_range_is_400`、`patch_config_unknown_key_is_400` |
| 端口被占 | 报错退出，不 panic | 已有测试：`cli.rs::occupied_port_fails_without_panic` |
| 网关完全不在 | 插件用默认策略，**不重试**，宿主不卡 | 已有测试（只覆盖 daemon）：`checks/orca-mockcdp.js` 断言 daemon 回落默认配置；钩子型适配器的 `_bsc_kit.py` 同样回落（`fetch_config` 失败返回 `None`），但 `checks/*-hook.py` 里没有对应断言 |
| 网关挂起不响应 | 插件的请求带超时，超时按「网关不在」处理 | 未实现（代码有：`_bsc_kit.py` 的 `fetch_config` 默认 2 s、omp 的 `AbortSignal.timeout(3000)`；没有测试） |

没有「配置坏了保留上一份好配置」这回事：网关不监听配置文件，启动时坏了就退出；运行中只有 `PATCH /config` 会改配置，而它写盘前先校验。

## 3. 低耦合：契约测试

**插件只依赖 4 个端点**（`/translate`、`/translate/batch`、`/config`、`/healthz`）。这条边界靠几层测试守住：

| 层 | 测什么 | 怎么测 | 状态 |
|---|---|---|---|
| 契约 | 端点的请求 / 响应形状 | `http_contract.rs`（healthz、404、UI、CORS）、`router.rs`（翻译端点）、`admin_api.rs`（管理端点） | 已有测试 |
| 缓存键 | 键算法有参照向量；改了管线版本键必须变 | `cache_key.rs` + `fixtures/cache-key-reference.json`（7 条） | 已有测试 |
| 边界 | 三份 `_bsc_kit.py` 逐字节相同 | `checks/kit-sync.py`（+ `--selftest`） | 已有测试 |
| 端到端 | 7 个插件在真实宿主里 | `checks/omp-demo.sh`、`checks/omp-display.sh`、`checks/codex-demo.sh`、`checks/hermes-demo.sh`、`checks/dsh-demo.sh`、`checks/ui-rust.js` | 已有测试（本机跑，不进 CI） |

契约以 `docs/core-architecture.md` §1 为准。只有一份网关实现，没有新旧对照测试。

## 4. 高内聚：一个模块一件事

```
crates/tcn-gateway/src/
├── mask.rs       遮罩与还原(纯函数,零 I/O)     ← 黄金数据 58 例
├── policy.rs     要不要译(纯函数,零 I/O)       ← 17 例回归
├── guard.rs      完整性与拒答检测(纯函数)
├── cache.rs      缓存键 + SQLite
├── router.rs     路由流水线:限长 → 策略 → 缓存 → 去重
├── engine/       引擎链
│   ├── mod.rs    调度:降级、每档 attempts
│   ├── openai.rs 自有模型 / 回退(同一协议)
│   └── free.rs   免登录两通道 + 粘性
├── manifest.rs   清单解析与版本核对
├── plugins.rs    注册表、状态、启停、doctor
├── records.rs    JSONL 记录
├── config.rs     JSON5 读、校验
├── registry.rs   配置项注册表
├── http.rs       路由(薄:解析 → 调 router → 序列化)
└── main.rs       --check / --write-defaults / 起服务
```

**验证**：没有自动化检查——`checks/all.sh` 与 CI 不看模块依赖。靠评审：`mask` / `policy` / `guard` 不得 `use` 任何 I/O；`http.rs` 不得含业务逻辑。

## 5. 可插拔：插件清单契约

一个 tcn 插件 = **一份清单 `tcn-plugin.json5`**，只依赖协议。

```json5
{
  name: "my-plugin",              // [a-z0-9][a-z0-9_-]{0,31},必须等于目录名
  version: "0.1.0",
  host: "claude-code",            // 宿主
  engine: "^0.2",                 // 内核版本范围
  protocol: 1,
  translate: { mode: "batch" },   // batch | stream | scan
}
```

| 要验证的 | 状态 |
|---|---|
| 清单合法：名字合规、版本与范围能解析、协议版本是正整数、`translate.mode` 只认三个值 | 已有测试：`manifest.rs` |
| 注册表按清单算状态；`doctor` 报出哪个插件不兼容、带修法 | 已有测试：`plugins.rs` |
| `tcn plugin validate <dir>` 命令 | 未实现（清单只在网关扫描时校验，结果看 `GET /plugins`） |
| 出厂七份清单随仓库自带（`plugins/<name>/tcn-plugin.json5`），干净检出下插件页就是七条 ready | 已有测试：`builtin_plugins.rs::every_builtin_plugin_is_registered_and_ready`、`manifests_match_the_adapters_they_describe`（版本、协议、翻译方式、与适配器包版本一致）。第三方清单仍手工放进插件目录，没有安装命令 |
| 插件在插件页被关掉后，它的 `/translate`、`/translate/batch` 一律 403，重新打开即恢复；没登记清单的插件不受影响 | 已有测试：`admin_api.rs::disabled_plugin_is_refused_on_translate_until_reenabled` |
| `SKILL.md` | 未实现 |

## 6. 崩溃隔离与沙箱

### 6.1 现状（重要）

**7 个插件都不在 tcn 的进程里跑。** 它们各自活在宿主进程里：

| 插件 | 运行在 | 崩了会怎样 |
|---|---|---|
| omp | omp 的扩展运行时 | omp 捕获；该扩展本次会话失效 |
| Codex / Claude | 回合结束起的**子进程** | 进程退出；那一回合没译文 |
| Hermes | Hermes 的插件加载器 | Hermes 捕获；卡片不发 |
| dsh | 浏览器页面 | 浏览器捕获；那一回合没卡 |
| Orca / WorkBuddy | 浏览器页面（CDP 注入） | 同上 |

**所以「插件拖垮 tcn」在架构上不成立**——这是白捡的隔离。tcn 自己的崩溃面只有网关进程。

### 6.2 tcn 自己不能崩

| 风险 | 防线 | 状态 |
|---|---|---|
| 某个请求 panic | release 构建配置了 `panic = "abort"`：进程直接退出，**不是**「单请求 500、进程活」。批量端点里单个任务 panic 会落成 `miss: "internal_error"`，但只在非 abort 构建（测试）下成立 | 未实现（没有注入 panic 的测试） |
| 缓存库损坏 / 打不开 | 禁用缓存继续服务 | 已有测试：`cli.rs::readonly_cache_path_still_starts_and_translates` |
| 配置坏了 | 启动时退出；运行中 PATCH 写前校验 | 已有测试：`config.rs`、`admin_api.rs`（§2） |
| 请求洪峰 | 背压 429 | 已有测试：`router.rs::queue_overflow_is_429_with_retry_after` |
| Ctrl+C / SIGTERM | 优雅退出，退出码 0 | 已有测试：`cli.rs::sigterm_exits_zero_and_reports_stopped` |

### 6.3 进程内第三方代码

未实现，也没有需求：没有任何插件跑在 tcn 进程里。要不要支持见 §10。

## 7. 加载、热加载、协议版本

### 7.1 加载时机（tcn 管不着，只能约定）

| 插件 | 谁加载 | 什么时候 | tcn 能做什么 |
|---|---|---|---|
| omp | omp | omp 启动时加载；每回合开始带 `If-None-Match` 查一次 `/config`，没变就是 304 | 无 |
| Codex / Claude | 宿主 | 回合结束起进程 | 无（天然按需） |
| Hermes | Hermes | 启动时 | 无 |
| dsh | 浏览器 | 页面加载 | 无 |
| Orca / WorkBuddy | **tcn 的 daemon** | daemon 发现目标页面 | **有**：daemon 按需注入，页面不在就不注入 |

**结论**：除了 daemon 管的两个，其余插件的加载由宿主决定。「插件空闲时 CPU / 内存」的检查：未实现。

### 7.2 热加载

| 对象 | 状态 | 机制 |
|---|---|---|
| **配置**（管理界面改，`PATCH /config`） | 已有测试 | 写回文件 → 立即重载 → `version` 变 → 插件下次 `GET /config` 不是 304。`admin_api.rs::patching_engine_config_rebuilds_the_engine`、`patching_non_engine_config_does_not_rebuild_the_engine` |
| **配置**（手工编辑文件） | 未实现 | 网关不监听文件，改完要重启 |
| **插件代码**（omp / dsh） | 宿主级 | link 形式安装，改文件即生效 |
| **插件代码**（钩子类） | 天然热 | 每回合新进程 |
| **插件代码**（Orca / WorkBuddy） | 未实现（代码有，无测试） | daemon `fs.watchFile` 盯 `inject.js` → 重注入；网关配置 `version` 变 → 重注入 |
| **tcn 自己** | 未实现 | 只有 Ctrl+C / SIGTERM 优雅退出；没有「新进程起来 → 健康检查 → 旧的退出」的重启编排 |

### 7.3 协议版本：插件声明依赖的内核版本

```
GET /healthz → { "ok": true, "protocol": 1, "version": "0.2.0" }
```

**方向是反的：不是网关迁就旧插件，是插件自己说清楚要什么。** 每个插件在清单里声明自己要的版本（`engine` 范围 + `protocol`），网关扫描插件目录时逐个核对。

| 规则 | 状态 |
|---|---|
| `/healthz` 带 `protocol` + `version`，且 `Cache-Control: no-store`（插件靠它判断网关在不在） | 已有测试：`http_contract.rs::healthz_is_200_and_reports_protocol_and_version`、`healthz_has_no_cache_headers_that_would_hide_a_restart` |
| 清单的 `engine` 范围 / `protocol` 与网关对不上 → 该插件 `incompatible`，原因带修法，不猜着跑 | 已有测试：`plugins.rs::engine_too_old_is_incompatible_with_reason`、`protocol_mismatch_is_incompatible`、`manifest.rs` |
| `GET /plugins` 的 `doctor` 块报出哪个插件不兼容 | 已有测试：`plugins.rs::doctor_report_lists_every_problem_with_its_fix` |
| 插件启动时自己调 `/healthz` 比版本、不匹配就拒绝工作 | 未实现（没有任何插件这么做；核对只在网关侧） |

`protocol` **只在破坏性变更时**升。加字段、加端点不升；插件**必须忽略**不认识的字段。网关**不维护任何「旧插件兼容表」**。

## 8. 调试能力

| 需要 | 现在 | 状态 |
|---|---|---|
| 这段为什么没译 | `GET /records/search?q=<rid>` 看 `outcome` / `attempts`；`GET /records?with_text=1` 附原文；管理界面记录页 | 已有测试：`admin_api.rs::records_search_hits_and_rejects_empty_query`、`records.rs::outcome_field_records_skip_and_miss_without_text` |
| 网关现在用什么配置 | `GET /config`；管理界面设置页 | 已有测试：`admin_api.rs::get_config_masks_secrets_and_reports_registry_and_version` |
| 某插件的状态和版本要求 | `GET /plugins`；管理界面插件页 | 已有测试：`admin_api.rs::plugins_three_good_are_ready`、`plugins_broken_manifest_is_invalid_with_problem` |
| 试一句看怎么译 | 管理界面「翻译」视图 | 已有测试：`admin_api.rs::translate_appends_a_record`、`checks/ui-rust.js` |
| 网关起没起、跑了多久 | `GET /status`；概览页 | 已有测试：`admin_api.rs::status_reports_gateway_config_plugins_cache_records` |
| 网关日志 | 只有终端 stdout / stderr；没有日志文件 | 未实现（没有 `tcn logs`） |
| 模拟某个故障 | 只在测试里（`FakeEngine`、wiremock）；运行时没有开关 | 未实现 |
| 性能剖析 | — | 未实现 |
| 插件单独跑 | 各 `checks/*-demo.sh` | 已有测试（本机跑） |

## 9. 验证金字塔（总数）

```
端到端    7 个插件 × 真实宿主 + 管理界面      checks/*-demo.sh、omp-display.sh、ui-rust.js     本机,联网,不进 CI
适配器    钩子 / 插件脚本 / daemon 的行为     checks/*-hook.py、hermes-plugin.py、kit-test.js、
                                              kit-sync.py、install-wizard.py、orca-mockcdp.js   all.sh + CI(py / node 矩阵)
Rust      单元 + 集成(wiremock 假上游、契约)  cargo test --workspace                             all.sh + CI(rust)
静态      fmt、clippy                          cargo fmt --check、cargo clippy -D warnings        all.sh + CI(rust)
```

`checks/all.sh` 是本地与 CI 共用的离线自检（不联网、不需要真实宿主）：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`checks/kit-sync.py`（含 `--selftest`）、`checks/dsh-demo/kit-test.js`、`checks/codex-hook.py`、`checks/claude-hook.py`、`checks/install-wizard.py`、`checks/hermes-plugin.py`、`checks/omp-links.py`（需要 bun，没有则跳过）、`checks/orca-mockcdp.js`；`--fast` 之外的 `checks/inject-sel.py` 与 `checks/orca-browser.js` 需要本机 Chrome。

CI（`.github/workflows/checks.yml`）三个 job：`rust`（stable，fmt / clippy / test）、`py`（3.10–3.13，适配器钩子检查，只用标准库）、`node`（18 / 20 / 22，语法、dsh 纯函数、mock CDP、真实 Chrome 里的页面脚本与选择器）。端到端依赖本机宿主，不进 CI。

每一层都能单独跑、单独红。

## 10. 需要你定的

1. **进程内第三方插件要不要支持**（WASM）？不支持的话 §6.3 到此为止，架构简单很多。
2. **优雅重启**（新进程起来 → 健康检查 → 旧的退出）要不要做？个人工具也许不需要。
3. **配置文件监听热重载**：要不要做（手工编辑保存即生效）？现状是只有 `PATCH /config` 会重载，手工改完要重启。
4. **`scheduler.max_inflight_per_plugin` 与 `scheduler.debounce_ms`**：实现它们，还是从配置和注册表里删掉？现在设置页上能改，但不影响任何行为。
