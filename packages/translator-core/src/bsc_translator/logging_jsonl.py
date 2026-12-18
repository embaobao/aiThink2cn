"""统一日志:所有 Python 组件一个格式、一个目录、一套轮转。

日志行是 JSON(与 omp 自己的日志同构),字段:ts / level / component / rid / msg + 事件自带字段。
- 文件:<log.dir>/<component>.log,按大小轮转(max_bytes × (backup_count + 1) 封)。
- 控制台:同一份内容的简短人读格式(stderr),供前台运行时看。
- rid:请求 ID。一次翻译从宿主(omp 扩展 / Orca 页面)到内核用同一个 rid 串起来,
  logs.sh errors 之类按它过滤就能看到一条请求的全链路。

用法:logging.jsonl.setup(cfg, config_path) 之后 logging.getLogger("bsc.<component>") 照常用。
"""
from __future__ import annotations

import json
import logging
import logging.handlers
import os
import sys
import time
from pathlib import Path
from typing import Any

LOG_DEFAULTS: dict[str, Any] = {
    "dir": "logs",  # 相对 config.yaml 所在目录
    "level": "info",  # debug / info / warning / error;同时作用于控制台与文件
    "max_bytes": 2_000_000,  # 单个文件上限,超过就轮转
    "backup_count": 5,  # 保留几个旧文件;超过就删(轮转即保留策略,不需要再按天清理)
    "console": True,  # 前台运行时往 stderr 打简短格式
}
_LEVELS = {"debug": logging.DEBUG, "info": logging.INFO, "warning": logging.WARNING, "warn": logging.WARNING, "error": logging.ERROR}


class _JsonFormatter(logging.Formatter):
	"""每条日志一行 JSON。record.__dict__ 里非 logging 自带的键都作为事件字段带出去。"""

	def format(self, record: logging.LogRecord) -> str:
		row: dict[str, Any] = {
			"ts": time.strftime("%Y-%m-%dT%H:%M:%S", time.localtime(record.created)) + f".{int(record.msecs):03d}",
			"level": record.levelname.lower(),
			"component": record.name.removeprefix("bsc.") or "root",
			"pid": os.getpid(),
			"msg": record.getMessage(),
		}
		if record.exc_info:
			row["exc"] = self.formatException(record.exc_info).splitlines()[-1]
		for key, value in record.__dict__.items():
			# logging 自己加的属性不是事件字段
			if key not in _RESERVED and value is not None:
				row[key] = value
		return json.dumps(row, ensure_ascii=False, default=str)


_RESERVED = frozenset(vars(logging.LogRecord("x", 0, "x", 0, "x", (), None)).keys()) | {"message", "asctime"}


class _ConsoleFormatter(logging.Formatter):
	"""控制台简短格式:时间 级别 [rid] 组件 消息。"""

	def format(self, record: logging.LogRecord) -> str:
		rid = getattr(record, "rid", None)
		return f"{time.strftime('%H:%M:%S', time.localtime(record.created))} {record.levelname:<7} {('[ ' + str(rid) + ' ]') if rid else ''}{record.name.removeprefix('bsc.')}: {record.getMessage()}"


def setup(cfg: dict[str, Any], config_path: os.PathLike[str] | str | None = None) -> Path:
	"""按配置装配根 logger bsc。返回日志目录。幂等:重复调用只换轮转参数,不叠加 handler。"""
	opts = {**LOG_DEFAULTS, **(cfg.get("log") or {})}
	base = Path(config_path).resolve().parent if config_path else Path.cwd()
	log_dir = Path(opts["dir"]).expanduser()
	if not log_dir.is_absolute():
		log_dir = base / log_dir
	log_dir.mkdir(parents=True, exist_ok=True)
	level = _LEVELS.get(str(opts["level"]).lower(), logging.INFO)

	root = logging.getLogger("bsc")
	root.setLevel(level)
	for handler in list(root.handlers):
		root.removeHandler(handler)
		handler.close()

	file_handler = logging.handlers.RotatingFileHandler(log_dir / "bsc.log", maxBytes=int(opts["max_bytes"]), backupCount=int(opts["backup_count"]), encoding="utf-8")
	file_handler.setFormatter(_JsonFormatter())
	root.addHandler(file_handler)
	if opts["console"]:
		console = logging.StreamHandler(sys.stderr)
		console.setFormatter(_ConsoleFormatter())
		root.addHandler(console)
	# uvicorn 的访问日志每条请求一行,噪音大且和我们的请求日志重复:收编到 bsc 之下按同一级别过滤
	for name in ("uvicorn", "uvicorn.error", "uvicorn.access"):
		other = logging.getLogger(name)
		other.handlers.clear()
		other.propagate = True
	logging.getLogger("uvicorn.access").setLevel(logging.WARNING)
	root.debug("logging.setup", extra={"rid": "init", "log_dir": str(log_dir), "level": opts["level"]})
	return log_dir


def open_sink(log_dir: os.PathLike[str] | str, name: str) -> logging.Handler:
	"""独立的非日志输出流(如旁路译文):按大小轮转的纯文本文件,不做 JSON 包装。"""
	path = Path(log_dir) / f"{name}.log"
	rotating = logging.handlers.RotatingFileHandler(path, maxBytes=LOG_DEFAULTS["max_bytes"], backupCount=LOG_DEFAULTS["backup_count"], encoding="utf-8")
	rotating.setFormatter(logging.Formatter("%(message)s"))
	return rotating


def get_logger(component: str) -> logging.Logger:
	return logging.getLogger(f"bsc.{component}")
