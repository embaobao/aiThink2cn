/**
 * tcn · omp / pi 插件
 *
 * 在助手正文与思考块下方显示中文译文。纯显示:会话、/export、模型上下文都保持原文。
 * 译文来自共享内核(POST /translate、/translate/batch)。一份代码两个宿主,按宿主的能力分支:
 * - omp(有 registerAssistantTextRenderer):译文内联在每段正文 / 思考块下方,边流边译。
 * - pi(1.11+):每条助手消息结束后批量译,把译文做成一张卡挂在消息下面(pi.appendEntry,只进界面)。
 *   pi 的 Markdown transformer 按(文本,宽度)缓存渲染结果,流式结束后才回来的最后一段永远等不到重画,所以不走它。
 *
 * 安装(link 形态,改源码即生效):omp install packages/omp-bilingual  /  pi install ./packages/omp-bilingual
 * 配置:只认翻译网关 —— 环境变量 TCN_GATEWAY_URL(默认 http://127.0.0.1:18080;旧名 BSC_GATEWAY_URL 仍兼容);
 *       判定规则(段长 / 汉字 / 超时)启动时向网关 GET /config 取,本插件不再各自定义。
 *       omp 的正文渲染器开关是它自己的设置项 extensionRenderers.assistantText(Tools → Extensions)。
 * 日志:omp 走官方通道 pi.logger(落 ~/.omp/logs/);pi 没有这个通道,设了 TCN_DEBUG=1 才写到 stderr。
 */
import type { ExtensionAPI } from "@oh-my-pi/pi-coding-agent";

/** 网关地址:适配器唯一需要从外部知道的东西(TCN_GATEWAY_URL 优先;旧名 BSC_GATEWAY_URL / BSC_TRANSLATE_URL 仍兼容)。 */
const GATEWAY_URL = (process.env.TCN_GATEWAY_URL ?? process.env.BSC_GATEWAY_URL ?? process.env.BSC_TRANSLATE_URL?.replace(/\/translate\/?$/, "") ?? "http://127.0.0.1:18080").replace(/\/$/, "");
const TAIL_DEBOUNCE_MS = 1000; // 思考块没有「结束」信号:文本停稳这么久才译最后一段(omp 宿主特有)
/** 请求 ID:每段原文一个,内核日志、宿主日志、失败原因靠它对上。前缀 = 插件名,网关靠它归到 omp / pi 这条线路。 */
let seq = 0;
let host: "omp" | "pi" = "omp";
const rid = (kind: "text" | "think") => `${host}-${kind}-${++seq}`;

