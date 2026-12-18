# Bilingual-Sidecar 方案核实报告

日期:2026-12-18
对象:盟哥转发的「结合 WhiteBr1ck/agy-powertools 核心工程设计」的双语翻译套件方案
参照源码:`~/workspace/open-source/agy-powertools` @ v2.20.9 (MIT)

## 结论

该方案把 agy-powertools 的**真实设计思想**与**错误的参数/虚构的 Issue**混在一起。
六项「核心工程设计」中,4 项概念属实但细节被改写,2 项为凭空虚构。
按原文提示词直接生成代码,会产出一套行为与承诺不符、且存在安全与正确性缺陷的工程。

## 逐条核实

| 方案声称 | 核实结果 | 源码证据 |
| --- | --- | --- |
| CDP 无侵入注入 | **属实** | `native-host.mjs` 经 `DevToolsActivePort` 连 WebSocket,发 `Runtime.evaluate` / `Page.addScriptToEvaluateOnNewDocument` 注入 `native-ui.js`;不改客户端文件 |
| DOM 晚加载补漏 | **属实** | `native-ui.js:5571` 有 `thinking-collapsible-trigger`;多处 `MutationObserver`(:5837/:5993/:13421)、`toggle` 事件(:11540)补扫折叠 Thinking 块 |
| XML 标签防指令劫持 | **部分属实,标签名错** | 真实用 `<source_text>`(`translator.mjs:850/874`),不是 `<translate_source>`;真实系统提示词是英文 "You are a translator, not a coding assistant...",不是中文「无感情的机器翻译引擎」;另有 `wrapThinkingSource` 防闭合注入、`isHijackedThinkingTranslation` 拦截 tool_call 输出 |
| 流式完整性校验 | **部分属实,归属错** | `ai-provider.mjs` 确有 `[DONE]` / `finish_reason` / `stream-incomplete` / `stream-truncated` 校验(:1558/:2392/:2978/:3298),但这是**翻译引擎自己的 LLM 调用层**,不是「代理转发上游流的完整性校验」;方案把两层混为一谈 |
| 长效防污染缓存(30 天) | **参数错、介质错** | 真实 TTL = **7 天**(`translator.mjs:18` `7 * 24 * 60 * 60 * 1000`),介质是 **JSON 文件** `thinking-translate-cache.json`(:915),不是 SQLite;SHA-256 做 key 属实(:1066);「拒答话术过滤」由 `isValidAiSummaryTranslation`(:885)做非空/字数/目标文字校验 |
| 双模式切换(双语/仅译文/关闭) | **虚构** | 源码无三态悬浮条;agy-powertools 是「思考块替换式翻译 + 标题翻译」,无「双语对照插入卡片」模式。悬浮控制条是方案自行设计,不能标为「类似 agy-powertools」 |

## Issue 编号核实

| 编号 | 是否存在 | 说明 |
| --- | --- | --- |
| #523 | 存在 | README:423 自定义 AI 翻译不把命令摘要当指令、空译文不记成功、晚加载思考块补译 |
| #604 | 存在 | `translator.mjs:848` 注释 + README:377,防 agent-tuned 模型把计划当指令 |
| #610 | 存在 | README:377,拦截异常输出防污染缓存 |
| #725 | **不存在** | 全仓库 0 处;「Issue #725」为虚构引用 |

## 方案自身的技术缺陷(与 agy 无关,但会踩坑)

1. **「对上游请求 0 修改」与「追加译文到流」自相矛盾**:CLI 代理把 `[译]` 引用块追加到 assistant 流,下游 CLI 会把译文一并写入对话历史,污染多轮上下文。真正零污染只能做渲染层旁路(Orca 侧可以,CLI 侧做不到)。
2. **Anthropic 时序破坏**:`message_stop` 之后再追加文本,客户端会以协议错误拒绝;方案称「确保不破坏时序」但机制上无法保证。
3. **翻译模型自带工具调用能力**:小模型/量化模型在 `<source_text>` 隔离下仍可能输出 tool_call;agy 的双层防御(提示词 + 输出侧拦截)必须都做,方案只写了提示词。
4. **SSE 流中「忽略 tool_use 载荷」实现难度被低估**:需要维护协议级的 block 游标,不是简单跳过 ` ``` ` 围栏。

## 建议(若决定落地)

- 把「参考 agy-powertools」改为「借鉴思路」,删除 Issue #725 与「类似 agy 双模式」的不实标注。
- 缓存 TTL 与介质按实际需求自定(30 天/SQLite 可以),但不要写成「复刻」。
- 统一 XML 标签为 `<source_text>`(或自定义但全文一致),并补齐输出侧二次校验。
- CLI 透明代理如果要「零污染历史」,需要重新设计:只旁路显示、不回写流。
- Orca 是否暴露 `--remote-debugging-port` 需先实测,Orca 未必基于 Electron。
