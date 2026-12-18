/**
 * Bilingual-Sidecar · omp 扩展(可行性验证)
 *
 * 在助手正文与思考块下方显示中文译文。纯显示:会话、/export、模型上下文都保持原文
 * (omp 对这两个渲染器的契约)。译文来自共享内核:POST {BSC_TRANSLATE_URL} {text} → {zh, cached}。
 *
 * 启用:omp -e packages/omp-bilingual/index.ts,或 omp plugin link packages/omp-bilingual。
 */
import { lookup } from "@oh-my-pi/pi-coding-agent/config/registry";
import type { ExtensionAPI } from "@oh-my-pi/pi-coding-agent";

const TRANSLATE_URL = process.env.BSC_TRANSLATE_URL ?? "http://127.0.0.1:18080/translate";
const TAIL_DEBOUNCE_MS = 1000; // 思考块没有「结束」信号:文本停稳这么久才译最后一段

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

/** 需要翻译就发起,返回已译出的结果或 null;译出的那一刻调 onDone 触发重画。 */
function translation(src: string, onDone: () => void): string | null {
	const hit = done.get(src);
	if (hit !== undefined) return hit;
	if (HAN_RUN.test(src) || !WORDS.test(src)) return null;
	let job = jobs.get(src);
	if (!job) {
		job = fetch(TRANSLATE_URL, {
			method: "POST",
			headers: { "content-type": "application/json" },
			body: JSON.stringify({ text: src }),
			signal: AbortSignal.timeout(8000),
		})
			.then(r => (r.ok ? r.json() : null))
			.then((j: { zh?: unknown } | null) => (typeof j?.zh === "string" && j.zh ? j.zh : null))
			.catch(() => null)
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
	// 正文渲染器默认关(Tools → Extensions → Extension Reply Renderers):用户没显式配过就在内存里打开,不落盘
	const gate = lookup("extensionRenderers.assistantText");
	if (gate && !gate.isConfigured(pi.pi.settings)) gate.override(pi.pi.settings, true);

	pi.on("session_start", (_event, handlerCtx) => {
		ctx = handlerCtx;
	});

	pi.registerAssistantTextRenderer(({ message, contentIndex, text, streaming }) => {
		const redraw = () => ctx?.ui.rerenderMessage(message.timestamp);
		const paras = splitParas(text);
		const last = paras.length - 1;
		return paras
			.map((p, i) => {
				if (p.code || (streaming && i === last)) return p.text; // 流式中的最后一段还不完整,等 streaming:false
				const zh = translation(p.text, redraw);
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
		paras.slice(0, -1).forEach(p => !p.code && translation(p.text, requestRender));
		const tail = paras[paras.length - 1];
		if (tail && !tail.code) {
			// 尾段可能还在流:停稳 TAIL_DEBOUNCE_MS 且文本没变才译
			const expected = text;
			ctx?.setTimeout(() => {
				if (latest.get(key)?.text !== expected) return;
				translation(tail.text, requestRender);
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
