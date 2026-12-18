# bsc-omp-bilingual · omp 插件

在 omp 的助手正文与思考块下方显示中文译文。**纯显示**:会话记录、`/export`、发给模型的上下文都保持原文——这是 omp 对这两个渲染器接口的契约。

译文来自 Bilingual-Sidecar 的**翻译网关**(`bsc-gateway`,默认 `http://127.0.0.1:18080`)。插件不读配置文件:启动时和每条回答开始前向网关要一次配置(带版本号,没变就是 304),所以改了 `config.yaml` 保存,下一条回答就按新设置显示。

## 安装

```bash
# 1. 在 Bilingual-Sidecar 仓库根目录起网关(零配置即可用:默认走免登录公共翻译)
./start.sh

# 2. 安装插件(标准插件,link 形态:改源码即生效)。这会写 ~/.omp/plugins/,是你的用户级配置
omp install packages/omp-bilingual

# 3. 直接用 omp,不需要带任何参数
omp
```

依赖 omp 的设置项 `extensionRenderers.assistantText`(正文渲染器)。你**没有显式配过**时,插件会在内存里把它打开(不落盘);你显式关过就以你为准(Tools → Extensions)。

## 配置

| 要改什么 | 在哪里改 | 默认 |
|---|---|---|
| 网关地址 | 环境变量 `BSC_GATEWAY_URL` | `http://127.0.0.1:18080` |
| 显示模式 / 样式 / 是否译代码与思考 / 译文上限 | 仓库根 `config.yaml` 的 `display` 段 | 见下表 |
| 哪些链接可跳转 | 仓库根 `config.yaml` 的 `links` 段 | `url` `path` `issue` |
| 该不该译的阈值 | 仓库根 `config.yaml` 的 `policy` 段 | 见 `config.yaml` 注释 |
| issue / PR 跳转的目标仓库 | 环境变量 `BSC_REPO_URL` | 未设(不跳) |
| 路径跳进编辑器 | 环境变量 `BSC_EDITOR_URL`(形如 `vscode://file/<绝对路径前缀>`) | 未设(用 omp 原生的路径识别) |

### 显示效果(来自 `config.yaml` 的 `display`)

| 配置项 | 取值 | omp 里的效果 |
|---|---|---|
| `mode` | `bilingual` | 原文下跟译文(默认) |
| | `zh_only` | 只显示译文 |
| | `"off"` | 不译(注意加引号:YAML 把裸 `off` 读成布尔) |
| `style` | `card` | 引用块:`▏ [译] …`(默认) |
| | `inline` | 紧贴原文,无引用标记 |
| | `compact` | 单行 `译 …` |
| `translate_code` | `false` / `true` | 译代码块里独立的注释行(`#` / `//` / `--`);代码行与行尾注释逐字原样,没有注释的代码块不译。开启后代码块只显示一次(译文版) |
| `translate_thinking` | `true` / `false` | 思考内容是否译(`│ 译 …`) |
| `max_chars` | 数字 | 单条译文的显示上限,超出截断加 `…` |

### 快速跳转(来自 `config.yaml` 的 `links.providers`)

| provider | 效果 |
|---|---|
| `url` | 译文里的 http(s) 链接可点 |
| `issue` | `#42` → 仓库的 issue 页(需设 `BSC_REPO_URL`) |
| `path` | `路径:行号`。**omp 原生就识别**(前面的 `🟦` 标记),所以默认不动它;设了 `BSC_EDITOR_URL` 才包成显式链接跳进编辑器 |

译文里的 URL、`#42`、`路径:行号` 在送翻译前会被遮罩保护,机翻不会把它们改坏。

## 检索

```bash
./logs.sh search <关键词>      # 在译过的原文 / 译文里找,最近的在前
./logs.sh rid <请求ID>         # 一条翻译请求的全链路(omp → 网关 → 每一档 → 结果)
```

## 日志

走 omp 官方通道 `pi.logger`,消息带 `bsc.` 前缀,落在 `~/.omp/logs/omp.<日期>.<pid>.log`(omp 自动补 `sessionId`)。

```bash
./logs.sh omp          # 只看本插件的日志
./logs.sh errors       # 所有组件的 warning / error
```

某段没出译文时,先看网关日志(`./logs.sh rid <id>`)里 `translate.start` 行的 `skip` 字段:它直接写明是为什么跳过的(`short` / `already_zh` / `no_latin_words`)。译文 1–5 毫秒就返回的是缓存命中。

## 已知限制

- 思考块没有「结束」信号:最后一段要等文本停稳 1 秒才译。
- `translate_code: true` 只译代码块里**独立**的注释行;行尾注释(`code()  # note`)算代码,不译。
- 网关没在运行时插件不会报错,只是不显示译文(日志里一条 `config.load_failed`)。
- omp 的渲染器接口以本机 omp 版本为准(开发时是 19.8)。
