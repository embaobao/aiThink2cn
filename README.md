# Bilingual-Sidecar

[English](README.en.md) · 中文

零侵入的中英双语外挂套件:把 AI 回答里的英文**正文、思考过程、代码说明**翻译成中文,显示在**宿主自己的界面里**。
不改发往模型的 Prompt / 参数 / 工具定义;**译文只进界面,不进对话历史**。**不配置任何翻译模型也能用。**

```text
• The build finished without errors, and all three checks passed.      ← 原文
  ↳ Hook · 构建顺利完成，三项检查均通过。                                  ← Codex
  │ 译 让我先检查一下仓库的当前状态。                                       ← omp(思考)
  ▏ [译] 详情请参见 https://github.com/embaobao/aiThink2cn/pull/7 ，       ← omp(正文,链接可点)
```

## 七个宿主,一个翻译网关

| 宿主 | 形态 | 译文在哪 | 安装 |
|---|---|---|---|
| **omp** | 原生插件 | 正文 / 思考块正下方,逐段内联 | `python3 scripts/install.py omp` |
| **Hermes** | 原生插件 | 回答结束后一张译文卡片 | `python3 scripts/install.py hermes` |
| **Codex** | `Stop` 钩子 | 回合结束后 `↳ Hook · 译文` | `python3 scripts/install.py codex` |
| **Claude Code** | 官方插件(`Stop` 钩子) | 回答之后紧跟译文 | `python3 scripts/install.py claude` |
| **DeepSeek Harness**(dsh) | 官方 Web 插件 | 回合尾部译文卡,或每条回复一个「译」按钮 | `python3 scripts/install.py dsh` |
| **Orca**(macOS) | CDP 注入 | 页面消息下方译文卡片 | 带调试端口启动 Orca(不用装) |
| **WorkBuddy** | CDP 注入 | 页面消息下方译文卡片 | 带调试端口启动 WorkBuddy(不用装) |

另外有一个可选的 **CLI 旁路代理**(`bsc-proxy`,:18081):给没有插件机制的 CLI 用,把 `OPENAI_BASE_URL` 指过去即可,OpenAI / Anthropic 双协议透明转发。

### 能力矩阵

| | omp | Hermes | Codex | Claude Code | dsh | Orca | WorkBuddy |
|---|---|---|---|---|---|---|---|
| 正文 | ✅ 逐段 | ✅ 整卡 | ✅ 整回合 | ✅ 整回合 | ✅ 整回合 | ✅ 逐元素 | ✅ 逐条 |
| 思考 | ✅ | 需开 `stream_reasoning_deltas` | 加密,拿不到 | 未做 | ✅ | ✅ | 未核实 |
| 显示模式 / 样式 | ✅ 全部 | `mode` | `mode` | `mode` | `dsh_form` | `mode`(手选优先) | `mode` |
| 代码块送译开关 | ✅ | ✅ | ✅ | ✅ | ✅ | 恒不译(宿主渲染代码) | 恒不译 |
| 链接可点 | ✅ URL / issue / 路径 | 原生 | 原生 | 原生 | 原生 | 卡片 ↔ 原文互跳 | 原生 |

各宿主做不到的配置项会**静默忽略**,不会报错;细节见各适配器目录的 `README.md`。WorkBuddy 的页面选择器只对照应用包里的类名验证过,**还没在真实运行的 WorkBuddy 上核实**(没有则只出现工具条、没有译文卡,页面不会坏)。

## 架构

**微内核 + 可插拔适配器**:一个翻译网关是所有适配器的唯一入口;适配器只向网关要配置、调翻译接口。

```mermaid
flowchart LR
  C[(config.yaml)] -->|改了保存即生效| G
  subgraph GW["translate-gateway :18080"]
    G["/config 下发策略 + 显示 + 链接"]
    T["/translate · /translate/batch"]
    K["内核:候选链 + 缓存 + 守卫"]
    M["/ui 管理界面 · /status · /search"]
    T --> K
  end
  O[omp 插件] --> T
  H[Hermes 插件] -->|批量并发| T
  X[Codex Stop 钩子] -->|批量并发| T
  L[Claude Code 插件] -->|批量并发| T
  DS[dsh Web 插件] -->|批量并发| T
  D[daemon] -->|CDP 注入| P[Orca / WorkBuddy 页面]
  P --> T
  S["bsc-proxy :18081(可选)"] --> K
  U[没有插件的 CLI] --> S
  B[浏览器] --> M
```

