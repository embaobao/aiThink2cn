# 贡献指南

感谢你愿意改进 Bilingual-Sidecar。这份指南只讲这个项目里**真正容易踩的约定**;架构与代码约定见 [`AGENTS.md`](AGENTS.md)。

参与本项目即表示你同意遵守[行为准则](CODE_OF_CONDUCT.md);发现安全问题请按[安全策略](SECURITY.md)私密报告。

## 先跑起来

```bash
uv sync && npm install
./start.sh                      # 翻译网关 :18080 + Orca daemon
checks/all.sh                   # 全部离线自检(约 1 分钟;不需要真实宿主、不联网)
```

`checks/all.sh` 是本地与 CI 共用的入口。提 PR 前它必须是 `ALL CHECKS PASSED`。

## 改动前要知道的几条

### 配置只在 `config.yaml` 定义一次

「什么该译、怎么显示、哪些链接可跳转」全部在根 `config.yaml` 的 `policy` / `display` / `links` 三段里,由网关经 `GET /config` 下发。**适配器不读这个文件**——它们只向网关要配置。所以:

- 新加一个可配项:`config.yaml` → 内核 `DEFAULTS`(`packages/translator-core/src/bsc_translator/translator.py`)→ 网关 `_public_config` → 各适配器按能力实现(做不到的项静默忽略,并写进它的 README 能力表)。代码里的 `DEFAULTS` 必须与 `config.yaml` 一致。
- 「该不该译」的判定只在内核的 `should_translate` 里;适配器里的预筛只是省掉必然被拒的往返,语义必须与内核一致。改阈值先想清楚它在防什么(见 `AGENTS.md` 的 Code Conventions)。

### 两份 `_bsc_kit.py` 必须逐字节相同

`packages/hermes-bilingual/_bsc_kit.py` 和 `packages/codex-bilingual/_bsc_kit.py` 是同一份文件的两个拷贝(两个宿主都直接加载目录,运行环境里没有内核包)。**改了一份就 `cp` 到另一份**;`checks/kit-sync.py` 会挡住漂移。

### 改了翻译逻辑要升 `PIPELINE_VERSION`

遮罩规则、系统提示词、输出守卫的逻辑一变,就升 `packages/translator-core/src/bsc_translator/translator.py` 里的 `PIPELINE_VERSION`。它进缓存键——不升的话,用户会继续从缓存里拿到旧的坏译文 30 天。排查时怀疑缓存,看内核日志 `translate.ok` 行的 `ms`(缓存命中是 1–5 毫秒)。

### 遮罩规则对照上游,扩展要有断言

`free.py` 的遮罩移植自 [WhiteBr1ck/agy-powertools](https://github.com/WhiteBr1ck/agy-powertools)(MIT,见 `NOTICE`)。改遮罩正则后:

```bash
AGY_POWERTOOLS_DIR=/path/to/agy-powertools .venv/bin/python checks/free-port.py
```

它会用 node 实时跑上游函数做对照并刷新 `checks/fixtures/upstream-mask-expected.json`。**有意的扩展**(上游没有的行为)不要混进对照,单独加进「对上游的有意扩展」那组断言。

### 宿主契约是硬约束

- **零污染**:译文只进界面,不进对话历史。端到端检查专门断言「译文不在发给模型的历史里」;新增任何写回宿主的路径前先想清楚它会不会进上下文。
- **Codex `Stop` 钩子**:stdout 必须是 JSON,只含 `systemMessage`;绝不返回 `decision: "block"`。
- **Hermes 插件**:能力必须由用户在交互式终端授予,非交互一律 fail closed;`HERMES_HOME` 隔离不了 gateway 控制,沙箱里绝不跑 `hermes gateway stop`。
- **omp 插件**:`omp install` 的登记位置固定在 `~/.omp/plugins/`,`PI_CODING_AGENT_DIR` 隔离不了它——"安装后生效"的验证要么由人执行,要么先 dry-run。

## 写检查

这个项目没有 pytest,`checks/` 下的自检就是测试。三层:

| 层 | 检查 | 何时必跑 |
|---|---|---|
| 离线单元 / 契约 | `body-coverage.py`、`codex-hook.py`、`hermes-plugin.py`、`kit-sync.py`、`free-port.py`、`proxy-selfcheck.py` | 改了对应模块 |
| 离线集成 | `orca-mockcdp.js`、`orca-browser.js` | 改了 `daemon.js` / `inject.js` |
| 端到端 | `omp-demo.sh`、`omp-display.sh`、`hermes-demo.sh`、`codex-demo.sh` | 改了适配器 |

纪律:

- **离线自检必须离线**:配置里 `free: false`,不打外网。真实翻译只在端到端检查里。
- **断言写成 Python 文件,不在 shell 里内嵌**。shell 只负责起进程、收产物。
- **每条端到端断言只读本次运行新增的产物**——日志跨运行累积,读全量会被上一轮的成功骗过。
- **断言必须真的能失败**。新加一条断言后,把它要守的那个 bug 临时放回去跑一次,确认它变红,再改回来。硬编码的期望值、`… if False else …` 这种假断言比没有断言更糟。
- 每个修复配一条能抓住它的回归断言。

## 提 PR

- 分支名:`<类型>-<简述>`(`fix-body-coverage`、`feat-display-style`、`docs-readme`)。
- 提交说明第一行是简述,正文说清**改了什么、为什么、怎么验证的**(跑了哪些检查、结果)。
- 改了用户可见行为就更新 `CHANGELOG.md` 的 Unreleased 段;改了配置项就同步 `config.yaml` 的注释和对应适配器的 README。
- 用 `git` 正常提交即可;请不要在提交里带上游密钥、本机绝对路径或日志产物(`logs/`、`data/`、`.work/` 都已忽略)。

## 报问题

请带上:宿主与版本(`omp --version` / `hermes --version` / `codex --version` / Orca 版本)、`./logs.sh errors` 的输出、以及 `./logs.sh rid <请求ID>`(请求 ID 在译文旁边或 omp 日志里)。配置文件里请去掉 `api_key`。
