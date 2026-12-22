//! 配置注册表:每个配置项登记一份元数据,界面照着它自动渲染。
//!
//! 这是「配置注册 → 显示映射」的唯一来源。加一个配置项 = 在 [`entries`] 里加一行;
//! 界面、校验、下发打码都从这张表来,不用各改一遍。
//!
//! 守着它的测试(`tests/registry.rs`):
//! - 每个条目指向 `Config` 里真实存在的键(否则界面渲染出空的)
//! - `Config` 的每个叶子都有条目(否则用户在界面上看不到它)
//! - 顺序稳定、键唯一、每个条目有控件需要的全部信息

use serde::{Deserialize, Serialize};

/// 控件类型。界面按这个选 widget;校验按这个判合法性。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
// 相邻标签:{"kind":"choice","options":[…]}。带数据的变体用内部标签会和 serde_json 冲突。
#[serde(tag = "kind", content = "v", rename_all = "snake_case")]
pub enum Kind {
    Bool,
    Number {
        min: f64,
        max: f64,
        step: f64,
    },
    Choice(Vec<ChoiceOpt>),
    Text,
    /// 字符串列表。界面上是一个逗号分隔的输入框,整体编辑。
    List,
    /// 结构太复杂、很少改的项:界面只显示它、说明在哪改,不画控件。
    FileOnly,
}

/// 下拉选项。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChoiceOpt {
    pub value: String,
    pub label: String,
}

/// 一个配置项的元数据。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// 短名,人读:`policy.min_chars`。也是日志和 CLI 里的名字。
    pub key: String,
    /// JSON Pointer,指向 `Config` 序列化后的位置:`/policy/min_chars`。
    pub pointer: String,
    /// 分组 id:界面左侧导航的一项。
    pub group: &'static str,
    pub label: &'static str,
    /// 一句话说明。显示在控件旁边。
    pub help: &'static str,
    pub kind: Kind,
    /// 密钥类:界面用密码框,`/config` 下发时打码。
    #[serde(default)]
    pub secret: bool,
}

impl Entry {
    pub fn new(
        pointer: &str,
        group: &'static str,
        label: &'static str,
        help: &'static str,
        kind: Kind,
    ) -> Self {
        Self {
            key: pointer.trim_start_matches('/').replace('/', "."),
            pointer: pointer.to_owned(),
            group,
            label,
            help,
            kind,
            secret: false,
        }
    }
    pub fn secret(mut self) -> Self {
        self.secret = true;
        self
    }
}

