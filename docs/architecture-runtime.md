# tcn 运行架构:用户配置、插件生命周期、闭环

> 状态:**方案,待实施**。实施时以本文为准;与代码不一致时改本文并注明原因。
> 产品事实见 [PRODUCT.md](../PRODUCT.md)。

## 0. 一句话

tcn = **一个翻译核心(Rust 单二进制)+ 七个插件(每个 agent 一个)+ 一个管理界面**。核心只管翻译,其余都是插件。译文永不进入模型上下文。

## 1. 用户级配置:初始化与使用

### 1.1 目录布局

tcn 把**所有**用户数据放在一个根目录下。默认 `~/.tcn`,可用环境变量 `TCN_HOME` 覆盖。

```
~/.tcn/
├── config.json5          # 用户配置(带注释,唯一的配置入口)
├── bin/
│   ├── tcn               # 主二进制(gateway + CLI 子命令)
│   └── tcn-<version>     # 保留上一版,升级失败可回滚
├── plugins/              # 插件登记(每个插件一份清单)
│   ├── omp.json5
│   ├── codex.json5
│   └── …
├── data/
│   └── translate-cache.db    # SQLite 缓存(原文 ↔ 译文)
├── logs/
│   ├── tcn.jsonl         # 运行日志(JSONL,自动轮转)
│   └── records.jsonl     # 翻译记录:每条译文的来历
├── run/
│   └── tcn.pid           # 运行中的网关 pid + 端口
└── backups/              # 改动用户文件前的备份
```

**规矩**:除了 `~/.tcn/`,tcn 只往各宿主自己的目录写插件文件(见 §2.2),别的地方不碰。

### 1.2 首次初始化(`tcn init`)

一条命令,幂等(重复跑不会覆盖已有配置):

```
$ tcn init
tcn 0.2.0 → /Users/you/.tcn

✓ 写入 config.json5(38 项,带注释)
✓ 建目录 data/ logs/ run/ backups/
✓ 扫描本机已装的 agent:
    omp        已装插件  ✓
    codex      未装
    claude     未装
    …
✓ 网关已启动  127.0.0.1:18080  (pid 1234)
✓ 管理界面    http://127.0.0.1:18080/ui

下一步(任选):
    tcn install codex claude     装插件
    打开管理界面点按钮
    或在 agent 里说:帮我装 tcn 的 codex 插件
```

`tcn init` 做的事,**每一步都可单独重跑**:

| 步骤 | 做什么 | 幂等性 |
|---|---|---|
| 建目录 | `~/.tcn` 下六个子目录 | 已存在就跳过 |
| 写配置 | 从内置模板生成 `config.json5` | **已存在不动**;模板有新键时追加并标注 `# 新增于 x.y.z` |
| 扫描 agent | 探测本机装了哪些宿主、插件装没装 | 只读 |
| 起网关 | 后台启动,写 `run/tcn.pid` | 已在跑就复用 |
| 自检 | 试译一句,确认核心通 | 只读 |

### 1.3 配置文件:`config.json5`

为什么是 JSON5:能写 `//` 注释(用户理解每个键靠它)、尾逗号、无引号键;Python / Node / Rust 三端都有可靠解析器,Bun 可直接 `import`。

```jsonc
{
  // ===== 网关 =====
  gateway: { host: "127.0.0.1", port: 18080 },

  // ===== 翻译策略(核心是权威,下发给所有插件)=====
  policy: {
    min_chars: 6,      // 短于此不译(拦碎片,如 "OK")
    min_words: 2,      // 至少几个英文单词才算一句话
    han_run: 4,        // 连续几个汉字 = 已是中文
    request_timeout_s: 8,
  },

  // ===== 显示(每个插件按自己的能力实现,做不到的项忽略)=====
  display: {
    mode: "bilingual",     // "bilingual" | "zh_only" | "off"  ← off 必须加引号!
    style: "card",         // "card" | "inline" | "compact"
    translate_code: false, // true = 译代码块里的独立注释行
    translate_thinking: true,
    max_chars: 2000,
  },

  // ===== 翻译引擎(留空 = 只用免登录通道,零配置)=====
  translator: {
    base_url: "",          // 填了就优先用你的模型(OpenAI 兼容)
    model: "",
    fallback: { base_url: "", model: "" },
  },

  // ===== 各插件自己的设置(见 §2.3)=====
  plugins: {
    omp:    { /* … */ },
    codex:  { /* … */ },
  },
}
```

