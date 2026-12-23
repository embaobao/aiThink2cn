<div align="center">

<img src="docs/assets/mark.svg" width="112" height="112" alt="tcn">

# tcn

**把 AI 编码助手回答里的英文,就地翻译成中文**

零侵入 · 译文只进界面 · 不配模型也能用

[![checks](https://github.com/embaobao/aiThink2cn/actions/workflows/checks.yml/badge.svg)](https://github.com/embaobao/aiThink2cn/actions/workflows/checks.yml)
[![release](https://img.shields.io/github/v/release/embaobao/aiThink2cn?sort=semver)](https://github.com/embaobao/aiThink2cn/releases/latest)
[![app](https://img.shields.io/badge/app-macOS%2013%2B%20%C2%B7%20Apple%20Silicon-1c1c21)](docs/install.md)
[![license](https://img.shields.io/badge/license-MIT-4f46e5)](LICENSE)

[English](README.en.md) · 中文

[安装](docs/install.md) · [让 agent 来装](skills/tcn/SKILL.md) · [文档](#文档) · [贡献](CONTRIBUTING.md)

</div>

tcn 是一套零侵入的中英双语外挂:把 AI 编码助手回答里的英文**正文、思考过程、代码说明**翻译成中文,显示在**助手自己的界面里**。不改发往模型的 Prompt、参数和工具定义;译文只进界面,不进对话历史,也不进模型上下文。不配置任何翻译模型也能用。

```text
• The build finished without errors, and all three checks passed.      ← 原文
  ↳ Hook · 构建顺利完成,三项检查均通过。                                  ← Codex
  │ 译 让我先检查一下仓库的当前状态。                                       ← omp(思考)
  ▏ [译] 详情请参见 https://github.com/embaobao/aiThink2cn/pull/7 ,       ← omp(正文,链接可点)
```

## 特性

- **八个宿主,一个网关** —— omp、pi、Codex、Claude Code、Hermes、dsh、Orca、WorkBuddy 共用一个本地翻译网关。「什么该译、怎么显示」只定义一次。
- **零侵入** —— 译文只进显示层。端到端检查专门断言它不在发给模型的历史里,也不在落盘的会话里。
- **逐档降级** —— 自有模型 → 回退模型 → 免登录公共翻译。最坏的结果只是这一段没有译文。
- **技术标记不译坏** —— 代码、路径、URL、`#issue` 先遮罩再翻译,译后还原并审计。
- **每条译文可追溯** —— 谁发起、哪档引擎译的、耗时、是否命中缓存,管理界面里都查得到。
- **让 agent 来管** —— 网关自带 MCP,agent 可以直接改配置、换模型、启停插件。

## 快速开始

**1. 起翻译网关。** macOS 13 及以上(Apple Silicon)直接[下载应用](https://github.com/embaobao/aiThink2cn/releases/latest):把 `tcn.app` 拖进「应用程序」,打开。菜单栏多出图标,点「打开管理界面」就是 <http://127.0.0.1:18080/ui>。其它系统从源码起,见[安装指南](docs/install.md)。

> 安装包没有经过 Apple 公证,第一次打开会在「系统设置 › 隐私与安全性」里点一次「仍要打开」。只有这一次。

**2. 装进你用的助手。**

```bash
git clone https://github.com/embaobao/aiThink2cn.git && cd aiThink2cn
python3 scripts/install.py --yes omp pi   # 换成你用的:omp pi hermes codex claude dsh
```

Orca / WorkBuddy 不用装,带调试端口启动即可。

**3. 对助手说一句话。** 回答下面就是译文,不用配任何东西。想要更好的译文,在管理界面的「设置」里填自己的模型——设置页会自己找到本机的 Ollama 和 magpie,模型从下拉框里选。

不想自己动手:把 [`skills/tcn/SKILL.md`](skills/tcn/SKILL.md) 交给你的 agent,安装、配置、排查都由它来做。

## 宿主

| 宿主 | 译文怎么出现 | 适配器 |
|---|---|---|
| [omp](packages/omp-bilingual/README.md) | 原生插件,译文内联在正文和思考下方 | [`omp-bilingual`](packages/omp-bilingual) |
| [pi](packages/omp-bilingual/README.md) | 同一份插件,回答结束后一张译文卡 | [`omp-bilingual`](packages/omp-bilingual) |
| [Codex](packages/codex-bilingual/README.md) | 回合结束后 `↳ Hook · 译文` | [`codex-bilingual`](packages/codex-bilingual) |
| [Claude Code](packages/claude-bilingual/README.md) | 官方插件,回合结束后一张译文卡 | [`claude-bilingual`](packages/claude-bilingual) |
| [Hermes Agent](packages/hermes-bilingual/README.md) | 原生插件,回答后一张译文卡 | [`hermes-bilingual`](packages/hermes-bilingual) |
| [DeepSeek Harness](packages/dsh-bilingual/README.md) | Web 插件,浏览器内运行 | [`dsh-bilingual`](packages/dsh-bilingual) |
| [Orca](packages/orca-injector/README.md) · [WorkBuddy](packages/orca-injector/README.md) | CDP 注入页面脚本 | [`orca-injector`](packages/orca-injector) |

它们都只向同一个翻译网关要配置、调翻译接口。各宿主能显示哪些配置项、有什么限制,见各自的 `README.md`。

## 让 agent 管配置

网关自带一个 MCP 服务器,是一个地址,和装在哪无关。挂进你的 agent 之后,直接说「把翻译模型换成 deepseek」「停掉 omp 插件」「最近哪档引擎在失败」,它就能做:

```bash
pi mcp add tcn --url http://127.0.0.1:18080/mcp                  # pi
claude mcp add --transport http tcn http://127.0.0.1:18080/mcp   # Claude Code
o2ctl mcp mount tcn --url http://127.0.0.1:18080/mcp             # omp
```

九个工具(`tcn_status` / `tcn_config_get` / `tcn_config_set` / `tcn_plugins` / `tcn_plugin_toggle` / `tcn_scripts` / `tcn_script_set` / `tcn_records_search` / `tcn_translate`)只管配置、插件、脚本和记录,**不碰任何发往模型的内容**。每个工具的参数见 [`skills/tcn/SKILL.md`](skills/tcn/SKILL.md);别的客户端怎么填,设置页的「MCP 与应用」里每种一行。

## 文档

| 想做什么 | 看哪里 |
|---|---|
| 安装、更新、卸载、常见问题 | [安装指南](docs/install.md) |
| 让 agent 来安装、配置、排查 | [skills/tcn/SKILL.md](skills/tcn/SKILL.md) |
| 接一个新的宿主、查协议与端点 | [核心架构与协议](docs/core-architecture.md) · [运行架构](docs/architecture-runtime.md) |
| 改管理界面 | [界面规格](docs/ui-spec-magpie.md) |
| 看每个质量属性由哪个测试证明 | [质量属性与验证矩阵](docs/quality-verification.md) |
| 贡献代码 · 发布一个版本 | [贡献指南](CONTRIBUTING.md) · [仓库指南](AGENTS.md) · [发布流程](docs/release.md) |
| 产品定位 · 每个版本改了什么 | [PRODUCT.md](PRODUCT.md) · [CHANGELOG.md](CHANGELOG.md) |

## 已知限制

- 安装包只有 macOS(Apple Silicon)版;其它系统从源码起网关。Linux 由 CI 覆盖,Windows 没有测过。
- 机翻质量是公共翻译的水平;想要更好的译文,在「设置」里配自己的模型。
- pi、Codex、Claude Code、Hermes 只在整回合结束时触发,译最后一条回答;Codex 的思考内容是加密的,拿不到。
- WorkBuddy 的页面选择器没有在真实页面上核实过。

## 社区

参与前请读[行为准则](CODE_OF_CONDUCT.md)(Contributor Covenant 2.1);安全问题请走[私密报告通道](SECURITY.md),不要开公开 issue。

## 许可证

[MIT](LICENSE)。免登录翻译通道移植自 [WhiteBr1ck/agy-powertools](https://github.com/WhiteBr1ck/agy-powertools)(MIT);管理界面的外壳与导航动效移植自 [yetone/magpie](https://github.com/yetone/magpie)(MIT)。归属与原始许可全文见 [NOTICE](NOTICE)。
