# bsc-omp-bilingual

Bilingual-Sidecar 的 omp 插件:在助手**正文段落**和**思考块**下方显示中文译文。

纯显示。会话记录、`/export`、发给模型的上下文都保持原文——这是 omp 对这两个渲染器接口的契约。译文来自本地翻译内核(Bilingual-Sidecar 的 `bsc-proxy`)。

```
The build finished without errors, and all three checks passed.
▏ [译] 构建顺利完成，三项检查均通过。

Next I will run the browser check on a real page, then commit the result.
▏ [译] 接下来我会在真实页面上运行浏览器检查，然后提交结果。
```

思考块下方是 `│ 译 …` 行。代码块不翻译;已是中文、或没有英文单词的段落不送翻译。

## 安装

先起翻译内核(在 Bilingual-Sidecar 仓库根目录):

```bash
./start.sh
```

再装插件。link 形态:登记一次,之后直接 `omp` 启动即生效,改源码也即时生效:

```bash
omp install packages/omp-bilingual
```

不想登记、只想临时用一次:

```bash
omp -e packages/omp-bilingual/index.ts
```

卸载:`omp plugin uninstall bsc-omp-bilingual`。

## 配置

| 项 | 怎么设 | 默认 |
|---|---|---|
| 翻译内核地址 | 环境变量 `BSC_TRANSLATE_URL` | `http://127.0.0.1:18080/translate` |
| 正文渲染器 | omp 设置项 `extensionRenderers.assistantText`(Tools → Extensions → Extension Reply Renderers) | 未显式设置时由插件在内存里打开,不写你的配置 |
| 思考块渲染器 | 无开关,始终生效 | — |

设了 `extensionRenderers.assistantText` 就以你的设置为准。

## 日志

插件走 omp 的官方日志通道 `pi.logger`,不自己写文件。所有消息带 `bsc.` 前缀:

| 消息 | 含义 |
|---|---|
| `bsc.loaded` | 插件加载:`translateUrl`、渲染器开关来源、omp 日志文件路径 |
| `bsc.session_start` | 会话开始(含模型名) |
| `bsc.translate.request` | 发起一次翻译:`rid`、`kind`(text / think)、`chars` |
| `bsc.translate.ok` | 译出:`ms`、`cached` |
| `bsc.translate.empty` / `http_error` / `failed` | 没译出及原因 |

每条翻译请求有一个 `rid`(`omp-text-3`、`omp-think-1` 这样的形式),omp 还会自动补上 `sessionId`。某段没出译文时,用 `rid` 在 omp 日志里查原因。

omp 的日志在 `~/.omp/logs/omp.<日期>.<pid>.log`,是 JSON 行:

```bash
rg '"message":"bsc\.' ~/.omp/logs/omp.*.log | tail -20
```

仓库根目录的 `./logs.sh omp` 做的是同一件事。

## 已知限制

- 思考块的译文只能整体加在块下方,不能穿插在各段之间(接口只给整块文本)。
- 思考渲染器的上下文没有消息标识,多轮回复的思考块共用防抖键。
- 回复滚出屏幕后再补译文需要 omp 重建滚动区,长回复下可能卡顿。
