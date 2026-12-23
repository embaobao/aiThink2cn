# 安装

tcn 分两部分,分开装:

- **翻译网关** `tcn-gateway`——必装。所有宿主的适配器都只跟它说话。
- **宿主适配器**——装进你用的助手,一个宿主一份。适配器不在 `tcn.app` 里,所以装它需要一份仓库克隆;omp、pi、Claude Code、dsh 装的是指向这份克隆的链接,克隆不要删。

## 翻译网关

### 用应用(macOS 13 及以上,Apple Silicon)

1. 在 [Releases](https://github.com/embaobao/aiThink2cn/releases/latest) 下载 `tcn-<版本>-macos-arm64.dmg`,把 `tcn.app` 拖进「应用程序」,打开。
2. 第一次打开会被系统拦下:安装包没有经过 Apple 公证。在弹出的提示里点「完成」(不要点「移到废纸篓」),然后打开「系统设置 › 隐私与安全性」,拉到底点「仍要打开」。只有这一次。
3. 菜单栏多出图标:打开管理界面、开机启动、退出都在这里。网关监听 `127.0.0.1:18080`,数据在 `~/Library/Application Support/tcn/`。

| 数据目录里有什么 | |
|---|---|
| `config.json5` | 配置(首次启动自动生成,每个键带注释) |
| `data/` · `records/` | 译文缓存、翻译记录 |
| `logs/` | `app.log`(应用)、`gateway.log`(网关)、`daemon.out.log`(页面注入) |
| `plugins/` · `middleware/` | 插件清单、网关脚本 |

没有装 Node 也能用:只有 Orca / WorkBuddy 的页面注入需要它。Intel Mac 想要应用,在自己的机器上跑 `python3 scripts/build_app.py`(出 x86_64 的包),或者从源码起网关。

### 从源码

需要 Rust 工具链(stable)和 Node ≥18(`start.sh` 首跑会自动 `npm install`)。在 macOS 上验证过;Linux 上网关由 CI 构建并测试,`start.sh` 没有在 Linux 桌面上跑过;Windows 没有测过。

```bash
git clone https://github.com/embaobao/aiThink2cn.git && cd aiThink2cn
cargo build --release -p tcn-gateway   # 产物 target/release/tcn-gateway
./target/release/tcn-gateway --version  # tcn-gateway <版本>
./start.sh                             # 网关 :18080 + 页面注入 daemon;Ctrl+C 退出
```

从源码跑时配置在仓库根的 `config.json5`(没有就用内置默认值),日志在 `logs/`。没有开机自启,需要的话自己加。

## 宿主适配器

在仓库目录里跑安装向导。不带 `--yes` 只打印计划;改到的每个已有文件先备份成 `.bsc-bak`,只增不删。

| 宿主 | 安装 | 装完还要做的 |
|---|---|---|
| omp | `python3 scripts/install.py --yes omp` | 无。正文内联渲染依赖 omp 的设置项 `extensionRenderers.assistantText`,没有显式关过就自动生效 |
| pi | `python3 scripts/install.py --yes pi` | 无 |
| Claude Code | `python3 scripts/install.py --yes claude` | 无 |
| Codex | `python3 scripts/install.py --yes codex` | 在 Codex 里运行 `/hooks` 信任这个钩子(只能本人做) |
| Hermes | `python3 scripts/install.py --yes hermes` | 在终端里授予 `conversation.cards` 能力(回答 `y`) |
| dsh | `python3 scripts/install.py --yes dsh` | profile 不是 `web` 时,先设 `BSC_DSH_PROFILE=<name>` |
| Orca | 不用装 | `open -a "Orca" --args --remote-debugging-port=9222` |
| WorkBuddy | 不用装 | `WORKBUDDY_REMOTE_DEBUGGING_PORT=9333 open -a WorkBuddy` |

全部宿主:`python3 scripts/install.py --yes all`。网关不在默认地址时,设环境变量 `BSC_GATEWAY_URL`。各宿主能显示哪些配置项、有什么限制,见 `packages/<适配器>/README.md`。

## 让 agent 管配置(可选)

网关自带 MCP 服务器,一个地址,和装在哪无关:

```bash
pi mcp add tcn --url http://127.0.0.1:18080/mcp                  # pi
claude mcp add --transport http tcn http://127.0.0.1:18080/mcp   # Claude Code
o2ctl mcp mount tcn --url http://127.0.0.1:18080/mcp             # omp
```

别的客户端填同一个地址;设置页的「MCP 与应用」里每种客户端一行。只会起子进程的客户端用 `tcn-gateway mcp`。

## 验证

```bash
curl -s http://127.0.0.1:18080/healthz     # {"ok":true,"protocol":1,"version":"<版本>"}
```

打开 <http://127.0.0.1:18080/ui>,「插件」页里你装的那条线路是 ready;然后对助手说一句英文会得到回答的话,回答下面就是译文。不用配任何东西:默认走免登录的公共翻译,需要能访问 `edge.microsoft.com` 和 `translate.googleapis.com`。

## 更新

- **应用**:从菜单栏退出 tcn,下载新的 DMG,替换「应用程序」里的 `tcn.app`,再打开。配置、缓存和记录在数据目录里,不受影响。
- **源码**:`git pull && cargo build --release -p tcn-gateway`,再 `./start.sh`。
- **适配器**:omp、pi、Claude Code、dsh 装的是链接,`git pull` 之后重启宿主就是新的;Hermes、Codex 是拷贝,`git pull` 之后再跑一次安装向导。

## 卸载

1. 适配器:`python3 scripts/install.py --yes --uninstall <宿主>`。
2. 应用:先关掉「开机启动」,从菜单栏退出,把 `tcn.app` 移到废纸篓。
3. 数据:想一起清掉,删 `~/Library/Application Support/tcn/`。

## 常见问题

| 现象 | 处理 |
|---|---|
| 打开 `tcn.app` 提示无法验证开发者 | 安装包没有经过 Apple 公证。「系统设置 › 隐私与安全性」拉到底,点「仍要打开」。只有第一次 |
| 菜单栏没有图标,或管理界面打不开 | app 没在运行:从「应用程序」打开。打开后还是不行,看数据目录 `logs/` 下的 `app.log`、`gateway.log` |
| 菜单栏显示「运行中 · 由别处启动」 | `18080` 上已经有另一个网关(比如从源码起的)。app 会直接用它;想用 app 自己的,先停掉那一个 |
| 没有译文 | 「插件」页看这条线路是不是 ready、有没有被停用;「记录」页看那条请求的原因(`skip` / `miss`)。默认的免登录翻译要能访问外网 |
| 设置保存失败,提示 `config file not found` | 配置文件不存在。0.2.2 起 app 首次启动会自动生成;从源码跑的用 `tcn-gateway --write-defaults config.json5` |
