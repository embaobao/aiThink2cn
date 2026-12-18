#!/usr/bin/env python3
"""Bilingual-Sidecar · Codex `Stop` 钩子:整回合结束后,把最终回答译成中文,以 systemMessage 显示在 TUI 里。

TUI 把 systemMessage 渲染成 `↳ Hook · <文本>`,紧跟在回合最后一条助手消息之后。只进 UI / 事件流,
不进模型上下文。译文来自翻译网关(Bilingual-Sidecar 的 bsc-gateway):POST {gateway}/translate/batch。

契约(https://developers.openai.com/codex/hooks 的 Stop 一节):
- 输入:stdin 上的 JSON,含 last_assistant_message(string | null)、turn_id、session_id 等;
- 输出:退出 0 时 stdout 必须是 JSON(纯文本非法);只支持公共字段 continue / stopReason / systemMessage / suppressOutput;
- 绝不返回 decision: "block" —— 那会让 Codex 继续跑,并把 reason 当成新的用户提示(等于污染对话);
- 钩子是同步的:Codex 等它跑完。翻译慢会拖住回合收尾,所以总耗时上限 TOTAL_TIMEOUT_S,超时就不显示。

配置:只认网关 —— 环境变量 BSC_GATEWAY_URL(默认 http://127.0.0.1:18080);策略与显示配置每回合向网关 /config 取
(钩子每回合新起一个进程,所以改了 config.yaml 保存,下一回合就生效)。共用逻辑在同目录 _bsc_kit.py。
只用标准库。登记方式见同目录 README.md。
"""

from __future__ import annotations

import json
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))  # Codex 按脚本路径执行:同目录的 _bsc_kit 要能 import
import _bsc_kit as kit  # noqa: E402

TOTAL_TIMEOUT_S = float(os.environ.get("BSC_HOOK_TOTAL_TIMEOUT_S") or 9)  # 整个钩子的时间预算(要小于登记的 timeout);宿主特有
TAIL = "…"


def log(msg: str, **fields: object) -> None:
	"""诊断信息只进 stderr:stdout 是给 Codex 的 JSON 通道,不能混。stderr 非空会被 TUI 当成 hook 错误显示,
	所以默认静默;需要排查时设 BSC_HOOK_DEBUG=1。"""
	if os.environ.get("BSC_HOOK_DEBUG"):
		sys.stderr.write("bsc-codex " + msg + "".join(f" {k}={v}" for k, v in fields.items()) + "\n")


def emit(message: str | None) -> int:
	"""退出 0 + JSON。没有译文就输出空对象:表示成功且无事可报。"""
	out = {"systemMessage": message} if message else {}
	sys.stdout.write(json.dumps(out, ensure_ascii=False))
	return 0


def main() -> int:
	started = time.monotonic()
	cfg = kit.fetch_config(timeout_s=1.0)
	if cfg is None:
		log("config.load_failed", gateway=kit.gateway_url())
		cfg = {"policy": dict(kit.DEFAULT_POLICY), "display": dict(kit.DEFAULT_DISPLAY)}  # 网关不在:用默认值继续
	else:
		log("config.loaded", gateway=kit.gateway_url(), **cfg)
	policy, display = cfg["policy"], cfg["display"]

	try:
		payload = json.loads(sys.stdin.read() or "{}")
	except ValueError:
		payload = {}
	if not isinstance(payload, dict):
		payload = {}
	text = payload.get("last_assistant_message")
	# stop_hook_active:这一回合已被别的 Stop 钩子续跑过 —— 那还会再触发一次 Stop,现在不译,免得同一回合显示两次
	if payload.get("stop_hook_active") or not isinstance(text, str) or not text.strip():
		return emit(None)
	if display["mode"] == "off":
		return emit(None)

	turn = str(payload.get("turn_id") or "")[-8:]
	prefix = f"codex-{turn}." if turn else "codex-"
	paras = [p for p in kit.split_paras(text, keep_code=display["translate_code"]) if kit.wants(p, policy, display)]
	remaining = TOTAL_TIMEOUT_S - (time.monotonic() - started)
	if not paras or remaining <= 0.3:
		if paras:
			log("budget_exhausted", turn=turn)  # 时间不够就不翻:宁可少显示,也不拖住回合收尾
		return emit(None)
	zhs = kit.translate_batch(paras, [f"{prefix}{i + 1}" for i in range(len(paras))], min(policy["request_timeout_s"], remaining))
	if zhs is None:
		log("translate.failed", turn=turn, paras=len(paras))
		return emit(None)
	parts = [zh for zh in zhs if zh]
	if not parts:
		return emit(None)
	return emit(kit.clip("\n\n".join(parts), display["max_chars"], TAIL))


if __name__ == "__main__":
	try:
		sys.exit(main())
	except Exception as e:  # 钩子崩了不能拖住 Codex:静默成功退出
		log("crashed", error=repr(e)[:160])
		sys.exit(emit(None))
