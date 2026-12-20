# hermes-bilingual

Bilingual-Sidecar 的 Hermes 插件:每条回答结束后,在它后面显示一张中文译文卡片。

纯显示。译文经 Hermes 的 `post_card` 落在会话里,模型只看到一行不透明引用,**译文本身不进模型上下文**。译文来自 Bilingual-Sidecar 的**翻译网关**(`bsc-gateway`,默认 `http://127.0.0.1:18080`);插件在加载时向网关要一次配置,不读配置文件。

```
☤ Hermes
The build finished without errors, and all three checks passed.
bsc-proxy --selfcheck   # keep_me_intact
Below is the command that reproduces the verification locally:
───────────────────────────────────────
─ 7.4s · 8:59 PM
  构建顺利完成，三项检查均通过。
以下是在本地复现验证的命令：
接下来我会在真实页面上运行浏览器检查，然后提交结果。
───────────────────────────────────────
```

## 安装

先起翻译网关(在 Bilingual-Sidecar 仓库根目录;零配置即可用):

```bash
./start.sh
```

把插件放进 Hermes 的插件目录并启用。启用时 Hermes 会列出它申请的能力(`conversation.cards`),需要你确认:

```bash
cp -R packages/hermes-bilingual ~/.hermes/plugins/hermes-bilingual
hermes plugins enable hermes-bilingual     # 交互式确认:Grant these capabilities? → y
hermes plugins validate ~/.hermes/plugins/hermes-bilingual   # 可选:用 Hermes 自己的校验器检查
```

能力必须在**交互式终端**里授予:非交互会话下 Hermes 一律拒绝(fail closed)。卸载:`hermes plugins disable hermes-bilingual` 后删目录。

## 配置

| 项 | 怎么设 | 默认 |
|---|---|---|
| 网关地址 | 环境变量 `BSC_GATEWAY_URL`(启动 `hermes` 时带上;旧名 `BSC_TRANSLATE_URL` 仍兼容) | `http://127.0.0.1:18080` |
| 思考内容的译文 | Hermes 配置 `plugins.stream_reasoning_deltas: true` | 关闭(思考内容不翻译) |

### 显示效果(仓库根 `config.yaml` 的 `display` 段;改了保存后下一回合生效,不用重启 Hermes)

Hermes 只有一张卡片,所以能实现的项有限——做不到的项插件会忽略:

| 配置项 | 在 Hermes 里 |
|---|---|
| `mode` | `bilingual` / `zh_only`:发译文卡;`"off"`:不发卡 |
| `translate_code` | 译代码块里独立的注释行(`#` / `//` / `--`);代码行与行尾注释逐字原样 |
| `max_chars` | 卡片文本上限(卡片硬上限 2000,取两者较小) |
| `style` | **不适用**:卡片样式由 Hermes 决定 |
| `translate_thinking` | **不适用**:取决于上面的 `stream_reasoning_deltas` |

## 日志

插件用 Hermes 自己的日志体系(`hermes_cli.plugins.bilingual`),消息带 `bilingual.` 前缀:

| 消息 | 含义 |
|---|---|
| `bilingual.loaded` | 插件加载(含网关地址) |
| `bilingual.config.loaded` | 从网关拉到的策略与显示配置 |
| `bilingual.translate.request` / `ok` | 每段翻译:`rid`(`hermes-text-1.1` = 第 1 条回答的第 1 段)、字符数、是否缓存 |
| `bilingual.translate.failed` / `empty` / `http_error` | 没译出及原因 |
| `bilingual.card.posted ok=True` | 卡片已投递到会话 |
| `bilingual.session_key.missing` | 回调里拿不到会话键(此时卡片无法投递) |

```bash
rg 'bilingual' ~/.hermes/logs/agent.log | tail -20
```

`rid` 与内核日志对得上:`./logs.sh rid hermes-text-1.1` 看一条请求从 Hermes 到内核的全链路。

## 已知限制

- **一张整卡,不是逐段穿插**:译文作为回答之后的一个独立块显示,不能像 omp 插件那样贴在每段下面(这是 Hermes 卡片机制决定的)。
- **思考内容默认不翻译**:需要开 `plugins.stream_reasoning_deltas`,本插件目前也只处理正文。
- **长回答截断**:卡片文本上限 2000 字符,超出部分截掉并加 `…`。
- 卡片在**整条回答结束后**才出现(不是流式跟随)。
- 只在 TUI / Desktop 里显示为会话行;`hermes -z` 单次模式下没有会话,卡片无处可投(会记 `no_conversation`)。

## 开发注意

- 隔离测试用 `HERMES_HOME=<沙箱目录>`:它能隔离插件发现、配置、会话;Hermes 会在沙箱里复制一份运行时(约 1.4 GB)。
- **`HERMES_HOME` 隔离不了 gateway 的控制通道**:`hermes gateway stop/restart` 看到的是你真实的 gateway。沙箱里跑过 TUI 后,清理沙箱 gateway 只能按它特有的命令行形态找进程,不要用 `hermes gateway stop`。
- 端到端检查:`checks/hermes-demo.sh`(真实 TUI + 假上游 + 真实翻译,零模型额度)。
