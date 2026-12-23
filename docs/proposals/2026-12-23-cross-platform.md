# 提案：跨平台（Linux / Windows）的可行性与成本

> 状态：**评估，待确认**。未动代码。
> 来源：2026-12-23 「看下是否能支持跨平台的成本，pi 是插件机制的」。
> 结论先行：**网关、管理界面、MCP 和全部适配器今天就已经是跨平台的**（Linux 上由 CI 每次提交证明），真正只属于 macOS 的只有 `tcn.app` 这个壳和它的安装包。所以最省的跨平台路线是「先发网关 + 插件（约 2 天），tray 应用另起一版用 Tauri 做（约 1 周）」。

## 1. 现状：哪些已经是跨平台的（有证据）

| 部件 | 证据 | Windows |
|---|---|---|
| 网关 `tcn-gateway` | CI 的 `rust` 作业跑在 `ubuntu-latest`，每次提交构建 + 307 个测试 | 没测过。平台相关代码只有信号处理一处（`main.rs` 的 `#[cfg(unix)]`，Windows 走 `ctrl_c`） |
| 管理界面 | 静态资源编进二进制，任何系统的浏览器 / webview 都能开 | 同左 |
| MCP（HTTP + stdio） | 依赖 `rmcp` + `reqwest`，无平台代码 | 同左 |
| omp / pi 插件 | 单文件 TS，只用 `fetch` 和 `process.env`，没有原生 API；omp 和 pi 本身都有 Windows 版 | 推断可用，未实测 |
| Codex / Claude / Hermes 钩子 | 纯标准库 Python；CI 的 `py 3.10–3.13` 作业跑在 ubuntu | 路径用 `Path.home()`，Windows 上落到 `%USERPROFILE%`，形态相同；未实测 |
| dsh 插件 | 浏览器内运行；CI 的 `node 18/20/22` 作业跑在 ubuntu | 同左 |
| Orca / WorkBuddy 注入器 | Node + `ws`，CDP 端点是 HTTP；CI 的 mock CDP 检查跑在 ubuntu | 端口相同；WorkBuddy 的选择器未在真实应用上核实过（AGENTS 里的既有说明） |

**pi 就是跨平台最省的那条路**：`tcn-omp-bilingual` 是 `pi-package`，`pi install <目录>` 在哪个系统上都是同一条命令；pi 用户不需要 `tcn.app`，也不需要 tray——这正是本轮把 pi 支持做进同一份插件的原因。

## 2. 只属于 macOS 的东西

- `apps/tcn-app/main.swift`：菜单栏、窗口（WKWebView）、带起网关和 daemon、登录项（`SMAppService`）、`app.json` / `app.request` 状态桥。
- `scripts/build_app.py`：`.app` + DMG、ad-hoc 签名；`gen_icon.swift`。
- 发布物只有 `tcn-<版本>-macos-arm64.dmg`。
- `start.sh`：bash，靠登录 shell 找 node。
- `checks/` 里的端到端检查普遍用 macOS 工具（`lsof`、`pgrep`、`tmux`、`osascript`、`sed -i ''`），本来就只在 macOS 上跑。

## 3. 三条路与成本

### A. 「无应用」档：网关 + 适配器 + MCP 直接发 Linux / Windows —— 约 2 天

让 pi / omp / Codex / Claude Code 的用户在没有 `tcn.app` 的系统上也能用上全部翻译能力（含 MCP、脚本、管理界面——浏览器打开 `/ui` 即可）。

| 要做 | 量 |
|---|---|
| CI 的 `rust` 作业加 `windows-latest`（以及 linux-aarch64 的交叉构建检查），修掉冒出来的平台假设（大概率是 `tests/cli.rs` 的进程 / 路径细节） | 0.5–1 天 |
| 发布物：`linux-x86_64` / `linux-aarch64`（gnu + musl）、`windows-x86_64` 的压缩包 + `SHA256SUMS`（GitHub Actions 矩阵；`rquickjs-sys`、`libsqlite3-sys`、`aws-lc-sys` 都要 C 编译器，Windows 用 MSVC，aarch64 用 arm runner） | 0.5 天 |
| Windows 起法：`start.ps1`（或文档里直接给「起网关 + 起 daemon」两条命令）；登录自启给 systemd user unit / 任务计划的写法，不写代码 | 0.5 天 |

