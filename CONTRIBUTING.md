# 贡献指南

感谢你愿意改进 tcn。这份指南只讲这个项目里**真正容易踩的约定**;架构与代码约定见 [`AGENTS.md`](AGENTS.md)。

参与本项目即表示你同意遵守[行为准则](CODE_OF_CONDUCT.md);发现安全问题请按[安全策略](SECURITY.md)私密报告。

## 先跑起来

```bash
cargo build --release -p tcn-gateway   # Rust 工具链(stable);产物 target/release/tcn-gateway
npm install                            # Node ≥18;根 node_modules(npm workspaces)
./start.sh                             # 翻译网关 :18080 + 页面注入 daemon(首跑会自动做上面两步)
checks/all.sh                          # 全部离线自检(本地与 CI 共用;不需要真实宿主、不联网)
```

开发环境只要三样:Rust 工具链(stable)、Node ≥18、Python 3(只用标准库,钩子型适配器与安装向导用)。`checks/all.sh` 提 PR 前必须是 `ALL CHECKS PASSED`;**改了 `crates/tcn-gateway` 必跑 `cargo test --workspace`**(秒级;`cargo fmt` / `clippy -D warnings` 也在 `checks/all.sh` 里)。

## 文档约定

中文叙述,标识符 / 命令 / 路径 / 环境变量名用英文并完整拼写;不用 emoji,不写营销话。只写能在仓库里核实的东西。标识符、环境变量名、插件 id 里的 `bsc` / `BSC_` 前缀是既定接口,不改名。

## 改动前要知道的几条

### 配置只在 `config.json5` 定义一次

「什么该译、怎么显示、哪些链接可跳转」全部在 `config.json5` 里,由网关经 `GET /config` 下发。**适配器不读这个文件**——它们只向网关要配置。所以新增一个可配项要三处同步:

1. `crates/tcn-gateway/src/config.rs`:结构体字段 + `defaults()` 默认值 + `validate()` 校验;
2. `crates/tcn-gateway/src/registry.rs` 的 `entries()`:登记一项(管理界面靠它画控件,`tests/registry.rs` 守着「每个叶子都有条目」);
3. 读它的适配器按能力实现(做不到的项静默忽略,并写进它的 README 能力说明)。

「该不该译」的判定只在网关的 `policy.rs`(`should_translate`);适配器里的预筛只是省掉必然被拒的往返,语义必须与网关一致。

### 三份 `_bsc_kit.py` 必须逐字节相同

`packages/hermes-bilingual/_bsc_kit.py`、`packages/codex-bilingual/_bsc_kit.py`、`packages/claude-bilingual/_bsc_kit.py` 是同一份文件的三个拷贝(三个宿主都直接加载目录,运行环境里没有公共包)。**改了一份就 `cp` 到另外两份**;`checks/kit-sync.py` 会挡住漂移。

### 改了翻译逻辑要升 `PIPELINE_VERSION`

遮罩规则、系统提示词、输出守卫的逻辑一变,就升 `crates/tcn-gateway/src/cache.rs` 里的 `PIPELINE_VERSION`。它进缓存键——不升的话,用户会继续从缓存里拿到旧的坏译文 30 天。排查时怀疑缓存,看记录里的 `cached` / `ms` 字段(命中是微秒级)。

### 宿主契约是硬约束

- **零污染**:译文只进界面,不进对话历史。端到端检查专门断言「译文不在发给模型的历史里」;新增任何写回宿主的路径前先想清楚它会不会进上下文。
- **Codex `Stop` 钩子**:退出 0 时 stdout 必须是 JSON,只含 `systemMessage`;绝不返回 `decision: "block"`。
- **Claude Code 插件**:stdout 只写纯文本,不输出 `systemMessage` / `additionalContext`;插件名不能带 `claude-` 等宿主保留前缀。
- **Hermes 插件**:能力必须由用户在交互式终端授予,非交互一律 fail closed;`HERMES_HOME` 隔离不了 gateway 控制,沙箱里绝不跑 `hermes gateway stop`。
- **omp 插件**:`omp install` 的登记位置固定在 `~/.omp/plugins/`,`PI_CODING_AGENT_DIR` 隔离不了它——"安装后生效"的验证要么由人执行,要么先 dry-run。

## 写检查

Rust 侧是 `cargo test --workspace`;适配器侧没有 pytest,`checks/` 下的自检就是测试。三层:

| 层 | 检查 | 何时必跑 |
|---|---|---|
| 离线单元 / 契约 | `kit-sync.py`、`codex-hook.py`、`claude-hook.py`、`hermes-plugin.py`、`install-wizard.py`、`omp-links.py`、`dsh-demo/kit-test.js` | 改了对应适配器 |
| 离线集成 | `orca-mockcdp.js`、`inject-sel.py`、`orca-browser.js` | 改了 `daemon.js` / `inject.js` |
| 端到端 | `omp-demo.sh`、`omp-display.sh`、`hermes-demo.sh`、`codex-demo.sh`、`dsh-demo.sh`、`ui-rust.js` | 改了适配器或管理界面 |

纪律:

- **离线自检必须离线**:不打外网。真实翻译只在端到端检查里。
- **断言写成 Python 文件,不在 shell 里内嵌**。shell 只负责起进程、收产物。
- **每条端到端断言只读本次运行新增的产物**——日志与记录跨运行累积,读全量会被上一轮的成功骗过。
- **断言必须真的能失败**。新加一条断言后,把它要守的那个 bug 临时放回去跑一次,确认它变红,再改回来。恒真断言比没有断言更糟。
- 每个修复配一条能抓住它的回归断言;新增离线检查要同时加进 `checks/all.sh` 和 `.github/workflows/checks.yml`。

## 提 PR

- 分支名:`<类型>-<简述>`(`fix-cache-key`、`feat-display-style`、`docs-readme`)。
- 提交信息沿用 `git log` 里的风格:Conventional Commits 带范围,一行简述(`feat(gateway): …`、`fix(ui): …`、`docs: …`、`chore(deps): …`、`refactor(core): …`);正文说清**改了什么、为什么、怎么验证的**(跑了哪些检查、结果)。
- 改了用户可见行为就更新 `CHANGELOG.md` 的 Unreleased 段;改了配置项就同步 `registry.rs` 里的说明和对应适配器的 README。
- 用 `git` 正常提交即可;请不要在提交里带上游密钥、本机绝对路径或运行产物(`config.json5`、`logs/`、`data/`、`records/`、`.work/`、`target/` 都已忽略)。

## 报问题

请带上:宿主与版本(`omp --version` / `hermes --version` / `codex --version` / `claude --version` / Orca 或 WorkBuddy 版本)、本项目提交(`git rev-parse --short HEAD`)、`curl http://127.0.0.1:18080/config` 的输出(网关实际下发的配置,密钥已打码为 `***`),以及请求 ID(译文旁边或宿主日志里;在管理界面的「记录」视图或 `GET /records/search?q=` 能查到)。如果是「某段没译」,记录里那条的 `outcome` 会直接写明原因。