/// 全部条目。**顺序就是界面顺序**:按组、再按 rank。同一组的条目必须连在一起。
pub fn entries() -> Vec<Entry> {
    use Kind::{Bool, Choice, FileOnly, List, Number, Text};
    let c = |v: &str, l: &str| ChoiceOpt {
        value: v.into(),
        label: l.into(),
    };
    vec![
        // ── 网关 ──────────────────────────────────────────────
        Entry::new(
            "/gateway/host",
            "gateway",
            "监听地址",
            "网关监听的网卡。127.0.0.1 只本机可访问。",
            Text,
        ),
        Entry::new(
            "/gateway/port",
            "gateway",
            "端口",
            "插件连网关用的端口。改了之后已装插件要重装。",
            Number {
                min: 1024.0,
                max: 65535.0,
                step: 1.0,
            },
        ),
        // ── 显示 ──────────────────────────────────────────────
        Entry::new(
            "/display/mode",
            "display",
            "显示模式",
            "原文和译文怎么摆:双语对照 / 只看译文 / 关闭。",
            Choice(vec![
                c("bilingual", "双语对照"),
                c("zh_only", "只看译文"),
                c("off", "关闭"),
            ]),
        ),
        Entry::new(
            "/display/style",
            "display",
            "译文样式",
            "译文块的排版。终端里 card 带左侧竖线,compact 单行最省空间。",
            Choice(vec![
                c("card", "卡片"),
                c("inline", "紧贴原文"),
                c("compact", "单行"),
            ]),
        ),
        Entry::new(
            "/display/translate_code",
            "display",
            "译代码块注释",
            "只译代码块里独立的注释行(# / // / --),代码行和行尾注释原样不动。没有注释的代码块不译。",
            Bool,
        ),
        Entry::new(
            "/display/translate_thinking",
            "display",
            "译思考过程",
            "模型的思考 / 推理内容也译。",
            Bool,
        ),
        Entry::new(
            "/display/max_chars",
            "display",
            "单条译文上限",
            "一条译文超过这个长度截断并加 …。",
            Number {
                min: 100.0,
                max: 100_000.0,
                step: 100.0,
            },
        ),
        Entry::new(
            "/display/dsh_form",
            "display",
            "dsh 译文形态",
            "只对 dsh 插件生效(它只能追加、不能内联):card = 回合尾部一块译文卡,button = 每条回复一个「译」按钮,both = 都要,off = 关闭。",
            Choice(vec![
                c("card", "卡片"),
                c("button", "按钮"),
                c("both", "都要"),
                c("off", "关闭"),
            ]),
        ),
        // ── 快速跳转 ──────────────────────────────────────────
        Entry::new(
            "/links/enabled",
            "links",
            "启用快速跳转",
            "译文卡片上的「跳回原文」等按钮。关掉后卡片只有译文。",
            Bool,
        ),
        Entry::new(
            "/links/providers",
            "links",
            "启用的跳转",
            "逗号分隔。内置:jump(跳回原文)、url、issue、path。装了新插件后把它的名字加进来。",
            List,
        ),
        // ── 页面注入 ──────────────────────────────────────────
        Entry::new(
            "/inject/poll_interval_s",
            "inject",
            "轮询间隔(秒)",
            "daemon 多久查一次 Orca / WorkBuddy 的调试端口。",
            Number {
                min: 0.1,
                max: 60.0,
                step: 0.5,
            },
        ),
        Entry::new(
            "/inject/hosts",
            "inject",
            "要注入的宿主",
            "每个宿主一项:name、cdp_url(调试端口)、url_match(认领哪些页面)。默认 Orca 和 WorkBuddy。很少改,直接编辑配置文件。",
            FileOnly,
        ),
        Entry::new(
            "/inject/log/dir",
            "inject",
            "daemon 日志目录",
            "daemon.log 写到这里。相对路径相对配置文件所在目录。",
            Text,
        ),
        Entry::new(
            "/inject/log/level",
            "inject",
            "daemon 日志级别",
            "页面注入守护进程写到 logs/daemon.log 的详细程度。",
            Choice(vec![
                ChoiceOpt {
                    value: "debug".into(),
                    label: "调试".into(),
                },
                ChoiceOpt {
                    value: "info".into(),
                    label: "常规".into(),
                },
                ChoiceOpt {
                    value: "warning".into(),
                    label: "只看警告以上".into(),
                },
                ChoiceOpt {
                    value: "error".into(),
                    label: "只看错误".into(),
                },
            ]),
        ),
        Entry::new(
            "/inject/log/max_bytes",
            "inject",
            "daemon 日志单文件上限",
            "超过这个大小轮转一份。",
            Number {
                min: 100_000.0,
                max: 50_000_000.0,
                step: 100_000.0,
            },
        ),
        Entry::new(
            "/inject/log/backup_count",
            "inject",
            "daemon 日志保留份数",
            "轮转后保留几份旧文件。",
            Number {
                min: 0.0,
                max: 100.0,
                step: 1.0,
            },
        ),
        // ── 策略 ──────────────────────────────────────────────
        Entry::new(
            "/policy/min_chars",
            "policy",
            "最短字符数",
            "短于此不译。只用来拦碎片(OK / 2 / -);列表项、引导句常只有一二十字符但都是正文,别调大。",
            Number {
                min: 1.0,
                max: 200.0,
                step: 1.0,
            },
        ),
        Entry::new(
            "/policy/min_words",
            "policy",
            "最少单词数",
            "至少有几个长单词才算一句英文。Done. / Looks good. 这种一两个词的短句靠它放行或拦下:想译就设 1。",
            Number {
                min: 1.0,
                max: 20.0,
                step: 1.0,
            },
        ),
        Entry::new(
            "/policy/han_run",
            "policy",
            "汉字判定",
            "连续几个汉字就算已是中文、不再译。",
            Number {
                min: 1.0,
                max: 20.0,
                step: 1.0,
            },
        ),
        Entry::new(
            "/policy/word_run",
            "policy",
            "长单词",
            "至少几个字母才算一个长单词(a / an / to / is 这类不算)。",
            Number {
                min: 1.0,
                max: 10.0,
                step: 1.0,
            },
        ),
        Entry::new(
            "/policy/max_chars",
            "policy",
            "单段上限",
            "一段原文超过这个长度拒绝翻译(413)。",
            Number {
                min: 200.0,
                max: 100_000.0,
                step: 100.0,
            },
        ),
        Entry::new(
            "/policy/request_timeout_s",
            "policy",
            "插件超时",
            "下发给插件的超时:插件调网关最多等多久。必须大于引擎链的总预算。",
            Number {
                min: 1.0,
                max: 120.0,
                step: 0.5,
            },
        ),
        Entry::new(
            "/policy/element_min_chars",
            "policy",
            "页面元素阈值",
            "仅 Orca / WorkBuddy 页面脚本:按 DOM 元素送译,按钮、标签也是短文本,所以比段落阈值高。",
            Number {
                min: 1.0,
                max: 200.0,
                step: 1.0,
            },
        ),
        // ── 调度 ──────────────────────────────────────────────
        Entry::new(
            "/scheduler/max_concurrency",
            "scheduler",
            "最大并发",
            "同时在途的翻译数。免登录通道别开太大,会被限流。",
            Number {
                min: 1.0,
                max: 64.0,
                step: 1.0,
            },
        ),
        Entry::new(
            "/scheduler/max_inflight_per_plugin",
            "scheduler",
            "单插件在途上限",
            "一个插件最多占几个在途,防止它吃光队列、别的插件没译文。",
            Number {
                min: 1.0,
                max: 32.0,
                step: 1.0,
            },
        ),
        Entry::new(
            "/scheduler/queue_max",
            "scheduler",
            "队列上限",
            "排队上限。超过就返回 429,插件放弃这一段。",
            Number {
                min: 0.0,
                max: 10_000.0,
                step: 16.0,
            },
        ),
        Entry::new(
            "/scheduler/debounce_ms",
            "scheduler",
            "服务端防抖",
            "流式文本稳定多少毫秒才真的发出去。插件自己做防抖的话可以设 0。",
            Number {
                min: 0.0,
                max: 5000.0,
                step: 50.0,
            },
        ),
        Entry::new(
            "/scheduler/single_flight",
            "scheduler",
            "在途去重",
            "相同原文的在途请求共享同一个结果,不重复打上游。",
            Bool,
        ),
        // ── 引擎 ──────────────────────────────────────────────
        Entry::new(
            "/translator/base_url",
            "translator",
            "自有模型地址",
            "OpenAI 兼容的翻译后端(oMLX / Qwen / 任意 chat/completions)。留空 = 不用模型,直接走免登录。",
            Text,
        ),
        Entry::new(
            "/translator/model",
            "translator",
            "模型名",
            "自有模型的模型名。",
            Text,
        ),
        Entry::new(
            "/translator/api_key",
            "translator",
            "自有模型密钥",
            "自有模型的 API key。只存在本机配置里。",
            Text,
        )
        .secret(),
        Entry::new(
            "/translator/timeout_s",
            "translator",
            "模型熔断",
            "模型档超过这么多秒就放弃、降级。",
            Number {
                min: 0.5,
                max: 120.0,
                step: 0.5,
            },
        ),
        Entry::new(
            "/translator/fallback/base_url",
            "translator",
            "回退模型地址",
            "自有模型失败后的第二个 OpenAI 兼容后端。留空 = 不用。",
            Text,
        ),
        Entry::new(
            "/translator/fallback/model",
            "translator",
            "回退模型名",
            "回退模型的模型名。",
            Text,
        ),
        Entry::new(
            "/translator/fallback/api_key",
            "translator",
            "回退模型密钥",
            "回退模型的 API key。",
            Text,
        )
        .secret(),
        Entry::new(
            "/translator/free",
            "translator",
            "免登录通道",
            "最后一档:微软 Edge / Google 的公共翻译。不需要任何配置。关了之后前两档都失败就没译文。",
            Bool,
        ),
        Entry::new(
            "/translator/free_timeout_s",
            "translator",
            "免登录熔断",
            "免登录通道单独计时(实测单通道 2–3 秒,换通道重试要留余量)。",
            Number {
                min: 1.0,
                max: 60.0,
                step: 0.5,
            },
        ),
        Entry::new(
            "/translator/cache_ttl_days",
            "translator",
            "缓存天数",
            "译文缓存保留多少天。过期后同一句会重新翻译。",
            Number {
                min: 1.0,
                max: 3650.0,
                step: 1.0,
            },
        ),
        Entry::new(
            "/translator/cache_path",
            "translator",
            "缓存库位置",
            "SQLite 文件。相对路径相对配置文件所在目录。",
            Text,
        ),
        // ── 记录 ──────────────────────────────────────────────
        Entry::new(
            "/records/dir",
            "records",
            "记录目录",
            "JSONL 记录和日志写的目录。",
            Text,
        ),
        Entry::new(
            "/records/level",
            "records",
            "记录级别",
            "debug 记每一档的尝试;info 只记结果;warning 以上只记问题。",
            Choice(vec![
                c("debug", "debug(最详细)"),
                c("info", "info(推荐)"),
                c("warning", "warning"),
                c("error", "error"),
            ]),
        ),
        Entry::new(
            "/records/max_bytes",
            "records",
            "单文件上限",
            "单个记录文件超过这个字节数就轮转。",
            Number {
                min: 100_000.0,
                max: 500_000_000.0,
                step: 1_000_000.0,
            },
        ),
        Entry::new(
            "/records/backup_count",
            "records",
            "保留份数",
            "轮转后保留几个旧文件。",
            Number {
                min: 0.0,
                max: 100.0,
                step: 1.0,
            },
        ),
    ]
}

