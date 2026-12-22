# codex-bilingual

tcn 的 Codex `Stop` 钩子:整回合结束后,把最终回答译成中文,显示在回合最后一条回答之后。

TUI 把钩子的 `systemMessage` 渲染成 `↳ Hook · <文本>`。只进 UI / 事件流,**不进模型上下文,也不进落盘的会话记录**。译文来自 tcn 的翻译网关(`tcn-gateway`,默认 `http://127.0.0.1:18080`)。钩子每回合新起一个进程,每次都向网关要配置,所以网关那边配置一变,下一回合就生效(在管理界面设置页改的立即生效;手改 `config.json5` 要重启网关)。

```
• The build finished without errors, and all three checks passed.
  git status --short   # keep_me_intact
  Below is the command that reproduces the verification locally:
  npm run check
  Next I will run the browser check on a real page, then commit the result.
↳ Hook · 构建顺利完成，三项检查均通过。
    以下是在本地复现验证的命令：
    接下来我会在真实页面上运行浏览器检查，然后提交结果。
  Worked for 1s • 21:09
```

## 安装

先起翻译网关(在 aiThink2cn 仓库根目录;零配置即可用):

```bash
./start.sh
```

把钩子脚本放到固定位置,并把登记项并进你的 `~/.codex/hooks.json` 的 `hooks.Stop` 数组(或者用安装向导 `python3 scripts/install.py codex`,默认只打印计划,加 `--yes` 才动手):

```bash
mkdir -p ~/.codex/bsc-bilingual
cp packages/codex-bilingual/stop_hook.py packages/codex-bilingual/_bsc_kit.py ~/.codex/bsc-bilingual/   # 两个文件都要:钩子 import 同目录的 _bsc_kit
```

`~/.codex/hooks.json` 里加一项(和你已有的 `Stop` 钩子并列,不要删别人的):

```json
{
  "hooks": {
    "Stop": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "python3 \"$HOME/.codex/bsc-bilingual/stop_hook.py\"",
            "timeout": 12,
            "statusMessage": "翻译为中文"
          }
        ]
      }
    ]
  }
}
```

然后在 Codex 里运行 `/hooks`,**信任这个钩子**——未信任的钩子不会运行。这是你本人的确认动作,Codex 不会替你做(非交互模式下一律跳过)。

卸载:从 `hooks.json` 删掉这一项。

## 配置

钩子运行时读环境变量。Codex 起钩子时的环境不一定继承你的 shell,所以需要改的话写在 `config.toml` 的 `shell_environment_policy.set` 里:

| 变量 | 默认 | 含义 |
|---|---|---|
| `BSC_GATEWAY_URL` | `http://127.0.0.1:18080` | 翻译网关地址(旧名 `BSC_TRANSLATE_URL` 仍兼容) |
| `BSC_HOOK_TOTAL_TIMEOUT_S` | `9` | 整个钩子的时间预算(要小于登记的 `timeout`) |
| `BSC_HOOK_DEBUG` | 未设 | 设了就把诊断信息写到 stderr |

单次翻译请求的上限来自网关下发的 `policy.request_timeout_s`,不再单独设。

### 显示效果(仓库根 `config.json5` 的 `display` 段;网关重新加载后,下一回合生效)

钩子只有一块 `systemMessage`,所以能实现的项有限——做不到的项钩子会忽略:

| 配置项 | 在 Codex 里 |
|---|---|
| `mode` | `"bilingual"` / `"zh_only"`:显示 `↳ Hook · 译文`;`"off"`:不译 |
| `translate_code` | 译代码块里独立的注释行(`#` / `//` / `--`);代码行与行尾注释逐字原样 |
| `max_chars` | 单次显示的译文上限,超出截断加 `…` |
| `style` | **不适用**:`↳ Hook` 块的样式由 Codex 决定 |
| `translate_thinking` | **不适用**:思考内容是加密的,拿不到 |

## 行为约束

这些是钩子**故意**遵守的边界,改代码时不要破坏:

- **只输出 `{"systemMessage": …}`**,没有译文时输出 `{}`。`Stop` 钩子退出 0 时 stdout 必须是 JSON。
- **绝不返回 `decision: "block"`**:那会让 Codex 继续跑,并把 `reason` 当成新的用户提示——等于往对话里塞内容。
- **同步执行,有总时间预算**:Codex 等钩子跑完才收尾回合。翻译慢时宁可少显示,也不拖住。
- **stderr 默认静默**:stderr 非空会被 TUI 当成钩子错误显示。排查时才开 `BSC_HOOK_DEBUG`。
- `stop_hook_active` 为真时不译(这一回合已被别的 `Stop` 钩子续跑,还会再触发一次,避免重复显示)。

## 已知限制

- **只在整回合结束时触发**:中间的工具调用、中间消息后不显示;只译最后一条回答(`last_assistant_message`)。
- **思考内容拿不到**:Codex 的 reasoning 在本地是加密的。
- **显示为「Hook」**:TUI 把它渲染成钩子输出块,没有专门译文的样式。
- `codex exec`(非交互)不渲染 `systemMessage`,只有 TUI 里能看到。

## 开发注意

- 端到端检查:`checks/codex-demo.sh`(真实 TUI + 假 Responses API + 真实翻译,零模型额度)。
- 契约与显示配置的离线测试:`checks/codex-hook.py`(假网关)。`stop_hook.py` 与 `_bsc_kit.py` 要一起部署;`_bsc_kit.py` 在 Hermes / Codex / Claude 三个目录里是同一份文件(`python3 checks/kit-sync.py` 挡漂移),改一份必须同步三份。
- 隔离用 `CODEX_HOME=<沙箱目录>`:配置、会话记录、`hooks.json` 都跟着走(`codex doctor` 会报告解析到的 home);沙箱里配自定义 provider,用不上你的 OpenAI 登录。
- Codex 0.177+ **只讲 Responses API**(`wire_api = "responses"`),不再支持 chat completions——给 Codex 造假上游要实现 `/v1/responses` 的流式事件(`checks/codex-demo/fake-responses.py`)。
- PATH 上的 `codex`(npm 装的)可能缺平台依赖跑不起来;ChatGPT 桌面端内置了一份可用的。