- **翻译候选链**:你配的模型 → 回退模型 → **免登录公共翻译**(微软 Edge / Google GTX,不需要密钥)。前两档留空就是零配置。
- **技术片段遮罩**:送翻译前把代码块、行内代码、URL、`路径:行号`、`#issue` 换成占位符,译后还原并审计——机翻不会把可跳转的标记改坏。
- **零污染**:端到端检查专门断言译文不在发给模型的历史里、不在落盘的会话记录里。
- 统一日志 + 请求 ID:`./logs.sh rid <id>` 看一条翻译请求从宿主到内核的全链路。

设计思路借鉴 [`WhiteBr1ck/agy-powertools`](https://github.com/WhiteBr1ck/agy-powertools)(XML `<source_text>` 防指令劫持、输出侧校验、防污染缓存;免登录翻译引擎移植自该项目,MIT,见 `NOTICE`)。各宿主插件化可行性的摸底依据见 `docs/reviews/`。

## 安装

依赖:Python ≥3.10、Node ≥18、`uv`。三步:

```bash
git clone https://github.com/embaobao/aiThink2cn.git && cd aiThink2cn
uv sync && npm install
./start.sh                                          # 1. 翻译网关 :18080 + 页面注入 daemon
python3 scripts/install.py                         # 2. 列出各助手的安装计划(还没动任何文件)
python3 scripts/install.py --yes omp codex          #    确认后真的装(只装你用的)
```

第 2 步的安装向导默认只打印计划,加 `--yes` 才写你的用户目录;改到的每个已有文件都先备份成 `.bsc-bak`,并且只增不删。`--uninstall` 卸载。

**管理界面**:网关跑起来后打开 <http://127.0.0.1:18080/ui> —— 看网关与各助手的安装状态、复制安装命令、调显示效果(右侧用真实译文实时预览)、检索译过的内容。不想开界面也行,所有设置都在 `config.yaml` 里。

**页面注入型宿主**(Orca / WorkBuddy)不用装插件,带调试端口启动即可,译文自动注入页面:

```bash
open -a "Orca" --args --remote-debugging-port=9222
WORKBUDDY_REMOTE_DEBUGGING_PORT=9333 open -a WorkBuddy
```

各宿主的细节与限制:[omp](packages/omp-bilingual/README.md) · [Hermes](packages/hermes-bilingual/README.md) · [Codex](packages/codex-bilingual/README.md) · [Claude Code](packages/claude-bilingual/README.md) · [DeepSeek Harness](packages/dsh-bilingual/README.md) · [Orca / WorkBuddy](packages/orca-injector/README.md)

免登录翻译需要能访问 `edge.microsoft.com` 和 `translate.googleapis.com`(实测 2–3 秒出译文)。想要更好的译文,在 `config.yaml` 的 `translator` 段填 `base_url` / `model`,会优先用你的模型。

## 配置(`config.yaml`)

所有可配项都在根 `config.yaml`,**改了保存、下一回合生效**,不用重启任何东西(网关热重载;非法值退回默认,语法错误保留上一份可用配置)。omp / Hermes / Codex / Claude / dsh 适配器不读这个文件——它们只向网关要配置;页面注入的 daemon 只读自己的运行参数(网关地址、各宿主的 CDP 地址、轮询间隔、日志目录),翻译策略和显示设置同样向网关要。各宿主的刷新时机:omp 在回合开始、Hermes 在回合结束、Codex 与 Claude 每回合(钩子是新进程)、dsh 在页面加载时、Orca / WorkBuddy 由 daemon 比对版本后重注入;正在进行中的那一回合不变。管理界面里改的设置走的也是这条路:写回 `config.yaml`(保留你的注释),网关热重载。

```yaml
gateway: {host: 127.0.0.1, port: 18080}   # 网关监听地址

policy:                 # 什么该译
  min_chars: 6          #   只拦真正的碎片(OK / 2 / -)
  min_words: 2          #   至少 2 个长单词才算一句英文
  han_run: 4            #   连续 4 个汉字 = 已是中文
  request_timeout_s: 8  #   适配器调网关的超时

display:                # 怎么显示
  mode: bilingual       #   bilingual | zh_only | "off"(必须加引号)
  style: card           #   card | inline | compact
  translate_code: false #   译代码块里独立的注释行(# / // / --);代码行逐字原样
  translate_thinking: true
  max_chars: 2000       #   单条译文的显示上限

links:                  # 哪些链接可跳转(可插拔)
  enabled: true
  providers: [path, url, issue, jump]

translator:             # 翻译后端;默认零配置
  base_url: ""          #   你的 OpenAI 兼容模型;留空 = 不用模型
  free: true            #   最后一档:免登录公共翻译
```

每一项的含义见 `config.yaml` 里的注释。

## 日志与检索

```bash
./logs.sh tail                # 全部组件的日志
./logs.sh errors              # 只看 warning / error
./logs.sh rid <请求ID>        # 一条翻译请求的全链路
./logs.sh search <关键词>      # 在译过的原文 / 译文里检索(原文、译文、中文关键词都能搜)
./logs.sh omp                 # 只看 omp 插件的日志
```

某段没出译文时,`./logs.sh rid <id>` 里 `translate.start` 行的 `skip` 字段直接写明原因(`short` / `already_zh` / `no_latin_words`)。

## 开发与测试

测试分三层,全部是仓库里的脚本(没有 pytest):

```bash
checks/all.sh              # 离线:单元 / 契约 / 集成 / 安装向导(12 个检查,CI 跑的就是它)
checks/omp-demo.sh         # 端到端:真实 omp TUI + 真实翻译(联网,不花模型额度)
checks/omp-display.sh      # 端到端:六组显示 / 链接配置在真实 omp 里的渲染
checks/hermes-demo.sh      # 端到端:真实 Hermes TUI(首次在 .work 的沙箱里复制运行时,约 1.4G)
checks/codex-demo.sh       # 端到端:真实 Codex TUI(隔离的 CODEX_HOME)
checks/dsh-demo.sh         # 端到端:真实 dsh Web + 假模型 + 真实翻译(隔离的 DSH_HOME)
checks/ui-browser.js        # 端到端:管理界面在真实 Chrome 里的三个视图
```

端到端检查用隔离的配置目录(`PI_CODING_AGENT_DIR`、`HERMES_HOME`、`CODEX_HOME`、`DSH_HOME`),**不碰你的 `~/.omp` / `~/.hermes` / `~/.codex` / `~/.dsh`**,也不调用任何真实模型(用本地假上游)。`omp install` 是例外:它的登记位置固定在 `~/.omp/plugins/`,所以那一步由你来做(`python3 scripts/install.py omp`)。

架构、代码约定、宿主契约与排查纪律见 [`AGENTS.md`](AGENTS.md);提 PR 前请读 [`CONTRIBUTING.md`](CONTRIBUTING.md)。

## 已知限制

- **机翻质量是公共翻译的水平**,比本地大模型粗。想要更好的译文,在 `config.yaml` 配自己的模型。
- Hermes 是**一张整卡**(不能逐段穿插);Codex 只在**整回合结束时**触发、思考内容拿不到;Hermes 的思考默认不译。
- omp 的正文渲染器默认关闭,插件会在内存里打开(不落盘);你在 omp 设置里显式关过就以你为准。
- Orca 端依赖 CDP 注入:Orca 要带 `--remote-debugging-port=9222` 冷启动,且页面结构变了可能要调整选择器。
- 免登录翻译依赖公共接口的可用性;接口不通时自动尝试下一个通道,都失败就静默不显示译文(不缓存失败结果)。

## 社区

参与前请读 [行为准则](CODE_OF_CONDUCT.md)(Contributor Covenant 2.1);安全问题请走[私密报告通道](SECURITY.md),不要开公开 issue。

## License

[MIT](LICENSE)。免登录翻译引擎移植自 [WhiteBr1ck/agy-powertools](https://github.com/WhiteBr1ck/agy-powertools)(MIT),归属见 [NOTICE](NOTICE)。
