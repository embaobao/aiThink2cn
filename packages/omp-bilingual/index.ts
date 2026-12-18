/**
 * Bilingual-Sidecar · omp 插件
 *
 * 在助手正文与思考块下方显示中文译文。纯显示:会话、/export、模型上下文都保持原文
 * (omp 对这两个渲染器的契约)。译文来自共享内核:POST {translateUrl} {text} → {zh, cached}。
 *
 * 安装(标准插件,link 形态,改源码即生效):omp install packages/omp-bilingual
 * 配置:只认翻译网关 —— 环境变量 BSC_GATEWAY_URL(默认 http://127.0.0.1:18080);
 *       判定规则(段长 / 汉字 / 超时)启动时向网关 GET /config 取,本插件不再各自定义。
 *       正文渲染器开关是 omp 自己的设置项 extensionRenderers.assistantText(Tools → Extensions)。
 * 日志:走 omp 官方通道 pi.logger,消息统一带 "bsc." 前缀(落 ~/.omp/logs/omp.<日期>.<pid>.log)。
 */
import { lookup } from "@oh-my-pi/pi-coding-agent/config/registry";
import type { ExtensionAPI } from "@oh-my-pi/pi-coding-agent";

/** 网关地址:适配器唯一需要从外部知道的东西(旧名 BSC_TRANSLATE_URL 仍兼容)。 */
const GATEWAY_URL = (process.env.BSC_GATEWAY_URL ?? process.env.BSC_TRANSLATE_URL?.replace(/\/translate\/?$/, "") ?? "http://127.0.0.1:18080").replace(/\/$/, "");
const TAIL_DEBOUNCE_MS = 1000; // 思考块没有「结束」信号:文本停稳这么久才译最后一段(omp 宿主特有)
/** 请求 ID:每段原文一个,内核日志、omp 日志、失败原因靠它对上(前缀区分正文/思考)。 */
let seq = 0;
const rid = (kind: "text" | "think") => `omp-${kind}-${++seq}`;

/** 来自网关 /config:翻译策略 + 显示效果。网关缺席时用这份保守默认值,插件照样能工作(内核侧的判定才是权威)。 */
type Policy = { minChars: number; minWords: number; hanRun: number; wordRun: number; requestTimeoutMs: number };
type Display = { mode: "bilingual" | "zh_only" | "off"; translateCode: boolean; translateThinking: boolean; style: "card" | "inline" | "compact"; maxChars: number };
const policy: Policy = { minChars: 6, minWords: 2, hanRun: 4, wordRun: 3, requestTimeoutMs: 8000 };
const display: Display = { mode: "bilingual", translateCode: false, translateThinking: true, style: "card", maxChars: 2000 };
const links = { enabled: true, providers: [] as string[] };
let configVersion = -1; // 网关的配置版本号(ETag):每次回合开始带它查一次,没变就是 304
let skip: (s: string) => boolean = () => false;
let rendered = 0; // 译文行号:给「译文 ↔ 原文互相跳转」用(见 anchors)
const anchors = new Map<string, { zh: string; n: number }>(); // 原文 → 译文与它的序号

/** 按策略重建预筛:与内核 should_translate 同一语义(内核才是权威;这里只是省掉必然被拒的往返)。 */
function applyPolicy(p: Policy): void {
	const han = new RegExp(`[\\u4e00-\\u9fff]{${p.hanRun},}`);
	const words = new RegExp(`[A-Za-z]{${p.wordRun},}`);
	skip = s => s.trim().length < p.minChars || han.test(s) || (s.match(new RegExp(words.source, "g")) || []).length < p.minWords;
}
applyPolicy(policy);

