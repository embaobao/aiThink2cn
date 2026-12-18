"""logs.sh 的实现:读各组件的同构 JSON 日志,按人读格式输出。

各组件写的都是 JSON 行:ts / level / component / rid / msg + 事件字段。omp 自己的日志字段名略有不同
(timestamp / message,无 component),这里统一归一化,所以一份代码能读所有来源。

用法:python scripts/logs.py <tail|errors|omp|rid|files> [N] [--follow] [RID]
"""

import glob
import json
import os
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
LOGDIR = Path(os.environ.get("BSC_LOG_DIR") or ROOT / "logs")
OMP_LOGS = Path(os.environ.get("BSC_OMP_LOG_DIR") or Path.home() / ".omp" / "logs")
SKIP = {"ts", "timestamp", "level", "component", "msg", "message", "rid", "pid", "sessionId", "processId", "threadId"}


def gateway_from_config() -> str:
	"""从 config.yaml 的 gateway 段取网关地址(BSC_CONFIG 可覆盖配置路径)。"""
	import yaml

	cfg_path = Path(os.environ.get("BSC_CONFIG") or ROOT / "config.yaml")
	try:
		gw = (yaml.safe_load(cfg_path.read_text(encoding="utf-8")) or {}).get("gateway") or {}
	except OSError:
		gw = {}
	host = gw.get("host") or "127.0.0.1"
	if host in ("0.0.0.0", "::"):
		host = "127.0.0.1"
	return f"http://{host}:{gw.get('port') or 18080}"


def local_files() -> list[Path]:
	return sorted(p for p in LOGDIR.glob("*.log") if p.is_file())


def omp_files() -> list[Path]:
	return sorted(OMP_LOGS.glob("omp.*.log"), key=lambda p: p.stat().st_mtime if p.exists() else 0)


def rows(paths: list[Path], omp_only_bsc: bool = False):
	"""逐行产出归一化后的日志行;不是 JSON 的原样跳过。"""
	for p in paths:
		try:
			handle = p.open(encoding="utf-8", errors="replace")
		except OSError:
			continue
		with handle:
			for line in handle:
				line = line.strip()
				if not line.startswith("{"):
					continue
				try:
					r = json.loads(line)
				except ValueError:
					continue
				if not isinstance(r, dict):
					continue
				if omp_only_bsc and not str(r.get("message", "")).startswith("bsc."):
					continue
				yield {
					"ts": str(r.get("ts") or r.get("timestamp") or ""),
					"level": str(r.get("level", "")).lower(),
					"component": r.get("component") or ("omp" if "message" in r else "?"),
					"msg": str(r.get("msg") or r.get("message") or ""),
					"rid": r.get("rid") or "",
					"extra": " ".join(f"{k}={v}" for k, v in r.items() if k not in SKIP and not isinstance(v, (dict, list))),
				}


def human(r: dict) -> str:
	rid = f" [{r['rid']}]" if r["rid"] else ""
	return f"{r['ts'][11:19] if len(r['ts']) >= 19 else r['ts']:<8} {r['level'].upper():<7}{rid} {str(r['component']):<10} {r['msg']}  {r['extra']}"[:400].rstrip()


def is_error(r: dict) -> bool:
	return r["level"] in ("warning", "warn", "error")


def main(argv: list[str]) -> int:
	cmd = argv[1] if len(argv) > 1 else "tail"
	n = 40
	follow = "--follow" in argv or "-f" in argv
	positional = [a for a in argv[2:] if a not in ("--follow", "-f")]
	if positional and positional[0].isdigit():
		n = int(positional.pop(0))

	if cmd == "files":
		for p in local_files():
			print(f"{p.stat().st_size:>9}  {p}")
		for p in omp_files()[-1:]:
			print(f"{p.stat().st_size:>9}  {p}  (omp 自己的日志;扩展的 bsc.* 行在这里)")
		return 0

	if cmd == "omp":
		files = omp_files()[-1:]
		out = [human(r) for r in rows(files, omp_only_bsc=True)]
		print("\n".join(out[-n:]) if out else f"no bsc.* rows in {files[0] if files else OMP_LOGS}")
		return 0

	if cmd == "search":
		# 快速检索:问网关 /search(译文缓存里存着原文 ↔ 译文),打印对照
		q = " ".join(positional).strip()
		if not q:
			print("usage: ./logs.sh search <关键词> [-n 条数]", file=sys.stderr)
			return 2
		import urllib.parse
		import urllib.request

		gw = (os.environ.get("BSC_GATEWAY_URL") or gateway_from_config()).rstrip("/")
		try:
			with urllib.request.urlopen(f"{gw}/search?q={urllib.parse.quote(q)}&n={n}", timeout=3) as resp:
				data = json.loads(resp.read().decode("utf-8"))
		except OSError as e:
			print(f"网关不可达({gw}):{e}。先运行 ./start.sh", file=sys.stderr)
			return 1
		print(f"「{data['query']}」:{data['total']} 条(最近的在前)")
		for i, it in enumerate(data["items"], 1):
			age = f"{it['age_s']}s 前" if it["age_s"] < 120 else f"{it['age_s'] // 60}m 前"
			print(f"\n[{i}] {age}")
			print(f"  原文  {it['src'].strip()[:160]}")
			print(f"  译文  {it['zh'].strip()[:160]}")
		return 0 if data["items"] else 1

	if cmd == "rid":
		target = positional[0] if positional else ""
		if not target:
			print("usage: ./logs.sh rid <请求ID>", file=sys.stderr)
			return 2
		found = [r for r in rows(local_files() + omp_files()) if r["rid"] == target]
		for r in sorted(found, key=lambda r: r["ts"]):
			print(human(r))
		return 0 if found else 1

	all_rows = list(rows(local_files()))
	if cmd == "errors":
		all_rows = [r for r in all_rows if is_error(r)]
	out = [human(r) for r in sorted(all_rows, key=lambda r: r["ts"])]
	print("\n".join(out[-n:]))
	if follow:  # 简版跟随:每秒重读(日志量很小,不值得上 watchdog)
		size = sum(p.stat().st_size for p in local_files() if p.exists())
		while True:
			time.sleep(1)
			now = sum(p.stat().st_size for p in local_files() if p.exists())
			if now != size:
				size = now
				new = [human(r) for r in rows(local_files()) if is_error(r) == (cmd == "errors")]
				print("\n".join(new[-3:]))
	return 0


if __name__ == "__main__":
	try:
		sys.exit(main(sys.argv))
	except KeyboardInterrupt:
		sys.exit(130)