/** 来自网关 /config:翻译策略 + 显示效果。网关缺席时用这份保守默认值,插件照样能工作(内核侧的判定才是权威)。 */
type Policy = { minChars: number; minWords: number; hanRun: number; wordRun: number; requestTimeoutMs: number };
type Display = { mode: "bilingual" | "zh_only" | "off"; translateCode: boolean; translateThinking: boolean; style: "card" | "inline" | "compact"; maxChars: number };
const policy: Policy = { minChars: 6, minWords: 2, hanRun: 4, wordRun: 3, requestTimeoutMs: 8000 };
const display: Display = { mode: "bilingual", translateCode: false, translateThinking: true, style: "card", maxChars: 2000 };
const links = { enabled: true, providers: [] as string[] };
let configVersion: string | number | null = null; // 网关的配置版本号(ETag,内容哈希字符串):每次回合开始带它查一次,没变就是 304
let skip: (s: string) => boolean = () => false;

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
		if (configVersion !== null) headers["If-None-Match"] = `"${configVersion}"`;
		const r = await fetch(`${GATEWAY_URL}/config`, { headers, signal: AbortSignal.timeout(3000) });
		if (r.status === 304) return;
		if (!r.ok) throw new Error(`http ${r.status}`);
		const j = (await r.json()) as {
			version?: string | number;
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
		configVersion = j.version ?? configVersion;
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
/** pi 没有 pi.logger:设了 TCN_DEBUG=1 才把同样的事件写到 stderr(stderr 不进协议通道也不进界面)。 */
const stderrLog: ExtensionAPI["logger"] = {
	info: (msg: string, data?: object) => void console.error(JSON.stringify({ msg, ...data })),
	warn: (msg: string, data?: object) => void console.error(JSON.stringify({ level: "warn", msg, ...data })),
	error: (msg: string, data?: object) => void console.error(JSON.stringify({ level: "error", msg, ...data })),
};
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
// 每种跳转是一个 provider;网关配置的 links.providers 列出谁,谁就生效。新增一种 = 往 LINK_PROVIDERS 加一项。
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

/** pi 独有、omp 的类型里没有的几样。只声明用到的,够就好。 */
type PiApi = {
	on: (event: "message_end", handler: (event: { message?: AssistantLike }, ctx: { mode?: string }) => Promise<void>) => void;
	registerEntryRenderer: (customType: string, renderer: (entry: { data?: unknown }, options: unknown, theme: { fg: (color: string, text: string) => string }) => { render: (width: number) => string[] }) => void;
	appendEntry: (customType: string, data?: unknown) => void;
};
type AssistantLike = { role?: string; content?: Array<{ type?: string; text?: unknown; thinking?: unknown }> };
/** 译文卡里的一项:一段正文或一段思考的译文。 */
type CardItem = { kind: "text" | "think"; zh: string };
const CARD = "tcn-translation";

/** pi:每条助手消息结束后批量译,译文卡挂在消息下面(只进界面,不进模型上下文)。 */
function piCard(pi: ExtensionAPI): void {
	const p = pi as unknown as PiApi;
	p.registerEntryRenderer(CARD, (entry, _options, theme) => ({
		render: (width: number) =>
			((entry.data as { items?: CardItem[] } | undefined)?.items ?? []).flatMap((it) => {
				const mark = theme.fg("accent", it.kind === "think" ? "│ 译" : "▏ 译");
				// 先按显示宽度折行再加标记:标记里可能有序列码,不能让折行去数它
				const rows = wrap(it.zh.replace(/\n+/g, " "), Math.max(20, width - 5));
				return rows.map((row, i) => (i === 0 ? `${mark} ${row}` : `    ${row}`));
			}),
	}));
	// 处理器必须立刻返回:message_end 是在助手消息落盘之前派发的,在里面 await 翻译会让回答的落盘等上几秒,
	// 卡片还会排到回答前面(实测:条目的父节点成了用户消息)。翻译放到后台,做完再挂。
	p.on("message_end", (event, ctx) => void piTranslate(p, event, ctx));
}

/** pi:翻译一条已结束的助手消息,把译文卡挂在它下面。 */
async function piTranslate(p: PiApi, event: { message?: AssistantLike }, ctx: { mode?: string } | undefined): Promise<void> {
	{
		if (display.mode === "off") return;
		// 没有 TUI(print / json / rpc)就不挂卡;改不了原消息的显示,所以 pi 里只有双语这一种模式
		if (ctx?.mode && ctx.mode !== "tui") return;
		const msg = event.message;
		if (!msg || msg.role !== "assistant") return;
		const batch = `${host}-${++seq}`;
		const plan: Array<{ kind: "text" | "think"; text: string; rid: string }> = [];
		for (const block of msg.content ?? []) {
			const isThink = block.type === "thinking";
			if (block.type !== "text" && !isThink) continue;
			if (isThink && !display.translateThinking) continue;
			const src = String(isThink ? block.thinking : block.text ?? "");
			for (const para of splitParas(src)) {
				if ((para.code && !display.translateCode) || skip(para.text)) continue;
				plan.push({ kind: isThink ? "think" : "text", text: para.text, rid: `${batch}.${plan.length + 1}` });
			}
		}
		if (!plan.length) return;
		const started = Date.now();
		L.info(batch, "translate.batch", { items: plan.length, url: `${GATEWAY_URL}/translate/batch` });
		let items: Array<{ zh?: unknown }> = [];
		try {
			const r = await fetch(`${GATEWAY_URL}/translate/batch`, {
				method: "POST",
				headers: { "content-type": "application/json" },
				body: JSON.stringify({ texts: plan.map((x) => x.text), rids: plan.map((x) => x.rid) }),
				signal: AbortSignal.timeout(policy.requestTimeoutMs),
			});
			if (!r.ok) L.warn(batch, "translate.http_error", { status: r.status });
			items = r.ok ? ((await r.json()) as { items?: Array<{ zh?: unknown }> }).items ?? [] : [];
		} catch (e: unknown) {
			L.error(batch, "translate.failed", { ms: Date.now() - started, error: String(e instanceof Error ? e.message : e) });
			return;
		}
		const card: CardItem[] = [];
		plan.forEach((x, i) => {
			const zh = items[i]?.zh;
			if (typeof zh !== "string" || !zh) {
				L.warn(x.rid, "translate.empty", { kind: x.kind });
				return;
			}
			L.info(x.rid, "translate.ok", { kind: x.kind, ms: Date.now() - started });
			card.push({ kind: x.kind, zh: clip(linkify(zh).text) });
		});
		if (!card.length) return; // 一段都没译出来就不挂空卡
		p.appendEntry(CARD, { items: card });
		L.info(batch, "card.appended", { shown: card.length, of: plan.length, ms: Date.now() - started });
	}
}

export default function bscBilingual(pi: ExtensionAPI): void {
	// 宿主按能力认:有正文渲染器的是 omp,没有的是 pi
	host = typeof pi.registerAssistantTextRenderer === "function" ? "omp" : "pi";
	// omp 走官方日志通道;pi 没有就默认静默,TCN_DEBUG=1 才写 stderr
	log = pi.logger ?? (process.env.TCN_DEBUG ? stderrLog : undefined);
	if (host === "pi") {
		L.info("init", "loaded", { host, gateway: GATEWAY_URL });
		void refreshConfig("startup");
		pi.on("turn_start", () => void refreshConfig("turn_start"));
		piCard(pi);
		return;
	}
	// 正文渲染器默认关(Tools → Extensions → Extension Reply Renderers):用户没显式配过就在内存里打开,不落盘。
	// 这个模块是 omp 独有的,只能按需动态 import:pi 加载本插件时解析不到它。
	void (async () => {
		try {
			const { lookup } = await import("@oh-my-pi/pi-coding-agent/config/registry");
			const gate = lookup("extensionRenderers.assistantText");
			const gateWasConfigured = gate?.isConfigured(pi.pi.settings) ?? true;
			if (gate && !gateWasConfigured) gate.override(pi.pi.settings, true);
			L.info("init", "loaded", { gateway: GATEWAY_URL, textRenderer: gateWasConfigured ? "user-setting" : "auto-enabled", logFile: pi.logger.currentLogFile?.() });
		} catch (e) {
			L.warn("init", "renderer_gate_failed", { error: String(e instanceof Error ? e.message : e) });
		}
	})();
	void refreshConfig("startup"); // 不 await:配置没到之前用默认值,到了再换
	pi.on("session_start", (_event, handlerCtx) => {
		ctx = handlerCtx;
		L.info("session", "session_start", { model: handlerCtx.model ? `${handlerCtx.model.provider}/${handlerCtx.model.id}` : undefined });
	});
	// 每条回答开始前刷一次配置(带版本号,没变就是 304):改了网关配置,下一条回答就按新设置显示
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
