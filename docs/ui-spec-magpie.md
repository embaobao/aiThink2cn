# magpie 界面规格（实测）

从 `yetone/magpie` 的真实界面用 ego lite 逐项量出来的数值。
来源：`~/workspace/open-source/magpie/internal/gui/assets/app.css` + 运行中的 `magpie web`（1440×900，浅色）。
tcn 的管理界面按这份规格做；改界面之前先读这里，改完之后对着这里验。

## 调色（浅色）

| 角色 | 值 | 用在哪 |
|---|---|---|
| `--bg` | `#f4f4f6` | 窗口底、侧栏底（侧栏与主区**同色**） |
| `--card` | `#ffffff` | 列表容器、输入框、弹层 |
| `--card-2` | `#f9f9fb` | 二级面 |
| `--fg` | `#1c1c21` | 正文、开关「开」的状态 |
| `--fg-2` | `#4b4b53` | 次级文字 |
| `--muted` | `#68686f` | 说明文字、侧栏次要项 |
| `--ctl-fg` | `#63636b` | 次要按钮的文字 |
| `--line` | `#e3e3e8` | 容器边框、侧栏右缘 |
| `--line-2` | `#ececf0` | 行间分隔 |
| `--accent` | `#4f46e5` | **只给主操作按钮**和焦点环 |
| `--accent-soft` | `#eeedfd` | 选中底 |
| `--pill` | `#f1f1f4` | 分段控件底 |
| `--pill-hover` | `#e9e9ee` | |
| `--green` / `-soft` | `#189a58` / `#e4f6ec` | 就绪 |
| `--amber` / `-soft` | `#b45309` / `#fbf0df` | 警告 |
| `--red` / `-soft` | `#d64545` / `#fbe9e9` | 错误 |

强调色很省：一个页面里通常只有一处靛蓝。开关「开」用近黑，不用强调色。

## 字体

```
--font: -apple-system, BlinkMacSystemFont, "SF Pro Text", "Segoe UI", system-ui, sans-serif;
--code: ui-monospace, "SF Mono", Menlo, Consolas, monospace;
```

| 档 | 值 | 用在哪 |
|---|---|---|
| 正文 | `13px / 18.2px (1.4) / 400` | `body` |
| 品牌 | `13.5px` | 侧栏顶部的名字 |
| 页面标题 | `13px / 500` | |
| 控件 | `11.5px–12.5px / 400` | 行内文字、按钮、输入框 |
| 主按钮 | `12px / 500` | |
| 小标签 | `9.5px / 600` | 大写/字距的小标签 |
| 分组标签 | `11px / 500+` · 字距 `.04em` | 侧栏分组名 |
| `-webkit-font-smoothing: antialiased` | | 全局 |

## 外壳

```
侧栏      212px 宽（<860px 时 184px），与主区同底色，右缘 1px --line
顶栏      46px 高，padding 0 10px 0 14px
正文区    padding: 3px [16px] 8px [16px]；左右留白 = max(16px, 50% − 600px)
          → 正文最大宽 1200px，大屏居中
```

- 导航是**文字列表**（不是图标条）。每一项是 `button.nav-s`，当前项 `.cur`（文字 `--fg`、字重 500）。
- **主导航的选中形状**是一块**白片**：`.nav-top-hl`，高 `30px`、圆角 `7px`、底色 `--card`、带阴影 `--seg-edge`
  （`0 1px 2px rgba(0,0,0,.14), 0 0 0 .5px rgba(0,0,0,.08)`）。切页时它用**弹簧**滑到新行：
  `{ response: 0.42, damping: 0.84 }`（SwiftUI 的参数），有一点回弹。
- **分组子列表**的选中块是另一种：`.nav-hl`，高 `26px`、圆角 `6px`、`fg` 6.5% 的浅灰，`transform .24s`。
  （第一次量到的是这一块，别把它当成主导航的。）
- 侧栏可拖拽调宽；底部有「设置」按钮和网关状态一行（11.5px、`--muted`、高 26px）。

## 组件（实测尺寸）

| 组件 | 规格 |
|---|---|
| 列表容器 | 白底 · `1px --line` · 圆角 `12px` · **无阴影** |
| 行 | 高 `50px` · `padding 7px 12px 7px 14px` · `gap 12px` · 行间 `1px --line-2` |
| 通用行 `.row` | `min-height 40px` · `padding 5px 9px 5px 11px` · `gap 9px` |
| 主按钮 | 底 `--accent` · 白字 · `12px/500` · 高 `26px` · `padding 0 10px` · 圆角 `7px` |
| 次按钮 | 无底 · 字 `--ctl-fg` · `12px/400` · 高 `23px` · 圆角 `6px` |
| 输入框 | 白底 · `1px --line` · 圆角 `7px` · 高 `26px` · `padding 0 9px` · `12px` |
| 开关 | `32×19` · 圆角 `10px` · 开 = `--fg`，关 = `--line` |
| 分段控件 `.segs` | `padding 2px` · 圆角 `7px` · 底 `--pill` |
| 图标按钮 | `28×28` · 圆角 `6px` |
| 提示条 | 白底 · 内描边 `inset 0 0 0 1px --line` · 圆角 `10px` |
| 焦点环 | `2px --accent` |

圆角档位（按使用频率）：`6 / 7 / 8 / 5 / 4 / 10 / 12px`，胶囊 `999px`。

## 常用圆角速查

| 对象 | 圆角 |
|---|---|
| 导航选中块、图标按钮 | 6px |
| 按钮、输入框、分段控件 | 7px |
| 列表容器 | 12px |

## 与 tcn 不同的地方（保留 tcn 自己的）

- 品牌：若山标识（三角 + 圆点 + 环，`currentColor`）+ 名字 `tcn`。
- 内容：翻译网关的五个工作区（概览 / 插件 / 翻译 / 记录 / 设置），不是 magpie 的那些页面。
- 不抄 magpie 的文案、图标、logo。

## 许可

magpie 是 MIT（`yetone/magpie`）。这里的数值是从它的界面量出来的规格，不是复制它的源码；
tcn 的样式表按这份规格重写。在 `NOTICE` 里注明设计参照来自 magpie。