**写回规则**(管理界面 / CLI 改配置时):

- **按行改写**,不用库序列化——用户的注释、空行、顺序一条不动。
- 写前先备份到 `~/.tcn/backups/config.<时间戳>.json5`。
- 写后校验能解析;解析失败回滚到备份。
- 热重载:网关监听文件,保存后下一轮生效。

### 1.4 日常使用

| 想做什么 | 命令 | 或 |
|---|---|---|
| 装插件 | `tcn install <插件…>` | 界面点按钮 / 告诉 agent |
| 看状态 | `tcn status` | 界面概览 |
| 改配置 | 直接编辑 `~/.tcn/config.json5` | 界面「显示」页 |
| 查译文 | `tcn search <关键词>` | 界面「记录」页 |
| 看日志 | `tcn logs -f` | — |
| 体检 | `tcn doctor` | — |
| 卸载插件 | `tcn uninstall <插件…>` | — |
| 彻底移除 | `tcn uninstall --purge` | — |

## 2. 插件:运行时与生命周期

### 2.1 关键事实

**tcn 不运行插件。** 每个插件活在它宿主自己的进程/页面里,由宿主拉起和回收:

| 插件 | 运行在 | 谁拉起 | 活多久 | 怎么更新 |
|---|---|---|---|---|
| omp | omp 进程 | omp | 随会话 | 重开会话 |
| codex / claude | 独立进程 | 宿主每回合 | 单次钩子 | 下一回合 |
| hermes | Hermes 进程 | Hermes | 随会话 | 重启 Hermes |
| dsh | 浏览器页面 | dsh | 随页面 | dsh 自带 HMR,或刷新 |
| orca / workbuddy | 宿主页面 | **tcn 的 daemon 注入** | 随页面;页面重载后 daemon 重注 | daemon 检测到配置变化即重注 |

所以 tcn 对插件能做的只有三件事:**登记**(装了什么)、**探测**(还在不在、通不通)、**引导**(告诉用户下一步)。

### 2.2 安装 = 把文件放到宿主认的位置

每个宿主认的位置不同,这是宿主的规矩,tcn 照做:

| 插件 | 放哪 | 怎么登记 | 需要用户本人做的 |
|---|---|---|---|
| omp | `~/.omp/plugins/`(`omp install <目录>`) | omp 的 lock 文件 | — |
| codex | `~/.codex/bsc-bilingual/` 两个文件 | 并进 `~/.codex/hooks.json`(只增不删) | 在 Codex 里 `/hooks` 信任 |
| claude | `~/.claude/plugins/` | `claude plugin install` | — |
| hermes | `~/.hermes/plugins/<name>/` | `hermes plugins enable` | 交互终端里授予 `conversation.cards` |
| dsh | `~/.dsh/profiles/<p>/node_modules` | `dsh plugin --profile <p> add` | — |
| orca | (无文件) | daemon 轮询 CDP 端口 | 带 `--remote-debugging-port=9222` 启动 Orca |
| workbuddy | (无文件) | 同上 | `WORKBUDDY_REMOTE_DEBUGGING_PORT=9333` 启动 |

### 2.3 插件清单:`tcn.plugin.json5`

每个插件一份清单,放在 `~/.tcn/plugins/<name>.json5`。它是 tcn 看插件的**唯一**依据——加一个插件 = 加一份清单,不改核心代码。

```jsonc
{
  name: "codex",
  version: "0.2.0",
  kind: "hook",              // hook | extension | page
  // 这个插件能实现哪些显示配置(做不到的项核心照样下发,插件忽略)
  capabilities: ["mode", "translate_code", "max_chars"],
  // 装到哪、怎么探测
  install: {
    files: ["~/.codex/bsc-bilingual/stop_hook.py", "~/.codex/bsc-bilingual/_bsc_kit.py"],
    registry: "~/.codex/hooks.json",
    detect: "registry-has:Stop[].hooks[].command~=_bsc_kit",
  },
  // 需要用户本人做的(安装向导如实提示,不替做)
  manual: ["在 Codex 里运行 /hooks 信任 bsc-bilingual"],
  // 这个插件的默认配置(用户可在 config.json5 的 plugins.<name> 覆盖)
  config: { timeout_s: 6, total_timeout_s: 9 },
}
```

**`kind` 决定生命周期形态**(见 §2.1):`hook` = 每回合新进程;`extension` = 宿主进程内常驻;`page` = 页面注入。

