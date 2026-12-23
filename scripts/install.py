#!/usr/bin/env python3
"""install.py — 把 tcn 的适配器装进各个助手。

    python3 scripts/install.py            # 列出全部宿主与将要做的事(dry-run)
    python3 scripts/install.py omp hermes # 只看这两个宿主将要做的事(dry-run)
    python3 scripts/install.py --yes all  # 真的装(全部)
    python3 scripts/install.py --yes omp  # 真的装(单个)
    python3 scripts/install.py --yes --uninstall omp hermes   # 卸载(同样默认 dry-run)

会写用户目录(~/.omp、~/.hermes、~/.codex、~/.claude、~/.dsh)—— 这是它的本职。所以:
  * 默认只打印计划,加 --yes 才动手;
  * 每个要改的已有文件先备份成 <文件>.bsc-bak;
  * 只增不改别人的东西(并进已有的 hooks.json / cordis.patch.yml,不覆盖);
  * 任何一步失败就停,并说明做到哪了。

复杂逻辑都在这个文件里(不在 shell 里嵌 Python —— start.sh 在 bash 3.2 下栽过)。
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path
from typing import Any, Callable

REPO = Path(__file__).resolve().parents[1]
HOME = Path.home()
DRY = "--yes" not in sys.argv
UNINSTALL = "--uninstall" in sys.argv


class Stop(Exception):
    """某一步失败:带一句给用户看的话。"""


def sh(cmd: list[str], **kw: Any) -> str:
    """跑一条命令,失败就停。输出原样带在错误里,方便用户自己判断。"""
    r = subprocess.run(cmd, capture_output=True, text=True, **kw)
    if r.returncode != 0:
        raise Stop(f"命令失败({' '.join(cmd[:3])}…):\n{(r.stderr or r.stdout).strip()[:400]}")
    return (r.stdout or "").strip()


def need(cmd: str) -> None:
    # dry-run 只打印计划,本机装没装这个助手不影响计划的内容:命令不在就说明一句,不算失败
    if DRY and not shutil.which(cmd):
        print(f"    (本机找不到 {cmd}:真装的时候这一步会停在这里)")
        return
    if not shutil.which(cmd):
        raise Stop(f"找不到命令 {cmd}:这个助手没装在本机,或者不在 PATH 里。")


def backup(path: Path) -> None:
    """改一个已有文件之前留一份带时间戳的备份(只备份一次,不覆盖更早的备份)。"""
    if path.exists():
        bak = path.with_name(path.name + ".bsc-bak")
        if not bak.exists():
            shutil.copy2(path, bak)
            print(f"    已备份 {path} → {bak.name}")


def plan(text: str) -> None:
    print(f"    · {text}")


def apply(text: str, fn: Callable[[], Any]) -> None:
    """dry-run 只打印;真做时先打印再执行。"""
    print(f"    · {text}")
    if DRY:
        return
    try:
        fn()
    except Stop:
        raise
    except Exception as e:  # 任何异常都转成一句话:用户不需要 traceback
        raise Stop(f"{text} 失败:{e}") from e


# ---------------- 各宿主 ----------------


def omp(uninstall: bool) -> None:
    need("omp")
    target = REPO / "packages" / "omp-bilingual"
    if uninstall:
        # omp 按链接进来的 package.json 的 name 登记(不是目录名),卸载要用同一个名字;
        # 顶层 `omp uninstall` 已经不是命令(19.8.11 起只认 `omp plugin uninstall <name>`)。
        name = json.loads((target / "package.json").read_text())["name"]
        apply(f"omp plugin uninstall {name}", lambda: sh(["omp", "plugin", "uninstall", name]))
        return
    apply(f"omp install {target.relative_to(REPO)}(link 形态:写 ~/.omp/plugins/,改源码即生效)", lambda: sh(["omp", "install", str(target)]))
    print("      之后直接运行 omp,不需要带参数。正文渲染器开关是 omp 的设置项 extensionRenderers.assistantText")


def pi(uninstall: bool) -> None:
    """pi 装的是同一份 omp-bilingual(pi-package 清单):回答后一张译文卡。登记在 ~/.pi/agent/settings.json 的 packages。"""
    need("pi")
    target = REPO / "packages" / "omp-bilingual"
    if uninstall:
        apply("pi remove omp-bilingual", lambda: sh(["pi", "remove", str(target)]))
        return
    apply(f"pi install {target.relative_to(REPO)}(登记到 ~/.pi/agent/settings.json 的 packages;本机路径,改源码即生效)", lambda: sh(["pi", "install", str(target)]))
    print("      之后直接运行 pi。译文是每条回答下面的一张卡(只进界面,不进模型上下文)。")


def hermes(uninstall: bool) -> None:
    need("hermes")
    src = REPO / "packages" / "hermes-bilingual"
    dst = HOME / ".hermes" / "plugins" / "hermes-bilingual"
    if uninstall:
        apply(f"hermes plugins disable hermes-bilingual", lambda: sh(["hermes", "plugins", "disable", "hermes-bilingual"]))
        apply(f"删除 {dst}", lambda: shutil.rmtree(dst) if dst.exists() else None)
        return
    apply(f"复制 {src.relative_to(REPO)}/ → {dst}", lambda: (shutil.rmtree(dst) if dst.exists() else None, shutil.copytree(src, dst, ignore=shutil.ignore_patterns("__pycache__"))))
    apply("hermes plugins enable hermes-bilingual(会在终端里请求授予 conversation.cards 能力 —— 需要你本人回答 y)", lambda: sh(["hermes", "plugins", "enable", "hermes-bilingual"], cwd=str(HOME)))


def _hook_commands(group: dict[str, Any]) -> list[str]:
    """一个 hooks.json 条目组里所有钩子的 command 原值。"""
    return [str(h.get("command") or "") for h in (group.get("hooks") or []) if isinstance(h, dict)]


def _merge_codex_hooks(existing: dict[str, Any], entry: dict[str, Any], remove: bool = False) -> dict[str, Any]:
    """把一项 Stop 钩子并进(或从)已有的 hooks.json:只增 / 只删这一项,别的不动。
    比对用解析后的 command 字段,不用 json.dumps 的字符串 —— 序列化会把引号转义,子串永远匹配不上。"""
    out = dict(existing or {})
    hooks = dict(out.get("hooks") or {})
    stop = list(hooks.get("Stop") or [])
    cmd = entry["hooks"][0]["command"]
    if remove:
        stop = [g for g in stop if cmd not in _hook_commands(g)]
    elif not any(cmd in _hook_commands(g) for g in stop):
        stop.append(entry)
    hooks["Stop"] = stop
    out["hooks"] = hooks
    return out


def codex(uninstall: bool) -> None:
    dst = HOME / ".codex" / "bsc-bilingual"
    reg = HOME / ".codex" / "hooks.json"
    cmd = f'python3 "{dst}/stop_hook.py"'
    entry = {"hooks": [{"type": "command", "command": cmd, "timeout": 12, "statusMessage": "翻译为中文"}]}
    if uninstall:
        if reg.exists():
            data = json.loads(reg.read_text(encoding="utf-8") or "{}")
            if not isinstance(data, dict):
                raise Stop(f"{reg} 的结构不是对象,不敢改。请手动删掉 hooks.Stop 里 command 含 bsc-bilingual 的那一项")
            before = len((data.get("hooks") or {}).get("Stop", []))
            merged = _merge_codex_hooks(data, entry, remove=True)
            if len(merged["hooks"]["Stop"]) != before:
                apply(f"从 {reg} 的 hooks.Stop 里删掉这一项(别的不动)", lambda: (backup(reg), reg.write_text(json.dumps(merged, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")))
        apply(f"删除 {dst}", lambda: shutil.rmtree(dst) if dst.exists() else None)
        return
    apply(f"复制 stop_hook.py + _bsc_kit.py → {dst}(两个文件都要:钩子 import 同目录的 _bsc_kit)", lambda: (dst.mkdir(parents=True, exist_ok=True), [(shutil.copy2(REPO / "packages" / "codex-bilingual" / f, dst / f)) for f in ("stop_hook.py", "_bsc_kit.py")]))

    def merge() -> None:
        data = json.loads(reg.read_text(encoding="utf-8")) if reg.exists() and reg.read_text(encoding="utf-8").strip() else {}
        if not isinstance(data, dict):
            raise Stop(f"{reg} 的结构不是对象,不敢改。请手动把下面这项并进去")
        backup(reg)
        reg.write_text(json.dumps(_merge_codex_hooks(data, entry), ensure_ascii=False, indent=2) + "\n", encoding="utf-8")

    apply(f"把 Stop 钩子并进 {reg}(只增不删;备份为 hooks.json.bsc-bak)", merge)
    print("      然后在 Codex 里运行 /hooks 信任这个钩子 —— 未信任的钩子不会运行,这一步只能你本人做")


def claude(uninstall: bool) -> None:
    need("claude")
    target = REPO / "packages" / "claude-bilingual"
    pid = "tcn@tcn"
    if uninstall:
        apply(f"claude plugin uninstall {pid}", lambda: sh(["claude", "plugin", "uninstall", pid]))
        apply("claude plugin marketplace remove tcn", lambda: sh(["claude", "plugin", "marketplace", "remove", "tcn"]))
        return
    apply(f"claude plugin marketplace add {target.relative_to(REPO)}(本地目录作为一个 marketplace)", lambda: sh(["claude", "plugin", "marketplace", "add", str(target)]))
    apply(f"claude plugin install {pid}", lambda: sh(["claude", "plugin", "install", pid]))


def dsh(uninstall: bool) -> None:
    need("dsh")
    target = REPO / "packages" / "dsh-bilingual"
    dsh_home = Path(os.environ.get("DSH_HOME") or (HOME / ".dsh"))  # 与 dsh 自己一致:先认 DSH_HOME
    profiles = sorted(p.name for p in (dsh_home / "profiles").iterdir() if p.is_dir()) if (dsh_home / "profiles").is_dir() else []
    if not profiles:
        # dry-run 只打印计划:还没有 profile 不影响「打算做什么」,说明一句、按默认名 web 往下打印
        if DRY:
            print(f"    (本机 {dsh_home}/profiles 下还没有 profile:真装之前先运行一次 dsh web 或 dsh tui,它会生成;下面按 profile web 计划)")
        else:
            raise Stop(f"{dsh_home}/profiles 下没有 profile。先用 dsh web 或 dsh tui 启动一次,它会生成 profile")
    name = os.environ.get("BSC_DSH_PROFILE") or ("web" if "web" in profiles or not profiles else profiles[0])
    patch = dsh_home / "profiles" / name / "cordis.patch.yml"
    insert = "- insert:\n    - id: bsc-bilingual\n      name: tcn-dsh-bilingual\n"
    if uninstall:
        apply(f"dsh plugin --profile {name} remove tcn-dsh-bilingual", lambda: sh(["dsh", "plugin", "--profile", name, "remove", "tcn-dsh-bilingual"]))
        if patch.exists() and "tcn-dsh-bilingual" in patch.read_text(encoding="utf-8"):

            def strip() -> None:
                backup(patch)
                lines = patch.read_text(encoding="utf-8").split("\n")
                out, skip = [], 0
                for i, l in enumerate(lines):
                    if skip:
                        skip -= 1
                        continue
                    if l.strip() == "- insert:" and i + 2 < len(lines) and "tcn-dsh-bilingual" in lines[i + 2]:
                        skip = 2
                        continue
                    out.append(l)
                patch.write_text("\n".join(out), encoding="utf-8")

            apply(f"从 {patch} 里删掉 bsc-bilingual 那条 insert", strip)
        return
    apply(f"dsh plugin --profile {name} add packages/dsh-bilingual(link 形态)", lambda: sh(["dsh", "plugin", "--profile", name, "add", str(target)]))

    def activate() -> None:
        txt = patch.read_text(encoding="utf-8") if patch.exists() else ""
        if "tcn-dsh-bilingual" in txt:
            print("      (已激活,不重复加)")
            return
        backup(patch)
        patch.write_text(txt.rstrip("\n") + "\n" + insert, encoding="utf-8")

    apply(f"把激活条目追加到 {patch}(备份为 .bsc-bak)", activate)
    print(f"      网关地址靠环境变量 BSC_GATEWAY_URL(默认 http://127.0.0.1:18080;浏览器里没有环境变量,由 dsh 进程带进页面)")
    print(f"      profile 不是 {name}?设 BSC_DSH_PROFILE=<name> 再跑一次。本机的 profile:{', '.join(profiles)}")


def cdp_host(label: str, launch: str) -> None:
    print(f"  {label}:不用装插件,带调试端口启动即可(译文自动注入页面):")
    print(f"      {launch}")


HOSTS: dict[str, Callable[..., Any]] = {"omp": omp, "pi": pi, "hermes": hermes, "codex": codex, "claude": claude, "dsh": dsh}
CDP_HOSTS = {"orca": ('open -a "Orca" --args --remote-debugging-port=9222',), "workbuddy": ("WORKBUDDY_REMOTE_DEBUGGING_PORT=9333 open -a WorkBuddy",)}


def main() -> int:
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    mode = "卸载" if UNINSTALL else ("安装计划(dry-run,加 --yes 才真的动手)" if DRY else "安装")
    print(f"tcn {mode}\n")
    if not args or "all" in args:
        args = list(HOSTS) + list(CDP_HOSTS)
    unknown = [a for a in args if a not in HOSTS and a not in CDP_HOSTS]
    if unknown:
        print(f"不认识的宿主:{', '.join(unknown)}。可选:{', '.join(list(HOSTS) + list(CDP_HOSTS))}")
        return 2
    done: list[str] = []
    failed: list[str] = []
    for name in args:
        print(f"[{name}]")
        try:
            if name in CDP_HOSTS:
                cdp_host(name, *CDP_HOSTS[name])
                print()
                continue
            HOSTS[name](UNINSTALL)
            done.append(name)
        except Stop as e:
            failed.append(name)
            print(f"\n  ✗ [{name}] 没装成:{e}\n")
            continue
        print()
    if failed:
        # 一个宿主装不上不该拖住别的:继续装剩下的,最后把没成的列清楚
        print(f"没{'卸' if UNINSTALL else '装'}成:{', '.join(failed)}" + (f";已处理:{', '.join(done)}" if done else ""))
        print("重跑这个脚本会跳过已完成的部分。")
        return 1
    if DRY:
        # dry-run 绝不能以「完成」收尾:用户会以为已经做了
        print("这是计划,还没动任何文件。确认后加 --yes:")
        print(f"  python3 scripts/install.py --yes {'--uninstall ' if UNINSTALL else ''}{' '.join(a for a in args if a in HOSTS)}")
    elif done:
        print(f"完成:{', '.join(done)}")
        if not UNINSTALL:
            print("网关要一直在跑(./start.sh);各助手从下一条回答起显示译文。")
    return 0


if __name__ == "__main__":
    sys.exit(main())
