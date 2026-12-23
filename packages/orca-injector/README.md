# tcn-orca-injector · CDP 注入器(Orca / WorkBuddy)

把中文译文直接显示在宿主自己的聊天界面里。`daemon.js` 逐个轮询各宿主的 CDP 端点,把页面脚本 `inject.js` 注入聊天页并保活;`inject.js` 按 daemon 下发的宿主名选 DOM 锚点,向翻译网关 `tcn-gateway`(默认 `http://127.0.0.1:18080`)要配置、调 `/translate`。翻译策略、显示设置和 daemon 自己的运行参数都不在这里配:全部由网关 `GET /config` 下发。

Orca 与 WorkBuddy 的插件系统都做不到消息级 UI,所以两者走同一条 CDP 注入路径。

## 安装与启动

```bash
./start.sh                                               # 网关 :18080 + 本 daemon(Ctrl+C 优雅退出)
open -a "Orca" --args --remote-debugging-port=9222       # 完全退出 Orca 后冷启动
WORKBUDDY_REMOTE_DEBUGGING_PORT=9333 open -a WorkBuddy   # 完全退出 WorkBuddy 后冷启动
```

宿主起来后 daemon 下一轮轮询(默认 2 秒)自动注入,页面右下角出现工具条即生效。两个宿主可以只开一个。

## 配置(来自网关)

daemon 不读配置文件。它唯一需要从外部知道的是网关地址:环境变量 `TCN_GATEWAY_URL`(兼容旧名 `BSC_GATEWAY_URL`),默认 `http://127.0.0.1:18080`。其余运行参数——CDP 端点(`inject.hosts`)、轮询间隔(`inject.poll_interval_s`)、日志目录(`inject.log`)——都向网关 `GET /config` 的 `inject` 段要。网关只在启动时和管理界面改配置时重新加载:轮询间隔与日志设置在设置页改,立即生效;`inject.hosts` 只能改文件(仓库根 `config.json5`,不存在时用 `./target/release/tcn-gateway --write-defaults config.json5` 生成),改完要重启网关。网关重新加载后,daemon 在下一轮心跳(5 秒)拿到新值,不用重启 daemon。`inject.log.dir` 相对配置文件所在目录解析,经 `/config` 下发时已是绝对路径:

```json5
inject:
  hosts: [
    { name: "orca", cdp_url: "http://127.0.0.1:9222", url_match: "." },
    { name: "workbuddy", cdp_url: "http://127.0.0.1:9333", url_match: "." },
  ],
  poll_interval_s: 2,
  log: { dir: "logs", level: "info", max_bytes: 2000000, backup_count: 5 },
```

每一项是一个 CDP 端点加一条认领规则。daemon 逐个端点轮询 `/json`,`type` 为 `page` 且 `url` 命中 `url_match`(正则)的 target 被注入,并带上 `host: name`。同一个端点配了多个宿主时按 `hosts` 的顺序,先命中的认领。

- 网关不在时 daemon 用内置的默认清单继续轮询(Orca `http://127.0.0.1:9222`、WorkBuddy `http://127.0.0.1:9333`),网关回来后自动换成网关下发的清单。
- `name` 必须是 `inject.js` 认识的宿主名(`orca` / `workbuddy`)。写错时页面按 Orca 的锚点扫描,日志里会有一条 `page.host.unknown`。
- 正则写错、或缺 `name` / `cdp_url` 的那一项会被跳过,并在 daemon 日志里说明。

## Orca

DOM 锚点来自 app.asar 1.4.312 的 renderer bundle,已在真实页面上验证:消息容器 `[data-native-chat-message-id]` 下的 `p` / `li` / `summary`,以及推理块 `[class*="group/reasoning"]`。翻译单位是逐段,代码块与输入区不译。

## WorkBuddy

