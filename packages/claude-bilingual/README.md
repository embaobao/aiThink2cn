# claude-bilingual

tcn 的 Claude Code 插件:回答结束后,把最终回答译成中文,以一块纯文本显示在这轮回复之后(transcript 里)。

插件只登记一个 `Stop` 钩子。Claude Code 自己的盘点(`claude plugin details`)把它标成 **harness-only — no model context cost**:译文只进界面,**不进模型上下文**。译文来自 tcn 的翻译网关(`tcn-gateway`,默认 `http://127.0.0.1:18080`)。钩子每回合新起一个进程,每次都向网关要配置,所以网关那边配置一变,下一回合就生效(在管理界面设置页改的立即生效;手改 `config.json5` 要重启网关)。

插件名是 `bilingual-sidecar-claude` 而不是目录名 `claude-bilingual`:宿主校验器把 `claude-` 开头的名字判为 Anthropic 官方保留,第三方插件不能用。

## 安装

先起翻译网关(在 aiThink2cn 仓库根目录;零配置即可用):

```bash
./start.sh
```

钩子由 `python3` 运行:PATH 上有 Python 3.9+ 即可,只用标准库。

**长期安装(推荐)**——插件目录自带一个本地 marketplace,两条命令(安装向导 `python3 scripts/install.py claude` 做的也是这两步):

```bash
claude plugin marketplace add <仓库>/packages/claude-bilingual
claude plugin install bilingual-sidecar-claude@bilingual-sidecar
```

按路径添加的 marketplace 是**原地读取**的:以后 `git pull` 更新了 `stop_hook.py`,不用重装。

**只对本次会话生效**:

```bash
claude --plugin-dir <仓库>/packages/claude-bilingual
```

卸载:

```bash
claude plugin uninstall bilingual-sidecar-claude@bilingual-sidecar
claude plugin marketplace remove bilingual-sidecar
```

### 哪些验证过

在 Claude Code 2.1.348 上、隔离的配置目录里(不调用模型)验证过:

- `claude plugin validate packages/claude-bilingual`:`Validation passed with warnings`(警告只有插件名那条,见上)。
- 长期安装:`marketplace add` → `install` 成功;`claude plugin list` 显示 `✔ enabled`;`claude plugin details bilingual-sidecar-claude` 列出 `Hooks (1) Stop`。卸载的两条命令也跑通。
- 会话加载:`claude --plugin-dir packages/claude-bilingual plugin list` 显示 `bilingual-sidecar-claude@inline ✔ loaded`。
- 钩子本身的契约:`checks/claude-hook.py`(假网关,离线)。

**没验证的**:真实会话里 `Stop` 事件触发钩子、译文显示在 transcript 里的实际观感——这要模型参与,端到端检查待补。

## 配置

钩子运行时读环境变量。钩子继承启动 `claude` 的那个 shell 的环境,直接 `export` 即可:

| 变量 | 默认 | 含义 |
|---|---|---|
| `BSC_GATEWAY_URL` | `http://127.0.0.1:18080` | 翻译网关地址(旧名 `BSC_TRANSLATE_URL` 仍兼容) |
| `BSC_HOOK_TOTAL_TIMEOUT_S` | `8` | 整个钩子的时间预算(秒)。要小于 `hooks/hooks.json` 里登记的 `timeout`(10):宿主计时还包含解释器启动 |
| `BSC_HOOK_DEBUG` | 未设 | 设了就把诊断信息写到 stderr |

单次翻译请求的上限来自网关下发的 `policy.request_timeout_s`,不再单独设。

### 显示效果

每个配置项的说明在网关配置文件 `config.json5` 的注释里(`tcn-gateway --write-defaults <path>` 生成)或管理界面的设置视图里;在设置视图里改的立即生效,手改文件要重启网关。钩子只有一块纯文本显示区域,所以能实现的项有限——做不到的项钩子会忽略:

| 配置项 | 在 Claude Code 里 |
|---|---|
| `mode` | `"bilingual"` / `"zh_only"`:回复后显示译文;`"off"`:不译 |
| `translate_code` | 译代码块里独立的注释行(`#` / `//` / `--`);代码行与行尾注释逐字原样 |
| `max_chars` | 单次显示的译文上限,超出截断加 `…`。宿主对钩子的纯文本 stdout 另有 10,000 字符上限(超过会存成文件、只留预览),别调到 1 万以上 |
| `style` | **不适用**:显示样式由 Claude Code 决定 |
| `translate_thinking` | **不适用**:钩子只拿最终回复正文,不读思考内容 |

### 能力

| | 本适配器 |
|---|---|
| 正文 | 支持:整条最终回复;回答结束后跟一块译文 |
| 思考 | 不支持(未做) |
| 内联(译文紧贴原文段落) | 不支持:`Stop` 钩子只有「回复后追加一块文本」这一个出口 |

## 行为约束

这些是钩子**故意**遵守的边界,改代码时不要破坏(依据 [hooks 参考](https://code.claude.com/docs/en/hooks)的 `Stop` 一节):

- **stdout 只写纯文本**:退出 0 时 Claude Code 把 stdout 当文本显示。宿主只看首尾字符判断是不是 JSON——以 `{` 开头、以 `}` 结尾的输出会被当成钩子的控制输出(解析失败会在界面报 `hook failed`,解析成功则字段生效)。所以译文以 `{` 开头时,钩子在前面垫一行 `译文:`。没有译文时 stdout 为空。
- **不输出 `systemMessage` / `additionalContext`**:它们会进模型上下文,等于往对话里塞内容。
- **绝不 `decision: "block"`、绝不 exit 2**:那会让模型继续跑,并把 stderr 当成新的指令。
- **任何异常都退出 0 且不输出**:钩子崩了不能拖住 Claude Code。
- **`stop_hook_active` 为真时不译**:这一轮是被上一个 `Stop` 钩子续跑出来的,再输出就是重复显示;这时钩子连网关都不碰。
- **同步执行,有总时间预算**:Claude Code 等钩子跑完才收尾回合。翻译慢时宁可少显示,也不拖住。
- **stderr 默认静默**:排查时才开 `BSC_HOOK_DEBUG`。

## 已知限制

- **只在回答结束时触发**:只译最后一条回复(`last_assistant_message`),中间的工具调用后不显示。
- **思考内容没做**:Claude Code 的思考是明文,在 `transcript_path` 指向的 JSONL 里(`content[].type == "thinking"` 的 `thinking` 字段);拿得到,但没做。
- **不是内联**:译文是整块跟在回复后面,不是逐段贴在原文下方。
- **代理环境**:钩子发往网关的请求不走代理——shell 里设了 `http_proxy` 也不需要配 `no_proxy`。这是 Hermes / Codex / Claude 三个适配器共用的 `_bsc_kit.py` 的行为(显式给空的 `ProxyHandler`)。

## 开发注意

- 契约与显示配置的离线测试:`checks/claude-hook.py`(假网关)。`stop_hook.py` 与 `_bsc_kit.py` 要一起部署;`_bsc_kit.py` 在 Hermes / Codex / 这里是同一份文件(`python3 checks/kit-sync.py` 挡漂移),改一份必须同步三份。
- 宿主自己的校验器:`claude plugin validate packages/claude-bilingual`(需要装了 Claude Code,所以不在 `checks/all.sh` 里)。第三方插件名不能以 `claude-`、`anthropic-`、`anthropics-`、`cc-plugin-` 开头,不能是 `claude`、`anthropic`、`anthropics`、`claude-code`、`claude-mods`,也不能把 `official` 和 `claude` / `anthropic` 放在一起——改插件名前先过一遍它。
- 钩子命令登记成 exec form(`command` + `args`):宿主文档建议凡是引用 `${CLAUDE_PLUGIN_ROOT}` 的钩子都用它,路径里有空格也不用操心引号。
- 隔离调试用 `CLAUDE_CONFIG_DIR=<沙箱目录>`:插件的安装记录和 marketplace 登记都写在这个目录里,不碰 `~/.claude`。
