/**
 * Bilingual-Sidecar · omp 插件
 *
 * 在助手正文与思考块下方显示中文译文。纯显示:会话、/export、模型上下文都保持原文
 * (omp 对这两个渲染器的契约)。译文来自共享内核:POST {translateUrl} {text} → {zh, cached}。
 *
 * 安装(标准插件,link 形态,改源码即生效):omp install packages/omp-bilingual
 * 配置:环境变量 BSC_TRANSLATE_URL(默认 http://127.0.0.1:18080/translate);
 *       正文渲染器开关是 omp 自己的设置项 extensionRenderers.assistantText(Tools → Extensions)。
 * 日志:走 omp 官方通道 pi.logger,消息统一带 "bsc." 前缀(落 ~/.omp/logs/omp.<日期>.<pid>.log)。
 */
import { lookup } from "@oh-my-pi/pi-coding-agent/config/registry";
import type { ExtensionAPI } from "@oh-my-pi/pi-coding-agent";

const TRANSLATE_URL = process.env.BSC_TRANSLATE_URL ?? "http://127.0.0.1:18080/translate";
const TAIL_DEBOUNCE_MS = 1000; // 思考块没有「结束」信号:文本停稳这么久才译最后一段
const REQUEST_TIMEOUT_MS = 8000;
/** 请求 ID:每段原文一个,内核日志、omp 日志、失败原因靠它对上(前缀区分正文/思考)。 */
let seq = 0;
const rid = (kind: "text" | "think") => `omp-${kind}-${++seq}`;

const HAN_RUN = /[\u4e00-\u9fff]{4,}/; // 已是中文的段落不送翻译
const WORDS = /[A-Za-z]{3,}/; // 没有英文单词的段落(代码、符号、数字)不送翻译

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
	if (HAN_RUN.test(src) || !WORDS.test(src)) return null;
	let job = jobs.get(src);
	if (!job) {
		const id = rid(kind);
		const started = Date.now();
		L.info(id, "translate.request", { kind, chars: src.length, url: TRANSLATE_URL });
		job = fetch(TRANSLATE_URL, {
			method: "POST",
			headers: { "content-type": "application/json" },
			body: JSON.stringify({ text: src, rid: id }), // rid 回传内核:内核日志与 omp 日志靠它对账
			signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS),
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

/** 引用块形式:> **[译]** 第一行,续行各加 > 。 */
function quote(zh: string): string {
	const lines = zh.trim().split("\n");
	return lines.map((line, i) => (i === 0 ? `> **[译]** ${line}` : `> ${line}`)).join("\n");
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
	L.info("init", "loaded", { translateUrl: TRANSLATE_URL, textRenderer: gateWasConfigured ? "user-setting" : "auto-enabled", logFile: pi.logger.currentLogFile?.() });

	pi.on("session_start", (_event, handlerCtx) => {
		ctx = handlerCtx;
		L.info("session", "session_start", { model: handlerCtx.model ? `${handlerCtx.model.provider}/${handlerCtx.model.id}` : undefined });
	});

	pi.registerAssistantTextRenderer(({ message, contentIndex, text, streaming }) => {
		const redraw = () => ctx?.ui.rerenderMessage(message.timestamp);
		const paras = splitParas(text);
		const last = paras.length - 1;
		return paras
			.map((p, i) => {
				if (p.code || (streaming && i === last)) return p.text; // 流式中的最后一段还不完整,等 streaming:false
				const zh = translation(p.text, redraw, "text");
				return zh === null ? p.text : `${p.text}\n\n${quote(zh)}`;
			})
			.join("\n\n");
	});

	// 思考块下方追加显示:返回 rows 对象,每次重画都会重新要行
	const latest = new Map<string, { text: string; requestRender: () => void }>();
	pi.registerAssistantThinkingRenderer(context => {
		const text: string = context.text ?? "";
		const requestRender: () => void = context.requestRender ?? (() => {});
		// 上下文只有 contentIndex / thinkingIndex / text / requestRender:同一下标的多条回复共用一个键
		const key = `${String(context.contentIndex ?? "")}:${String(context.thinkingIndex ?? "")}`;
		latest.set(key, { text, requestRender });

		const paras = splitParas(text);
		paras.slice(0, -1).forEach(p => !p.code && translation(p.text, requestRender, "think"));
		const tail = paras[paras.length - 1];
		if (tail && !tail.code) {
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
					const zh = p.code ? undefined : done.get(p.text);
					return zh ? wrap(`译 ${zh}`, width - 5).map(line => `  │ ${line}`) : [];
				}),
		};
	});
}