/** 向网关要配置:成功就换掉默认值;失败只记一条 warning,继续用默认值。带 If-None-Match,版本没变(304)就什么都不做。 */
async function refreshConfig(reason: string): Promise<void> {
	try {
		const headers: Record<string, string> = {};
		if (configVersion >= 0) headers["If-None-Match"] = `"${configVersion}"`;
		const r = await fetch(`${GATEWAY_URL}/config`, { headers, signal: AbortSignal.timeout(3000) });
		if (r.status === 304) return;
		if (!r.ok) throw new Error(`http ${r.status}`);
		const j = (await r.json()) as {
			version?: number;
			policy?: { min_chars?: unknown; min_words?: unknown; han_run?: unknown; word_run?: unknown; request_timeout_s?: unknown };
			display?: Record<string, unknown>;
			links?: { enabled?: unknown; providers?: unknown };
		};
		const num = (v: unknown, d: number) => (typeof v === "number" && v > 0 ? v : d);
		Object.assign(policy, {
			minChars: num(j.policy?.min_chars, policy.minChars),
			minWords: num(j.policy?.min_words, policy.minWords),
			hanRun: num(j.policy?.han_run, policy.hanRun),
			wordRun: num(j.policy?.word_run, policy.wordRun),
			requestTimeoutMs: num(j.policy?.request_timeout_s, policy.requestTimeoutMs / 1000) * 1000,
		});
		applyPolicy(policy);
		const d = j.display || {};
		const mode = d.mode, style = d.style;
		if (mode === "bilingual" || mode === "zh_only" || mode === "off") display.mode = mode;
		if (style === "card" || style === "inline" || style === "compact") display.style = style;
		display.translateCode = d.translate_code === true;
		display.translateThinking = d.translate_thinking !== false;
		display.maxChars = num(d.max_chars, display.maxChars);
		links.enabled = j.links?.enabled !== false;
		links.providers = Array.isArray(j.links?.providers) ? j.links.providers.filter((p): p is string => typeof p === "string") : [];
		configVersion = typeof j.version === "number" ? j.version : configVersion;
		L.info("init", "config.loaded", { gateway: GATEWAY_URL, reason, version: configVersion, ...policy, ...display, links });
	} catch (e) {
		L.warn("init", "config.load_failed", { gateway: GATEWAY_URL, reason, error: String(e instanceof Error ? e.message : e), fallback: { ...policy, ...display } });
	}
}

type Para = { text: string; code: boolean };

/** 切段:代码围栏整体一段且不译;其余按空行切。 */
function splitParas(text: string): Para[] {
	const paras: Para[] = [];
	let buf: string[] = [];
	let fence = false;
	const flush = () => {
		if (buf.length) paras.push({ text: buf.join("\n"), code: fence });
		buf = [];
	};
	for (const line of text.split("\n")) {
		if (!fence && /^(```|~~~)/.test(line)) {
			flush();
			fence = true;
			buf.push(line);
		} else if (fence) {
			buf.push(line);
			if (/^(```|~~~)/.test(line)) {
				flush();
				fence = false;
			}
		} else if (line.trim() === "") {
			flush();
		} else {
			buf.push(line);
		}
	}
	flush();
	return paras;
}

/** 译文缓存:done = 已译出;jobs = 在途。失败(null)留在 jobs 里,本次会话不重试。 */
const done = new Map<string, string>();
const jobs = new Map<string, Promise<string | null>>();
let ctx: { ui: { rerenderMessage: (timestamp: unknown) => void }; setTimeout: (fn: () => void, ms: number) => unknown } | null = null;
let log: ExtensionAPI["logger"] | undefined; // session_start 之前就能用:扩展加载时就赋值
/** 带上下文的日志:统一前缀 bsc.,请求 ID 放进结构化字段,便于在 omp 日志里过滤。 */
const L = {
	info: (id: string, msg: string, data?: object) => log?.info(`bsc.${msg}`, { rid: id, ...data }),
	warn: (id: string, msg: string, data?: object) => log?.warn(`bsc.${msg}`, { rid: id, ...data }),
	error: (id: string, msg: string, data?: object) => log?.error(`bsc.${msg}`, { rid: id, ...data }),
};

/** 需要翻译就发起,返回已译出的结果或 null;译出的那一刻调 onDone 触发重画。 */
function translation(src: string, onDone: () => void, kind: "text" | "think" = "text"): string | null {
	const hit = done.get(src);
	if (hit !== undefined) return hit;
	if (skip(src)) return null;
	let job = jobs.get(src);
	if (!job) {
		const id = rid(kind);
		const started = Date.now();
		L.info(id, "translate.request", { kind, chars: src.length, url: `${GATEWAY_URL}/translate` });
		job = fetch(`${GATEWAY_URL}/translate`, {
			method: "POST",
			headers: { "content-type": "application/json" },
			body: JSON.stringify({ text: src, rid: id }), // rid 回传内核:内核日志与 omp 日志靠它对账
			signal: AbortSignal.timeout(policy.requestTimeoutMs),
		})
			.then(r => {
				if (!r.ok) L.warn(id, "translate.http_error", { status: r.status });
				return r.ok ? r.json() : null;
			})
			.then((j: { zh?: unknown; cached?: unknown } | null) => {
				const zh = typeof j?.zh === "string" && j.zh ? j.zh : null;
				zh === null ? L.warn(id, "translate.empty", { ms: Date.now() - started }) : L.info(id, "translate.ok", { ms: Date.now() - started, cached: j?.cached === true });
				return zh;
			})
			.catch((e: unknown) => {
				L.error(id, "translate.failed", { ms: Date.now() - started, error: String(e instanceof Error ? e.message : e) });
				return null;
			})
			.then(zh => {
				if (zh !== null) done.set(src, zh);
				return zh;
			});
		jobs.set(src, job);
		job.then(zh => zh !== null && onDone());
	}
	return null;
}