- **启动**:完全退出 WorkBuddy 后执行 `WORKBUDDY_REMOTE_DEBUGGING_PORT=9333 open -a WorkBuddy`。WorkBuddy 5.13.2(bundle id `com.tencent.workbuddy.mac`)的主进程读到这个环境变量才会开调试端口,不设就不开。`open` 会把环境变量传给应用。端口约定为 9333(Orca 用 9222);换了端口就同步改 `inject.hosts` 里 WorkBuddy 那一项的 `cdp_url`。
- **选择器没有在真实页面上核实过**。`inject.js` 里 `HOSTS.workbuddy` 的类名是从 app.asar 读出来的静态证据,不是在运行中的 WorkBuddy 里查到的。WorkBuddy 的类名是 CSS Module 哈希(`_assistantMessage_ttf8p_178` 这种),所以按片段匹配:外层容器 `[class*="AssistantMessage"]` / `[class*="assistantMessage"]`,排除用户消息(`UserMessage` / `userMessage` / `UserBubble`)与输入区(`Composer` / `composer`,真实的输入区类名是 `wb-home-composer`)。WorkBuddy 升级后哈希类名可能变,届时要重新核对。
- **与 Orca 的差异**:

| | Orca | WorkBuddy |
|---|---|---|
| 开调试端口 | `open -a "Orca" --args --remote-debugging-port=9222` | `WORKBUDDY_REMOTE_DEBUGGING_PORT=9333 open -a WorkBuddy` |
| DOM 锚点 | 稳定的 `data-native-*` 属性,已核实 | CSS Module 哈希类名的片段,未核实 |
| 翻译单位 | 逐段(`p` / `li` / `summary`),代码块不参与 | 整条消息的外层容器:正文、思考、工具调用作为一个整体送译,译文卡插在整条回答后面,超出 `display.max_chars` 的部分被截断 |
| 仅看译文(`display.mode: zh_only`) | 只藏已译的段落,代码块照常显示 | 整条消息(含代码块、工具调用)都会被藏起来,只剩译文卡。收窄选择器之前不要在 WorkBuddy 上用这个模式,用工具条切回「自动」或「双语对照」 |
| 请求 ID | `orca-<序号>` | `workbuddy-<序号>` |

- **WorkBuddy 里没出译文时按顺序排查**:
  1. 调试端口开了没有:`curl -s http://127.0.0.1:9333/json/version`。不通说明 WorkBuddy 没有带着环境变量冷启动。
  2. daemon 认领了没有:`logs/daemon.log` 里找 `target <id> <url> host=workbuddy`。没有这一行说明没有 target 的 `url` 命中 `url_match`,用 `curl -s http://127.0.0.1:9333/json` 列出的实际 url 来改规则。
  3. 认领了、右下角有工具条、但没有译文卡:选择器与真实 DOM 不符。在 WorkBuddy 里打开 DevTools 查消息容器的 class,改 `inject.js` 的 `HOSTS.workbuddy`。保存即热重载,不用重启 daemon。

## 能力

显示项由网关 `GET /config` 下发,本注入器按下面的方式落地:

| 显示项 | 效果 |
|---|---|
| `display.mode` | 手选优先。工具条上有「自动 / 双语对照 / 仅看译文 / 已关闭」,手选结果存 `localStorage`;「自动」跟随配置 |
| `display.style` | `card`(卡片)/ `inline`(紧贴原文)/ `compact`(单行) |
| `display.max_chars` | 单条译文的显示上限,超出部分截断并加 `…` |
| `display.translate_code` | 不生效:代码块由宿主自己渲染,往里塞译文卡会破坏它 |
| `display.translate_thinking` | 不生效:Orca 的推理块始终翻译 |
| `links.providers` | 含 `jump` 时卡片上出现「↑ 原文 / 复制」 |

## 自检

三个检查都离线,不启动 Orca / WorkBuddy:

- `node checks/orca-mockcdp.js`:daemon 的行为(假 CDP + 假网关)。
- `node checks/orca-browser.js`:`inject.js` 在真实 headless Chrome 里的行为(按 Orca 锚点搭的测试页)。
- `python3 checks/inject-sel.py`:多宿主路由(`inject.hosts` 的 `url_match` → `host`)与 WorkBuddy 选择器表。WorkBuddy 那一页是按类名搭的假页面,只能证明选择器表的逻辑,不能证明它匹配 WorkBuddy 的真实 DOM。
