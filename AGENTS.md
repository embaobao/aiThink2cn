# Repository Guidelines

> 现状(2026-12-18):项目已定性为 **AI 思考过程/正文双语翻译外挂套件(Bilingual-Sidecar)**,目标载体为 Orca 桌面端(CDP 注入)与 omp / Hermes CLI(SSE 旁路代理)。`main` 已有核实报告提交,无 remote。首批代码落地后应回填 Architecture、Development Commands、Conventions、Testing & QA 各节。

## Project Overview

aiThink2cn:零侵入双语翻译套件。核心约束——不改发往上游大模型的 Prompt / 参数 / 工具定义,不污染客户端多轮对话历史,仅在渲染层或终端显示流外挂中文译文。
方案来源为转发的《结合 WhiteBr1ck/agy-powertools 核心工程设计》文案;经核实,该文案混淆了真实设计与错误参数/虚构 Issue,详见 `docs/reviews/2026-12-18-bilingual-sidecar-架构核实.md`。**不要照抄该文案的「复刻」声明**,以核实报告为准。

## Architecture & Data Flow

无模块、无入口、无数据流。首批代码落地后在此记录:高层结构、关键模块、数据流向(入口 → 处理 → 输出)。

## Key Directories

| 目录 | 用途 |
| --- | --- |
| `.git/` | 本地仓库配置,未配置 remote |
| `docs/reviews/` | 架构核实与评审报告(项目内容,可提交) |

按工作区惯例预留(尚不存在):`.work/`(gitignore 的中间产物)、`assets/`(留存媒体)。

## Development Commands

- 版本状态:`git status`、`git log --oneline`(现状:main,1 个空提交)
- build / test / lint:无 manifest(package.json、pyproject.toml、Cargo.toml、Makefile 均无),命令待定;manifest 建立后在此固化确切命令。

## Code Conventions & Common Patterns

待定。在此之前沿用工作区通用约定(见 `~/.agents/AGENTS.md`):

- 散文与注释用中文;标识符、命令、路径用英文
- 非显而易见的 "why" 写短注释;模块保持单一职责、短小
- 不可逆操作先有回滚路径;删除默认进回收站

## Important Files

- `.git/config` — 无 `[remote]` 条目;配好远端前 `git fetch` / `git push` 不可用
- 无入口文件、配置文件、核心模块

## Runtime/Tooling Preferences

运行时(Bun / Node / Python…)、包管理器、工具链约束均未定。manifest 建立后在此记录必需版本与工具限制(例如 "Bun, not Node")。

## Testing & QA

无测试框架、无测试文件。脚手架落地后记录:测试框架、运行命令、覆盖期望。