### 2.4 状态机

tcn 眼里每个插件只有这几个状态:

```mermaid
stateDiagram-v2
    [*] --> 未安装
    未安装 --> 已安装: tcn install
    已安装 --> 需确认: 探测到"需要用户本人做"的步骤未完成
    需确认 --> 已就绪: 用户在宿主里确认
    已安装 --> 已就绪: 探测通过
    已就绪 --> 失联: 宿主没开 / 网关没起 / 配置不合法
    失联 --> 已就绪: 原因消除
    已就绪 --> 未安装: tcn uninstall
    需确认 --> 未安装: tcn uninstall
```

| 状态 | 含义 | 界面上 |
|---|---|---|
| 未安装 | 清单有,但宿主目录里没有文件 | 进「开始使用」引导条 |
| 已安装 | 文件在,但还没验证通 | 灰 |
| 需确认 | 有只能用户本人做的步骤(信任 / 授权) | 琥珀 + 说明怎么做 |
| 已就绪 | 装了、通了 | 实心 |
| 失联 | 之前就绪,现在不通 | 红 + 原因 |

### 2.5 运行时:插件和核心怎么交互

**只有一条通道:HTTP。** 插件不 import 核心的代码,不共享内存。

```
插件启动 ──→ GET /config(带 ETag)──→ 拿到策略 + 自己的配置
                                            │ 304 = 没变,复用
有文本要译 ─→ POST /translate/batch ──→ [{zh, cached, rid}, …]
                                            │
网关改配置 ─→ 文件变化 ─→ 插件下次 GET /config 拿到新值
```

**契约(4 个端点,插件只依赖这些)**:

| 端点 | 用途 | 谁用 |
|---|---|---|
| `GET /config` | 下发策略 + 显示配置 + 调用插件自己的配置 | 全部 7 个 |
| `POST /translate` | 单段 | omp、Orca |
| `POST /translate/batch` | 多段并发,顺序与输入一致 | Codex、Claude、Hermes、dsh |
| `GET /healthz` | 探活 | CLI、界面 |

**`rid` 规约**:插件发的每个请求带 `rid`,格式 `<插件名>-<类型>-<序号>`,如 `omp-text-3`。网关原样回显并记进翻译记录——这是「谁用了翻译」能追溯的唯一依据。

**零污染**:插件只读宿主的消息、只往显示层写。不碰模型请求、不写会话记录。这条无法靠测试穷举,靠结构保证——插件代码里没有任何往输入框派发或改写消息数据的路径。

## 3. 闭环:配置、记录、清理

### 3.1 配置的一生

```
tcn init 写模板 ─→ 用户编辑 / 界面改 ─→ 网关热重载 ─→ 插件下一轮拿到
                        │
                        └─→ 写前备份到 backups/ ─→ 保留最近 20 份
```

| 事件 | 发生什么 |
|---|---|
| 保存 | 网关监听到文件变化 → 重新解析 → 合法则切换,非法则**保留上一份好配置**并记一条 `config.invalid` |
| 版本升级带来新键 | `tcn init` 再跑一次:新键追加进文件并标注来源,**已有值不动** |
| 想回退 | `tcn config rollback` 列出备份,选一份还原 |

### 3.2 记录的一生(两份 JSONL)

| 文件 | 记什么 | 谁写 | 谁读 |
|---|---|---|---|
| `logs/tcn.jsonl` | 运行事件:启动、配置变更、请求失败、告警 | 网关、CLI | `tcn logs`、排障 |
| `logs/records.jsonl` | **每条译文**:谁发起、哪个引擎、耗时、质量信号 | 网关 | 界面「记录」页、`tcn records` |

翻译记录的一行:

```jsonl
{"ts":"2026-12-21T11:30:01.123","rid":"omp-text-3","plugin":"omp","engine":"free","channel":"edge","ms":2140,"cached":false,"chars":63,"policy":"ok","mask":"intact","quality":"good","src":"The build finished…","zh":"构建顺利完成…"}
```

| 字段 | 取值 |
|---|---|
| `engine` | `model`(自有)/ `fallback` / `free` |
| `channel` | 免登录时具体哪个通道:`edge` / `google-gtx` |
| `policy` | `ok` / `too_short` / `already_zh` / `no_english` / `code_only` |
| `mask` | `intact`(技术标记全在)/ `lost`(译文丢了占位符,已丢弃) |
| `quality` | `good` / `degraded`(走了回退或通道换挡)/ `failed` |

