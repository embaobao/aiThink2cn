# codex-bilingual

Bilingual-Sidecar 的 Codex `Stop` 钩子:整回合结束后,把最终回答译成中文,显示在回合最后一条回答之后。

TUI 把钩子的 `systemMessage` 渲染成 `↳ Hook · <文本>`。只进 UI / 事件流,**不进模型上下文,也不进落盘的会话记录**。译文来自本地翻译内核(Bilingual-Sidecar 的 `bsc-proxy`)。

```
• The build finished without errors, and all three checks passed.
  bsc-proxy --selfcheck   # keep_me_intact
  Below is the command that reproduces the verification locally:
  npm run check
  Next I will run the browser check on a real page, then commit the result.
↳ Hook · 构建顺利完成，三项检查均通过。
    以下是在本地复现验证的命令：
    接下来我会在真实页面上运行浏览器检查，然后提交结果。
  Worked for 1s • 21:09
```

## 安装

先起翻译内核(在 Bilingual-Sidecar 仓库根目录):

```bash
./start.sh
```

把钩子脚本放到固定位置,并把登记项并进你的 `~/.codex/hooks.json` 的 `hooks.Stop` 数组:

```bash
mkdir -p ~/.codex/bsc-bilingual
cp packages/codex-bilingual/stop_hook.py ~/.codex/bsc-bilingual/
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
| `BSC_TRANSLATE_URL` | `http://127.0.0.1:18080/translate` | 翻译内核地址 |
| `BSC_HOOK_TIMEOUT_S` | `6` | 单次内核请求上限 |
| `BSC_HOOK_TOTAL_TIMEOUT_S` | `9` | 整个钩子的时间预算(要小于登记的 `timeout`) |
| `BSC_HOOK_DEBUG` | 未设 | 设了就把诊断信息写到 stderr |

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
- 隔离用 `CODEX_HOME=<沙箱目录>`:配置、会话记录、`hooks.json` 都跟着走(`codex doctor` 会报告解析到的 home);沙箱里配自定义 provider,用不上你的 OpenAI 登录。
- Codex 0.177+ **只讲 Responses API**(`wire_api = "responses"`),不再支持 chat completions——给 Codex 造假上游要实现 `/v1/responses` 的流式事件(`checks/codex-demo/fake-responses.py`)。
- PATH 上的 `codex`(npm 装的)可能缺平台依赖跑不起来;ChatGPT 桌面端内置了一份可用的。
