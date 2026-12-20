#!/usr/bin/env python3
"""Bilingual-Sidecar · Claude Code `Stop` 钩子:回答结束后,把最终回答译成中文,打印到 stdout 显示在这轮回复之后。

Claude Code 把 Stop 钩子(退出 0)的 stdout 当纯文本显示在 transcript 里,紧跟该轮回复之后;只进界面,不进模型上下文。
译文来自翻译网关(Bilingual-Sidecar 的 bsc-gateway):POST {gateway}/translate/batch。

契约(https://code.claude.com/docs/en/hooks 的 Stop 一节):
- 输入:stdin 上的 JSON,含 last_assistant_message(本轮最终回复正文)、session_id、transcript_path、stop_hook_active 等;
- 输出:退出 0 + stdout 纯文本(每段译文一块,空行分隔)。宿主只看首尾字符判断 stdout 是不是 JSON —— 以 { 开头、以 } 结尾的
  会被当成钩子的控制输出解析(解析失败会在界面报 hook failed,解析成功则字段生效),所以译文以 { 开头时前面垫一行标签;
- 绝不输出 systemMessage(会进模型上下文 = 污染)、不 exit 2(stderr 会喂给模型)、不返回 decision: "block"(会让模型继续跑);
- stop_hook_active 为真:这一轮是被上一个 Stop 钩子续跑出来的,还会再触发 Stop —— 直接退出,不输出,避免循环;
- 钩子是同步的:Claude Code 等它跑完。翻译慢会拖住回合收尾,所以总耗时上限 TOTAL_TIMEOUT_S,超时就不显示。

配置:只认网关 —— 环境变量 BSC_GATEWAY_URL(默认 http://127.0.0.1:18080);策略与显示配置每回合向网关 /config 取
(钩子每回合新起一个进程,所以改了 config.yaml 保存,下一回合就生效)。共用逻辑在同目录 _bsc_kit.py。
只用标准库。安装方式见同目录 README.md。
"""

from __future__ import annotations

import json
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))  # 宿主按脚本路径执行:同目录的 _bsc_kit 要能 import
import _bsc_kit as kit  # noqa: E402

TOTAL_TIMEOUT_S = 8  # 整个钩子的时间预算(秒),可用 BSC_HOOK_TOTAL_TIMEOUT_S 改;要小于 hooks.json 里登记的 timeout(宿主计时还含解释器启动)
TAIL = "…"
LABEL = "译文:"  # 仅当译文以 { 开头时垫在最前面(见模块说明)


def log(msg: str, **fields: object) -> None:
	"""诊断信息只进 stderr:stdout 是给用户看的译文,不能混。退出 0 时 stderr 不进模型,但默认仍静默;排查时设 BSC_HOOK_DEBUG=1。"""
	if os.environ.get("BSC_HOOK_DEBUG"):
		sys.stderr.write("bsc-claude " + msg + "".join(f" {k}={v}" for k, v in fields.items()) + "\n")


def emit(text: str | None) -> int:
	"""退出 0。有译文才写 stdout;直接写 UTF-8 字节,不受宿主给的 locale / Windows 管道代码页影响。"""
	if text:
		sys.stdout.buffer.write((text + "\n").encode("utf-8"))
	return 0


def main() -> int:
	started = time.monotonic()
	try:
		budget = float(os.environ.get("BSC_HOOK_TOTAL_TIMEOUT_S") or TOTAL_TIMEOUT_S)
	except ValueError:  # 环境变量写错不该让译文消失:按默认预算继续
		budget = TOTAL_TIMEOUT_S

	try:
		payload = json.loads(sys.stdin.buffer.read() or b"{}")  # 读字节:一律按 UTF-8 解析,不受 locale 影响
	except ValueError:
		payload = {}
	if not isinstance(payload, dict):
		payload = {}
	text = payload.get("last_assistant_message")
	# 先看有没有活可干,再碰网关:没有要译的正文时连 /config 都不请求
	if payload.get("stop_hook_active") or not isinstance(text, str) or not text.strip():
		return emit(None)

	cfg = kit.fetch_config(timeout_s=1.0)
	if cfg is None:
		log("config.load_failed", gateway=kit.gateway_url())
		cfg = {"policy": dict(kit.DEFAULT_POLICY), "display": dict(kit.DEFAULT_DISPLAY)}  # 网关不在:用默认值继续
	else:
		log("config.loaded", gateway=kit.gateway_url(), **cfg)
	policy, display = cfg["policy"], cfg["display"]
	if display["mode"] == "off":
		return emit(None)

	sid = str(payload.get("session_id") or "")[-8:]
	prefix = f"claude-{sid}." if sid else "claude-"
	paras = [p for p in kit.split_paras(text, keep_code=display["translate_code"]) if kit.wants(p, policy, display)]
	remaining = budget - (time.monotonic() - started)
	if not paras or remaining <= 0.3:
		if paras:
			log("budget_exhausted", session=sid)  # 时间不够就不翻:宁可少显示,也不拖住回合收尾
		return emit(None)
	zhs = kit.translate_batch(paras, [f"{prefix}{i + 1}" for i in range(len(paras))], min(policy["request_timeout_s"], remaining))
	if zhs is None:
		log("translate.failed", session=sid, paras=len(paras))
		return emit(None)
	parts = [zh for zh in zhs if zh]
	if not parts:
		return emit(None)
	out = kit.clip("\n\n".join(parts), display["max_chars"], TAIL)
	if out.lstrip().startswith("{"):  # 译文本身长得像 JSON 对象:宿主会把它当控制输出解析,垫一行标签让它落回纯文本
		out = LABEL + "\n\n" + out
	return emit(out)


if __name__ == "__main__":
	try:
		sys.exit(main())
	except Exception as e:  # 钩子崩了不能拖住 Claude Code:静默成功退出
		log("crashed", error=repr(e)[:160])
		sys.exit(emit(None))
