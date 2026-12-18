# Bilingual-Sidecar 优化提案

日期:2026-12-18
状态:已实施(2026-12-18;落地差异见文末「实施记录」)
依据:`docs/reviews/2026-12-18-bilingual-sidecar-架构核实.md`

## 前提实测(已在本机确认)

- Orca = Electron 应用,bundle id `com.stablyai.orca`,版本 1.4.312,含 `Electron Framework.framework` 与 `Orca Helper (Renderer).app`。
- 结论:`--remote-debugging-port=9222` 的 CDP 挂载路线**成立**,但须在启动脚本里实测端口是否真的开放(Electron 可由 `app.commandLine` 主动屏蔽该参数)。
- 本机已安装:`omp`、`hermes`(`~/.local/bin/`),Orca(`/Applications/Orca.app`)。

## 相对原转发文案的 7 项优化

| # | 原文案 | 问题 | 优化后方案 |
| --- | --- | --- | --- |
| 1 | 渲染层 + 终端流同时插入译文 | 译文进 assistant 流会写入 CLI 多轮历史,「零污染」承诺不成立 | 分载体处理:Orca 走 DOM 旁路(零污染成立);CLI 走**只旁路显示、不回写流**——译文输出到终端独立的 stderr/日志通道,不追加进 SSE 的 assistant 内容 |
| 2 | Anthropic 流里 `message_stop` 后追加文本 | 客户端按协议报错,时序不可保证 | CLI 侧对 Anthropic 协议**放弃流内注入**,仅用旁路显示;OpenAI 侧同样默认旁路,流内注入作为可选实验开关,默认关闭 |
| 3 | 缓存 30 天 + SQLite | 属错误归因,非 agy 真实设计 | 保留 30 天/SQLite 作为**本项目自定义决策**,在 README 明确标注「自定义,非复刻 agy」;key 用 SHA-256(含引擎/模型/目标语言) |
| 4 | XML 标签 `<translate_source>` + 中文提示词 | 与真实代码不符;只有提示词一层防御 | 统一标签为 `<source_text>`;补 agy 的双层防御:输出侧 `isHijackedThinkingTranslation` 式的 tool_call 拦截 + 译文有效性校验(非空/长度/含目标文字/英文残留) |
| 5 | 泛化的 DOM 选择器 `[class*='thought']` 等 | 误判率高,可能翻译不该翻译的用户输入 | Orca 实际 DOM 未知,实施第一步必须先 dump 真实页面结构,基于 `data-testid`/语义锚点写选择器;白名单容器 + 跳过 `<pre>/<code>/<textarea>/<input>` + 含 ≥4 连续汉字跳过 |
| 6 | 无共享翻译内核 | Node 与 Python 两套逻辑重复,缓存/提示词易漂移 | 单一翻译内核:Python `translator.py` 暴露本地 HTTP `/translate`,Node daemon 通过 HTTP 调用;两模块共用同一 SQLite 缓存与提示词 |
| 7 | 未提 Electron 调试参数可能被屏蔽 | 启动后无 CDP,排查成本高 | `start.sh` 启动后轮询 9222,超时给出明确错误与手动启动命令;README 写明 Orca 需完全退出后用调试参数冷启动 |

## 交付结构(建议)

```text
aiThink2cn/
├── config.yaml                     # 统一配置(上游地址、翻译后端、缓存、超时)
├── start.sh                        # 一键启动 + 9222/18080 健康检查 + 优雅退出
├── shared/
│   └── translator.py               # 唯一翻译内核:XML 隔离 + 校验 + SHA-256 30天 SQLite 缓存 + HTTP /translate
├── cli-sidecar-proxy/
│   ├── requirements.txt            # fastapi uvicorn httpx pyyaml aiosqlite
│   └── server.py                   # OpenAI/Anthropic 双协议透明转发 + 旁路显示(不回写流)
└── orca-injector/
    ├── package.json                # 仅 ws + js-yaml
    ├── daemon.js                   # CDP 9222 发现 + WebSocket 注入 + 断线重连
    └── inject.js                   # MutationObserver + toggle 补扫 + 三态悬浮条 + HTTP 调翻译内核
```

## 零污染的正确实现(关键)

- **Orca**:只在 DOM 插入译文卡片,不改任何请求体,天然零污染。
- **CLI**:代理原样转发请求与响应流给上游与 CLI;译文通过独立通道(默认 stderr 或文件,可选 TTY 侧栏)呈现,**绝不追加进 assistant 的 SSE 文本**。这样 CLI 写入历史的仍是原始英文,多轮上下文不被污染。
- 验收方法:开一轮对话后检查 CLI 的 session 历史,确认其中不含任何 `[译]` 内容。

## 验收标准

1. `open -a Orca --args --remote-debugging-port=9222` 后,右下角出现三态控制条。
2. 点击折叠的 Thinking 面板,300ms 内触发补译;1000ms 防抖生效。
3. 30 天内重复文本秒出缓存;超时/断流/空译文/拒答均不写缓存。
4. Orca 侧代码块、路径、标识符不被翻译;无 tool_call 泄漏。
5. `omp` / `Hermes CLI` 配置本地代理后,上游请求体与原始响应逐字节一致,译文仅在旁路通道出现。
6. CLI session 历史中零译文污染。

## 风险与回退

- Orca 屏蔽 CDP 参数 → 模块 A 无法落地,需改用辅助显示窗口或跳过;模块 B 不受影响。
- Orca DOM 结构查不到稳定锚点 → 降级为纯文本节点过滤 + 用户手动框选翻译。
- 翻译后端不可用 → 静默放行原文,不阻塞主流程(与 agy 的失败策略一致)。

## 实施记录

7 项优化均已落地,与提案文案的差异:

- 目录:按标准化 monorepo 落在 `packages/`(translator-core / cli-sidecar-proxy / orca-injector,uv workspace + npm workspaces),替代提案的 `shared/translator.py`;内核仍唯一,经 `POST /translate` 供 Node 侧调用。
- CLI 默认 `proxy.inject_quotes: false`(旁路显示,译文进 `logs/proxy.log`),流内注入保留为实验开关。
- 响应头:代理不自造 `Connection`,并剔除上游的 `date` / `server`(uvicorn 会前置自己的,否则重复);请求/响应头按 raw 逐条转发,同名重复头不折叠。
- 切段:围栏开启前的文字单独成段;流在围栏内结束时丢弃未完成代码;围栏按长度配对(4 反引号围栏里的 3 反引号只是内容)。
- daemon 只在轮询状态翻转时记日志(Orca 没开是常态,否则每天约 4 万行)。
- 验收靠 `checks/` 下三个自带 mock 的自检脚本,命令见 README。
- omp 侧另验证了原生扩展路线(`packages/omp-bilingual`):不改 base_url,译文纯显示、不进模型历史;是否替换代理路线待定。
- 翻译后端改为零配置默认:移植 [WhiteBr1ck/agy-powertools](https://github.com/WhiteBr1ck/agy-powertools)(MIT)的免登录翻译
  (`packages/translator-core/src/bsc_translator/free.py`:技术片段遮罩、微软 Edge / Google GTX 两个免密钥通道、占位符完整性审计、通道粘性),
  作为候选链最后一档(模型 → 回退模型 → 免登录)。不移植其 Google HTML 通道(内嵌上游作者的第三方 API 密钥)。
  上游 `tests/ai-assist.test.mjs` 的相关用例与 58 个边界样例固定为 `checks/fixtures/upstream-mask-expected.json`,由 `checks/free-port.py` 对照。