**隐私**:记录里有原文和译文。它们来自用户和模型的对话——**只存本机,不上传**。`config.json5` 里可关:`records: { keep_src_zh: false }` 只留元数据。

### 3.3 清理

| 对象 | 策略 | 命令 |
|---|---|---|
| `logs/*.jsonl` | 单文件超 10 MB 轮转 → `.1`(保留 3 份) | 自动;`tcn logs --rotate` 手动 |
| `records.jsonl` | 同上;默认保留 30 天 | `tcn records --purge 7d` |
| 缓存 `translate-cache.db` | 条目 30 天过期;库超 50 MB 时 `VACUUM` | 自动;`tcn cache clear` 清空 |
| `backups/` | 每种文件保留最近 20 份 | 自动 |
| `bin/tcn-<旧版本>` | 只留上一版 | `tcn upgrade` 时滚动 |

**启动时自动做**:网关每次启动跑一遍清理(过期缓存、旧日志、旧备份),不另起定时器。

### 3.4 体检与自愈(`tcn doctor`)

逐项检查,每项给「通 / 不通 + 怎么修」:

| 检查 | 不通时提示 |
|---|---|
| 网关在跑吗 | `tcn start` |
| 配置能解析吗 | 指出第几行什么错;`tcn config rollback` 可回退 |
| 翻译通吗(试译一句) | 免登录通道要能访问外网;或填自己的模型 |
| 每个插件:装了吗 / 通吗 | 进对应引导 |
| 日志里有近期告警吗 | `tcn logs --errors` |
| 有新版本吗 | `tcn upgrade` |

## 4. 升级与卸载

| 命令 | 做什么 |
|---|---|
| `tcn upgrade` | 下载新版到 `bin/tcn-<新版本>` → 原子替换 → 旧版改名 `tcn-<旧版本>` 保留 → 重启网关 → 跑 `doctor`。任一步失败回滚 |
| `tcn uninstall <插件…>` | 只删插件文件 + 各宿主里的登记(只删自己的,别人的不动);改过的宿主文件先备份 |
| `tcn uninstall --purge` | 卸全部插件 → 停网关 → **问一次确认** → 删 `~/.tcn`。宿主里的备份 `.bsc-bak` 一并列出,由用户决定留不留 |

## 5. 三种使用方式,同一套数据

| 方式 | 给谁 | 怎么工作 |
|---|---|---|
| **CLI** `tcn …` | 熟悉终端的人 | 直接调网关的 HTTP API |
| **界面** `/ui` | 想点按钮的人 | 同一套 API,浏览器里 |
| **agent + SKILL.md** | 想说一句话的人 | agent 读 `SKILL.md`,照着调 `tcn` CLI |

三者等价:`SKILL.md` 教 agent 用的就是 CLI 命令;界面按钮背后也是它们。**没有第四种逻辑**。

## 6. 实施顺序(TDD)

每一项**先写测试,再写实现**。测试分三层:

| 层 | 测什么 | 怎么跑 | 多快 |
|---|---|---|---|
| 单元 | 遮罩、策略判定、切段、配置读写 | `cargo test` | 秒级,进 CI |
| 契约 | 4 个端点的请求/响应形状;**新旧网关同请求同响应** | 对照测试 | 秒级,进 CI |
| 端到端 | 7 个插件在真实宿主里的效果 | 各 `*-demo.sh` | 分钟级,本机 |

| 期 | 内容 | 验收(先写这个) |
|---|---|---|
| **一** | 核心:策略 / 缓存 / 遮罩 / 引擎链 / 4 个端点 / JSON5 / JSONL | 单元 + 契约全绿;基准:冷启动 < 10 ms、缓存命中 < 0.1 ms、RSS < 10 MB |
| **二** | `tcn init` / `install` / `status` / `doctor` / `logs` / `search`;钩子改调 `tcn` | 全新克隆里 `tcn init` 一条命令走通;7 个插件**不改代码**端到端全过 |
| **三** | 插件清单化 + 记录视图 + 界面重做(tcn 品牌,安静克制) | 界面检查全绿;`PRODUCT.md` 的每条原则有对应断言 |
| **四** | `upgrade` / `uninstall --purge` / 清理策略 / `SKILL.md` | 升级失败能回滚;agent 按 SKILL.md 走通安装 |

期一验收通过后**删除 Python 网关**(你的决定),不留第二份实现。
