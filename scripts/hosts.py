#!/usr/bin/env python3
"""列出页面注入型宿主的 CDP 端点:每行 "<name>\\t<cdp_url>"。给 start.sh 用(它不自己解析 YAML:
shell 里嵌 Python 的引号在 bash 3.2 下反复出问题)。

清单来自 config.yaml 的 inject.hosts;没配时回退到旧的单目标键 orca.cdp_url(与 daemon 同一规则)。
用法:python scripts/hosts.py      (配置路径取环境变量 BSC_CONFIG,默认 <repo>/config.yaml)
"""
from __future__ import annotations

import os
from pathlib import Path

import yaml


def main() -> int:
	cfg_path = Path(os.environ.get("BSC_CONFIG") or Path(__file__).resolve().parents[1] / "config.yaml")
	cfg = yaml.safe_load(cfg_path.read_text(encoding="utf-8")) or {}
	hosts = (cfg.get("inject") or {}).get("hosts") or []
	if not hosts and (cfg.get("orca") or {}).get("cdp_url"):
		hosts = [{"name": "orca", "cdp_url": cfg["orca"]["cdp_url"]}]
	for h in hosts:
		if isinstance(h, dict) and h.get("name") and h.get("cdp_url"):
			print(f"{h['name']}\t{h['cdp_url']}")
	return 0


if __name__ == "__main__":
	raise SystemExit(main())