/// 界面用哪个控件。前端只认这几个字符串。
pub fn control_for(e: &Entry) -> &'static str {
    match e.kind {
        Kind::Bool => "toggle",
        Kind::Number { .. } => "number",
        Kind::Choice(_) => "select",
        Kind::Text => "text",
        Kind::List => "list",
        Kind::FileOnly => "file-only",
    }
}

/// 分组的人话名字。左侧导航用。
pub fn group_label(group: &str) -> &'static str {
    match group {
        "gateway" => "网关",
        "display" => "显示",
        "links" => "快速跳转",
        "inject" => "页面注入",
        "policy" => "翻译策略",
        "scheduler" => "调度",
        "translator" => "翻译引擎",
        "records" => "记录",
        _ => "",
    }
}

/// 下发给界面 / 插件的注册表:条目 + 分组标签 + 每个条目的控件类型。
#[derive(Debug, Serialize)]
pub struct Registry {
    pub entries: Vec<EntryView>,
    pub groups: Vec<(&'static str, &'static str)>,
}

#[derive(Debug, Serialize)]
pub struct EntryView {
    #[serde(flatten)]
    pub entry: Entry,
    pub control: &'static str,
}

pub fn registry() -> Registry {
    let entries: Vec<EntryView> = entries()
        .into_iter()
        .map(|e| EntryView {
            control: control_for(&e),
            entry: e,
        })
        .collect();
    let mut groups: Vec<(&'static str, &'static str)> = Vec::new();
    for e in &entries {
        let g = (e.entry.group, group_label(e.entry.group));
        if groups.last() != Some(&g) {
            groups.push(g);
        }
    }
    Registry { entries, groups }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_is_derived_from_pointer() {
        let e = Entry::new("/policy/min_chars", "policy", "x", "y", Kind::Bool);
        assert_eq!(e.key, "policy.min_chars");
    }

    #[test]
    fn secret_is_opt_in() {
        assert!(!Entry::new("/a", "gateway", "x", "y", Kind::Bool).secret);
        assert!(
            Entry::new("/a", "gateway", "x", "y", Kind::Bool)
                .secret()
                .secret
        );
    }
}