/** 显示效果:按 display.style 把译文排版(card / inline / compact)。 */
function layout(zh: string): string {
	const body = zh.trim();
	if (display.style === "compact") return `译 ${body.replace(/\n+/g, " ")}`;
	if (display.style === "inline") return body;
	return body
		.split("\n")
		.map((line, i) => (i === 0 ? `> **[译]** ${line}` : `> ${line}`))
		.join("\n");
}

/** 单条译文上限(display.max_chars):超出截断并加 …,免得一条超长译文把整屏占满。 */
function clip(zh: string): string {
	const max = display.maxChars;
	return zh.length > max ? `${zh.slice(0, max - 1)}…` : zh;
}

// ---- 快速跳转(可插拔):把译文里可跳转的东西包成 markdown 链接 —— omp 渲染 markdown,原生 OSC 8 序列会被剥掉(实测)。 ----
// 每种跳转是一个 provider;config.yaml 的 links.providers 列出谁,谁就生效。新增一种 = 往 LINK_PROVIDERS 加一项。
// 文件路径不用管:omp 原生就把 路径:行号 识别成可跳转(实测 🟦 标记),译文里保留原样即可。
const REPO_URL = (process.env.BSC_REPO_URL ?? "").replace(/\/$/, ""); // 形如 https://github.com/me/repo;issue / PR 跳转要用
type LinkProvider = { name: string; test: (s: string) => boolean; apply: (s: string) => string };
const LINK_PROVIDERS: LinkProvider[] = [
	{
		name: "url",
		test: s => /https?:\/\/[^\s<>()\]]+/.test(s),
		apply: s => s.replace(/https?:\/\/[^\s<>()\]]+/g, (m) => (/^\[.*\]\(.*\)$/.test(m) || s.includes(`](${m})`) ? m : `[${m}](${m})`)),
	},
	{
		name: "issue",
		test: s => !!REPO_URL && /(^|[\s(])#\d{1,6}(?![\w])/.test(s),
		apply: s => s.replace(/(^|[\s(])#(\d{1,6})(?![\w])/g, (_m, pre: string, n: string) => `${pre}[#${n}](${REPO_URL}/issues/${n})`),
	},
	{
		name: "path",
		// omp 原生就把 路径:行号 识别成可跳转,所以默认不动它;只有给了 BSC_EDITOR_URL(vscode://file/<绝对路径前缀>)
		// 才包成显式链接,让它跳进编辑器而不是 omp 的默认打开方式
		test: s => !!process.env.BSC_EDITOR_URL && /(?:^|[\s(])(?:\.\/)?[\w.-]+(?:\/[\w.-]+)+\.\w{1,8}(?::\d+)?(?![\w/])/.test(s),
		apply: s => s.replace(/(?:^|[\s(])((?:\.\/)?[\w.-]+(?:\/[\w.-]+)+\.\w{1,8})(?::(\d+))?(?![\w/])/g, (m, file: string, line?: string) => {
			const shown = `${file.replace(/^\.\//, "")}${line ? `:${line}` : ""}`;
			const lead = m.match(/^[^\w.[]/)?.[0] ?? "";
			return m.includes("](") ? m : `${lead}[${shown}](${process.env.BSC_EDITOR_URL}${shown})`;
		}),
	},
];
/** 启用的 provider 依次套用;返回处理后的文本和启用的 provider 名(写进日志,便于排查「为什么没变成链接」)。 */
function linkify(text: string): { text: string; used: string[] } {
	const used: string[] = [];
	let out = text;
	if (!links.enabled) return { text: out, used };
	for (const p of LINK_PROVIDERS) {
		if (!links.providers.includes(p.name) || !p.test(out)) continue;
		out = p.apply(out);
		used.push(p.name);
	}
	return { text: out, used };
}

// 终端里占 2 列的码位区间:谚文、CJK 部首~汉字、谚文音节、CJK 兼容、全角标点与全角 ASCII(Bun 不支持 East_Asian_Width 属性)
const WIDE_RANGES: [number, number][] = [[0x1100, 0x115f], [0x2e80, 0xa4cf], [0xac00, 0xd7a3], [0xf900, 0xfaff], [0xfe30, 0xfe4f], [0xff00, 0xff60], [0xffe0, 0xffe6], [0x20000, 0x3fffd]];

/** 按终端显示宽度折行:宽字符算 2 列。 */
function wrap(line: string, width: number): string[] {
	const rows: string[] = [];
	let row = "";
	let used = 0;
	for (const ch of line) {
		const cp = ch.codePointAt(0)!;
		const w = WIDE_RANGES.some(([lo, hi]) => cp >= lo && cp <= hi) ? 2 : 1;
		if (used + w > width) {
			rows.push(row);
			row = "";
			used = 0;
		}
		row += ch;
		used += w;
	}
	rows.push(row);
	return rows;
}

export default function bscBilingual(pi: ExtensionAPI): void {
	log = pi.logger;
	// 正文渲染器默认关(Tools → Extensions → Extension Reply Renderers):用户没显式配过就在内存里打开,不落盘
	const gate = lookup("extensionRenderers.assistantText");
	const gateWasConfigured = gate?.isConfigured(pi.pi.settings) ?? true;
	if (gate && !gateWasConfigured) gate.override(pi.pi.settings, true);
	L.info("init", "loaded", { gateway: GATEWAY_URL, textRenderer: gateWasConfigured ? "user-setting" : "auto-enabled", logFile: pi.logger.currentLogFile?.() });
	void refreshConfig("startup"); // 不 await:配置没到之前用默认值,到了再换

	pi.on("session_start", (_event, handlerCtx) => {
		ctx = handlerCtx;
		L.info("session", "session_start", { model: handlerCtx.model ? `${handlerCtx.model.provider}/${handlerCtx.model.id}` : undefined });
	});
	// 每条回答开始前刷一次配置(带版本号,没变就是 304):改了 config.yaml 保存,下一条回答就按新设置显示
	pi.on("turn_start", () => void refreshConfig("turn_start"));

	pi.registerAssistantTextRenderer(({ message, contentIndex, text, streaming }) => {
		if (display.mode === "off") return text;
		const redraw = () => ctx?.ui.rerenderMessage(message.timestamp);
		const paras = splitParas(text);
		if (!streaming) L.info("display", "render.final", { paras: paras.length, chars: text.length, tail: paras.at(-1)?.text.slice(0, 40) });
		const last = paras.length - 1;
		const translateCode = display.translateCode;
		return paras
			.map((p, i) => {
				if ((p.code && !translateCode) || (streaming && i === last)) return p.text; // 流式中的最后一段还不完整,等 streaming:false
				const zh = translation(p.text, redraw, "text");
				if (zh === null) return p.text;
				const linked = linkify(zh);
				if (linked.used.length) L.info("display", "links.applied", { providers: linked.used });
				const shown = clip(linked.text);
				// zh_only:只显示译文(译文没出来之前先显示原文,免得流式过程中整段空白)
				// 代码块:译文里代码与原文逐字相同,只有注释变了 —— 不重复贴第二份,直接显示译文版(译文出来前显示原文)
				if (p.code) return shown;
				return display.mode === "zh_only" ? layout(shown) : `${p.text}\n\n${layout(shown)}`;
			})
			.join("\n\n");
	});

	// 思考块下方追加显示:返回 rows 对象,每次重画都会重新要行
	const latest = new Map<string, { text: string; requestRender: () => void }>();
	pi.registerAssistantThinkingRenderer(context => {
		const text: string = context.text ?? "";
		const requestRender: () => void = context.requestRender ?? (() => {});
		if (display.mode === "off") return { render: () => [] }; // off:思考也不译(之前漏了这里,正文停了思考还在译)
		if (!display.translateThinking) return { render: () => [] };
		// 上下文只有 contentIndex / thinkingIndex / text / requestRender:同一下标的多条回复共用一个键
		const key = `${String(context.contentIndex ?? "")}:${String(context.thinkingIndex ?? "")}`;
		latest.set(key, { text, requestRender });

		const paras = splitParas(text);
		paras.slice(0, -1).forEach(p => (!p.code || display.translateCode) && translation(p.text, requestRender, "think"));
		const tail = paras[paras.length - 1];
		if (tail && (!tail.code || display.translateCode)) {
			// 尾段可能还在流:停稳 TAIL_DEBOUNCE_MS 且文本没变才译
			const expected = text;
			ctx?.setTimeout(() => {
				if (latest.get(key)?.text !== expected) return;
				translation(tail.text, requestRender, "think");
			}, TAIL_DEBOUNCE_MS);
		}

		return {
			render: (width: number) =>
				paras.flatMap(p => {
					const zh = (p.code && !display.translateCode) ? undefined : done.get(p.text);
					return zh ? wrap(`译 ${clip(linkify(zh).text)}`, width - 5).map(line => `  │ ${line}`) : [];
				}),
		};
	});
}
