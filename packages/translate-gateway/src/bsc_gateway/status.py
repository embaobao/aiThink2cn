"""status.py — 各宿主适配器的安装状态(只读检测,不写任何用户目录)。

管理界面「装好了吗」一屏的数据来源。每个宿主一个检测:读它自己的登记文件,判断本项目是否已装。
检测失败一律当作「未知」而不是「未装」—— 读不到文件和没装是两回事。

加一个宿主:在 HOSTS 里加一项(name / label / kind / installed / hint)。
"""

from __future__ import annotations

import json
import os
import re
from pathlib import Path
from typing import Any

HOME = Path.home()

# 本项目在各宿主登记文件里的名字
PLUGIN_NAMES = {
    "omp": "omp-bilingual",
    "hermes": "hermes-bilingual",
    "claude": "bilingual-sidecar-claude",
    "dsh": "bsc-dsh-bilingual",
}


def _read(path: Path) -> str | None:
    try:
        return path.read_text(encoding="utf-8")
    except OSError:
        return None


def _json(path: Path) -> Any:
    txt = _read(path)
    if txt is None:
        return None
    try:
        return json.loads(txt)
    except ValueError:
        return None


def _omp() -> bool | None:
    data = _json(HOME / ".omp" / "plugins" / "omp-plugins.lock.json")
    if data is None:
        return None
    return PLUGIN_NAMES["omp"] in json.dumps(data)


def _hermes() -> bool | None:
    txt = _read(HOME / ".hermes" / "config.yaml")
    if txt is None:
        return None
    return bool(re.search(rf"^\s*-\s*{re.escape(PLUGIN_NAMES['hermes'])}\s*$", txt, re.M)) or bool(
        re.search(rf"{re.escape(PLUGIN_NAMES['hermes'])}\s*:\s*\{{\s*[}}\w]", txt)
    )


def _codex() -> bool | None:
    txt = _read(HOME / ".codex" / "hooks.json")
    if txt is None:
        return None
    return "codex-bilingual/stop_hook.py" in txt


def _claude() -> bool | None:
    data = _json(HOME / ".claude" / "plugins" / "installed_plugins.json")
    if data is None:
        return None
    return PLUGIN_NAMES["claude"] in json.dumps(data)


def _dsh() -> bool | None:
    root = HOME / ".dsh" / "profiles"
    if not root.is_dir():
        return None
    found = False
    seen = False
    for prof in root.iterdir():
        pkg = _json(prof / "package.json")
        if not isinstance(pkg, dict):
            continue
        seen = True
        deps = pkg.get("dependencies") or {}
        if any(PLUGIN_NAMES["dsh"] in str(k) or PLUGIN_NAMES["dsh"] in str(v) for k, v in deps.items()):
            found = True
    return found if (found or seen) else None


def _cdp(port: int) -> bool | None:
    """页面注入型宿主:调试端口开着 = 可用(没装不装的概念)。"""
    import socket

    try:
        with socket.create_connection(("127.0.0.1", port), timeout=0.4):
            return True
    except OSError:
        return False


# kind: install = 需要装插件;cdp = 需要应用带调试端口启动
HOSTS: list[dict[str, Any]] = [
    {"name": "omp", "label": "omp", "kind": "install", "installed": _omp, "hint": "omp install packages/omp-bilingual"},
    {"name": "hermes", "label": "Hermes", "kind": "install", "installed": _hermes, "hint": "见 packages/hermes-bilingual/README.md"},
    {"name": "codex", "label": "Codex", "kind": "install", "installed": _codex, "hint": "见 packages/codex-bilingual/README.md"},
    {"name": "claude", "label": "Claude Code", "kind": "install", "installed": _claude, "hint": "见 packages/claude-bilingual/README.md"},
    {"name": "dsh", "label": "DeepSeek Harness", "kind": "install", "installed": _dsh, "hint": "dsh plugin --profile <name> add packages/dsh-bilingual"},
    {"name": "orca", "label": "Orca", "kind": "cdp", "installed": lambda: _cdp(9222), "hint": 'open -a "Orca" --args --remote-debugging-port=9222'},
    {"name": "workbuddy", "label": "WorkBuddy", "kind": "cdp", "installed": lambda: _cdp(9333), "hint": "WORKBUDDY_REMOTE_DEBUGGING_PORT=9333 open -a WorkBuddy"},
]


def snapshot() -> list[dict[str, Any]]:
    """每个宿主一行:installed = True / False / None(未知:读不到登记文件,或该宿主没装在本机)。"""
    out = []
    for h in HOSTS:
        try:
            state = bool(h["installed"]())
        except Exception:  # 检测本身出错不能拖垮状态接口
            state = None
        out.append({"name": h["name"], "label": h["label"], "kind": h["kind"], "installed": state, "hint": h["hint"]})
    return out


def repo_root() -> Path:
    return Path(__file__).resolve().parents[3]


__all__ = ["snapshot", "repo_root", "HOSTS"]

if os.environ.get("BSC_STATUS_SELFTEST"):  # pragma: no cover - 手动自检
    for row in snapshot():
        print(f"{row['label']:<18} {row['kind']:<8} {'✓' if row['installed'] else ('?' if row['installed'] is None else '✗')}")