结果：**功能全有，只是没有 tray、没有一键自启**。设置页的「开机启动」在不受管时照旧显示「打开 tcn.app 后可以在这里设」，不误导。

### B. 跨平台 tray 应用：Tauri v2 换掉 Swift 壳 —— 约 1 周（4–7 天），另起一个版本

一个 Rust 代码库在三个系统上出同样的体验：tray 图标 + 菜单、窗口装 `/ui`、带起网关和 daemon、登录自启、单实例。

| 要做 | 量 |
|---|---|
| 新 crate（`apps/tcn-app-desktop`）：tray + 菜单、窗口、子进程生命周期、单实例；macOS 上保持「手动打开出窗口、登录项启动只出图标、无 Dock 图标」 | 2–3 天 |
| 登录自启：`tauri-plugin-autostart`（三系统各用各的机制：`SMAppService` / XDG autostart / 注册表 Run）。`app.json` / `app.request` 这套文件桥可以删——设置页的开关直接调进程内的同一个函数 | 0.5 天（含删旧桥） |
| 工具链：Linux CI 装 `libwebkit2gtk-4.1-dev`、`libappindicator3-dev`；Windows 用系统自带 WebView2；每个目标多 3–5 分钟编译 | 0.5–1 天 |
| 把 `checks/tcn-app.py` 的断言搬到三系统都能跑的检查上（它现在靠 `lsof` / `pgrep` / 直接执行包内二进制） | 1 天 |
| 发布物 ×3 系统；Windows 没有 OEM 证书就是未签名 exe（SmartScreen 会拦一次，和 mac 上 ad-hoc 签名被拦是同一类问题） | 0.5 天 |

代价与风险：
- 依赖面变大（`tauri`、`wry`、`tao`、`tauri-build`），`cargo clippy --workspace --all-targets` 在 Linux 上必须有 webkit 开发包，CI 时间变长。可以把它放在 workspace 的独立成员里、用 feature 隔离，网关本身的构建不受影响。
- 三个 webview（WKWebView / WebView2 / WebKitGTK）对同一份界面的渲染差异要各看一次（界面是普通网页，风险低，但要看）。
- Linux aarch64 上三个带 C 的依赖要交叉编译：用 GitHub 的 arm runner 最省。

### C. macOS 保留 Swift、另两个系统各写一个壳 —— 不建议

两套壳、两套「开机启动」实现、两套检查，长期成本最高。

## 4. 建议

1. **先做 A**（约 2 天，发 0.3.0）：成本最低、立刻覆盖 pi / omp / 各钩子 + MCP 的 Linux / Windows 用户；也顺带把网关在 Windows 上的真实状态摸清，B 的估算会更准。
2. **B 作为下一个版本**（发 0.4.0）：在 A 把三系统的网关发布物和 CI 都理顺之后做；Swift 壳在 B 落地时整体替换，不留两套。
3. 两个版本都要升 minor，而**升 minor 之前先放宽七份（现在是八份）出厂清单的 `engine` 范围**（0.2.2 的 CHANGELOG 里记过这个坑：0.x 的 `^0.2` 锁 minor，直接升会让用户已装的清单全部变 incompatible）。

## 5. 待定

| 项 | 选项 | 建议 |
|---|---|---|
| 先做哪条 | (a) A；(b) 直接 B；(c) 都不做 | **(a)** |
| B 是否整体替换 Swift | (a) 替换，只留一套壳；(b) macOS 保留 Swift | **(a)** |
| Windows 的 daemon 怎么拿到 node | (a) 要求用户装 Node ≥18 并在 PATH 上；(b) 把 node 打进包 | **(a)**，先看 A 的反馈 |
