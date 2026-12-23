# dsh-bilingual · DeepSeek Harness(dsh)插件

在 [DeepSeek Harness](https://github.com/deepseek-ai/dsh)(dsh)的 Web 界面里,给助手回复加上中文译文。纯显示:只读会话快照、只调翻译网关(`tcn-gateway`,默认 `http://127.0.0.1:18080`),不写会话,不进模型上下文。

## 它能做什么

| 能力 | 支持 | 说明 |
|---|---|---|
| 正文翻译 | 支持 | 回合完成后,回复下方一块译文卡 |
| 思考翻译 | 支持 | 默认开(`display.translate_thinking`) |
| 代码块 | 可配 | `display.translate_code: true` 时只译代码块里的注释行,代码原样 |
| 回复后跟一块译文卡 | 默认 | `turnTail` 插槽 |
| 每条回复一个「译」按钮 | 支持 | `display.dsh_form: "button"` 或 `"both"` |
| 在正文每段**下面内联**译文 | 不做 | dsh 的内建消息渲染器不对外导出,内联必须顶掉官方渲染器——不做 |
| 「只看译文」(隐藏原文) | 不做 | 同上:藏不掉原文。设了 `zh_only` 也按双语显示 |
| 译文里链接可点 | 原生 | dsh 自己渲染 markdown,译文里的 URL 保持可点 |

两种显示形态都走 dsh 的 **list 插槽**(`conversation.chat.turnTail` 和 `conversation.chat.assistant-actions`):多个插件各占一个 id,互不冲突,也不替换任何官方渲染器。

## 安装

需要:dsh ≥ 0.2.2、翻译网关在跑(`./start.sh`)。

```bash
# 1. 装进你的 profile(link 形态:改源码即生效,不用重装)
dsh plugin --profile <name> add /path/to/aiThink2cn/packages/dsh-bilingual

# 2. 激活:把本包 cordis.patch.yml 里的条目并进该 profile 的 cordis.patch.yml
#   (~/.dsh/profiles/<name>/cordis.patch.yml,追加在最外层数组的末尾)
- insert:
    - id: bsc-bilingual
      name: tcn-dsh-bilingual

# 3. 告诉插件网关在哪(浏览器里没有环境变量,地址由 dsh 进程带进页面)
export BSC_GATEWAY_URL=http://127.0.0.1:18080   # 默认值就是它;网关换了端口才需要(旧名 BSC_TRANSLATE_URL 仍兼容)
dsh <name>
```

也可以用安装向导:`python3 scripts/install.py dsh`(默认只打印计划,加 `--yes` 才动手)。

卸载:从 profile 的 `cordis.patch.yml` 里删掉那条 `insert`,再 `dsh plugin --profile <name> remove tcn-dsh-bilingual`。

## 配置

插件**不读配置文件**。它只向网关要配置(`GET /config`):翻译策略与显示效果(`mode` / `translate_code` / `translate_thinking` / `max_chars`)与其他宿主共用同一份。网关只在启动时和管理界面改配置时重新加载:在设置页改的立即生效;手改仓库根 `config.json5` 后要重启网关。两种都是下一回合生效。

唯一与 dsh 有关的设置是 `display.dsh_form`(同在 `config.json5` 的 `display` 段):

| 值 | 效果 |
|---|---|
| `"card"`(默认) | 回合完成后,回复下方一块译文卡 |
| `"button"` | 每条已定稿回复一个「译」按钮,点了才展开 |
| `"both"` | 两者都要 |
| `"off"` | 不显示 |

## 日志

浏览器控制台,消息带 `[bsc.dsh]` 前缀(`plugin.loaded` / `config.loaded` / `config.load_failed` / `translate.ok` / `translate.failed`)。每段译文的请求 ID 是 `dsh-turn<回合号>.<序号>` 或 `dsh-msg.<序号>`,网关的翻译记录里用同一个 ID 可以对上:

```bash
curl 'http://127.0.0.1:18080/records/search?q=dsh-turn1'
```

## 设计说明:为什么是「回复后跟一块」

dsh 的聊天节点由 keyed 插槽 `conversation.chat.node` 渲染,一个 key 一个渲染器——「复用 key 即替换」。第三方插件要往 `assistant-step` 里加东西,就得接管官方渲染器(markdown、图片、文件提及、推理折叠全部重写)。运行时实测:`require('@deepseek-ai/dsh-client-ui-chat/client')` 只导出 5 个运行时值,内建的 `AssistantNodeView` / `ReasoningContent` 不在其中,无法包装。

所以正文与思考改从**会话快照**取(`useChat` → `locations.getTurn(turn)` → `nodes.get(key)` → `assistant-step` 节点的 `blocks`),显示放在不与任何人冲突的 list 插槽里。

网关地址的传递也是同一思路:浏览器半没有环境变量,Node 半(`index.js`)在 dsh 进程里读 `BSC_GATEWAY_URL`,经 dsh 官方的 `webserver/index-inject` 事件发成页面全局 `__DSH_BSC_GATEWAY__`(与 dsh 自己发布 `__DSH_CONNECTION_RECOVERY__` 同一机制,dsh 会转义 `<`)。

## 检查

```bash
node checks/dsh-demo/kit-test.js packages/dsh-bilingual/client.js   # 离线:切段 / 预筛 / 截断
checks/dsh-demo.sh                                                    # 端到端:隔离 dsh + 假模型 + 真实翻译
```

端到端检查需要本机的 dsh、Google Chrome 和 node ≥22;它用 `DSH_HOME` 把整个 dsh 隔离到 `.work/dsh-demo/`,用本地假模型(不花钱),不碰 `~/.dsh`,并经 `checks/lib.sh` 起 release 构建的 Rust 网关。

## 已知限制

- 一个回合里有多条助手回复时,译文卡合并成一块放在回合末尾(`button` 形态是每条一个按钮)。
- 回合还在进行时不显示译文(卡片只在回合完成后出现)。
- `zh_only` 不生效,按双语显示。
