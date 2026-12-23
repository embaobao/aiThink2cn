---
name: tcn
description: "安装、配置和排查 tcn——把 AI 编码助手回答里的英文就地翻译成中文的本地翻译网关。用户提到 tcn、aiThink2cn、翻译网关、双语外挂,或者想让自己在用的助手(omp、pi、Codex、Claude Code、Hermes、dsh、Orca、WorkBuddy)显示中文译文、换翻译模型、调翻译策略、查翻译记录时用。"
---

# tcn

tcn 是一个本地的翻译网关 `tcn-gateway` 加各助手的适配器。适配器只向网关要配置、要译文;「什么该译、怎么显示」只在网关定义一次。

硬约束:**译文只进界面**。不把译文写进对话、会话或模型上下文,不改任何发往模型的 Prompt、参数、工具定义。

## 先看现状

每次都从这里开始,别假设装没装:

```bash
curl -s -m 2 http://127.0.0.1:18080/healthz     # {"ok":true,"protocol":1,"version":"…"} = 网关在跑,version 在顶层
curl -s http://127.0.0.1:18080/status           # 插件统计(plugins.ready)、引擎链、MCP 地址;版本在 gateway.version,不在顶层
```

挂了 tcn 的 MCP 工具就用 `tcn_status`,它回的是同一份。网关不在跑 → 先「安装」;在跑 → 直接「配置」或「排查」。

## 安装

### 网关(必装)

| 机器 | 做法 |
|---|---|
| macOS 13 及以上,Apple Silicon | 用应用,不需要工具链 |
| 其它 | 从源码起 |

应用:在 <https://github.com/embaobao/aiThink2cn/releases/latest> 下载 `tcn-<版本>-macos-arm64.dmg`,然后:

```bash
hdiutil attach <dmg> -nobrowse -readonly -mountpoint /Volumes/tcn
ditto /Volumes/tcn/tcn.app /Applications/tcn.app && hdiutil detach /Volumes/tcn
open /Applications/tcn.app
```

打开时系统提示「无法验证开发者」:安装包没有经过 Apple 公证,要本人去「系统设置 › 隐私与安全性」点「仍要打开」。告诉用户,替不了。

源码(需要 Rust 工具链、Node ≥18):

```bash
git clone https://github.com/embaobao/aiThink2cn.git ~/.tcn/repo && cd ~/.tcn/repo
cargo build --release -p tcn-gateway
./target/release/tcn-gateway --version               # tcn-gateway <版本>;从源码装的以此为准
./start.sh                                           # 前台运行,Ctrl+C 退出
```

用户另有放仓库的位置就用他的。

### 适配器(装进用户在用的助手)

适配器不在应用里,**这一步永远需要一份仓库克隆**;克隆不要删(omp、pi、Claude Code、dsh 装的是指向它的链接):

```bash
cd ~/.tcn/repo
python3 scripts/install.py                 # 只打印每个宿主要做的事
python3 scripts/install.py --yes omp pi    # 用户看过计划、点头之后;宿主名见下
```

| 宿主名 | 助手 | 装完只能本人做的 |
|---|---|---|
| `omp` | omp | 无 |
| `pi` | pi | 无 |
| `claude` | Claude Code | 无 |
| `codex` | Codex | 在 Codex 里 `/hooks` 信任这个钩子 |
| `hermes` | Hermes | 在终端里授予 `conversation.cards`(回答 `y`) |
| `dsh` | dsh | profile 不是 `web` 时先设 `BSC_DSH_PROFILE=<name>` |
| `orca` · `workbuddy` | Orca · WorkBuddy | 不用装;带调试端口启动:`open -a "Orca" --args --remote-debugging-port=9222` |

向导不带 `--yes` 只是计划——没加它就不要对用户说「装好了」。网关不在默认地址时设 `BSC_GATEWAY_URL`。

### 让 agent 管配置(挂 MCP)

```bash
pi mcp add tcn --url http://127.0.0.1:18080/mcp                  # pi
claude mcp add --transport http tcn http://127.0.0.1:18080/mcp   # Claude Code
o2ctl mcp mount tcn --url http://127.0.0.1:18080/mcp             # omp
```

其它客户端填同一个地址;只会起子进程的用 `tcn-gateway mcp`。

## 配置

走 MCP:先看、再改、再试译,每一步都有返回值可核。

| 想做什么 | 怎么做 |
|---|---|
| 调翻译策略(多短的不译、超时) | `tcn_config_get {group: "policy"}` → `tcn_config_set {set: {"policy.min_words": 3}}` |
| 换翻译模型 | `tcn_config_get {group: "translator"}` → `tcn_config_set {set: {"translator.base_url": "…", "translator.model": "…", "translator.api_key": "…"}}`;回退模型是 `translator.fallback.*` |
| 改显示方式 | `tcn_config_get {group: "display"}`(`mode`:`bilingual` / `zh_only` / `off`) |
| 启停一条线路 | `tcn_plugins` → `tcn_plugin_toggle` |
| 确认真的生效 | `tcn_translate {text: "The build finished without errors."}` |

多个键一次改用 `set`,要么全生效要么一个都不改;键不在注册表、类型不对会被拒并说清要什么。密钥可写不可读——**不要把用户给的密钥回显到对话里**。

没挂 MCP 时用 `PATCH /config`: `curl -s -X PATCH http://127.0.0.1:18080/config -H 'content-type: application/json' -d '{"set":{"policy.min_words":3}}'`。不要直接改 `config.json5`:要重启网关才生效,还绕过了校验。

## 验证

1. `/healthz` 有 `version`,`/status` 的 `plugins.ready` 是出厂的线路数(8)。
2. 「插件」里用户装的那条线路是 ready: `curl -s http://127.0.0.1:18080/plugins`。
3. `tcn_translate` 或管理界面(<http://127.0.0.1:18080/ui>)的「翻译」页能译出中文。
4. 让用户对助手说一句,回答下面出现译文。

## 排查

| 现象 | 先看什么 |
|---|---|
| 没有译文 | 「插件」页这条线路是不是 ready、有没有被停用;「记录」页那条请求的原因(`skip` = 策略判不用译,`miss` = 译不出)。默认的免登录翻译要能访问 `edge.microsoft.com`、`translate.googleapis.com` |
| `/healthz` 不通 | 应用没在运行(菜单栏图标),或 `18080` 被占;日志在 `~/Library/Application Support/tcn/logs/`(`app.log`、`gateway.log`) |
| 菜单栏显示「由别处启动」 | `18080` 上已经有另一个网关,应用在用它;不是故障 |
| 设置存不了,`config file not found` | 配置文件不存在:重启应用(0.2.2 起自动生成),或 `tcn-gateway --write-defaults <配置路径>` |
| 改了适配器源码不生效 | omp / pi / Claude Code / dsh 是链接,重启宿主即可;Hermes / Codex 是拷贝,重跑安装向导 |

细节见 [安装指南](https://github.com/embaobao/aiThink2cn/blob/main/docs/install.md);协议与端点见 [核心架构](https://github.com/embaobao/aiThink2cn/blob/main/docs/core-architecture.md)。

## 不要做的事

- 不为了「有译文」去改发往模型的内容,不把译文塞进对话或会话。
- 不替用户点「仍要打开」、信任钩子、授予能力——这几步只能本人做,说清楚让他做。
- 安装、卸载改用户目录前先把计划给用户看;不带 `--yes` 的输出不是「已完成」。
- 打 tag、发 Release 是对外动作,没有用户明确同意不做。
