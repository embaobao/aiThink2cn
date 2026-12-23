#!/usr/bin/env python3
"""tcn-app.py — 检查 tcn.app(macOS 菜单栏应用)的壳:构建 → 拉起 → 子进程归属 → 退出清理 → 端口被占时的表现。

    python3 checks/tcn-app.py                                  # 构建(含 cargo)→ 检查
    python3 checks/tcn-app.py --skip-build                     # 用已有的 target/release/tcn-gateway,只重打 .app
    python3 checks/tcn-app.py --out .work/tcn-app/out --home .work/tcn-app/home

隔离:配置写在 <home>/config.json5(网关 :18095,缓存 / 记录都落在这个 home 下),daemon 只轮询一个没人监听的端口 19227;
Orca(9222)/ WorkBuddy(9333)的真实调试端口上有监听就拒绝运行(同 checks/orca-mockcdp.js)。
每条断言一个函数,打印 [PASS] / [FAIL],最后一行 `N/N passed`,有失败退出码非零。只在 macOS 上跑。
"""

from __future__ import annotations

import json
import os
import platform
import plistlib
import shutil
import signal
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Callable

REPO = Path(__file__).resolve().parents[1]
WORK = REPO / ".work" / "tcn-app"
PORT = 18095
HEALTH = f"http://127.0.0.1:{PORT}/healthz"
# app 没有配置文件可读时用的默认端口(全新安装的第一次启动)
DEFAULT_PORT = 18080
DEFAULT_HEALTH = f"http://127.0.0.1:{DEFAULT_PORT}/healthz"
REAL_CDP_PORTS = (9222, 9333)
RESULTS: list[bool] = []


def arg_value(flag: str) -> str | None:
    args = sys.argv[1:]
    return args[args.index(flag) + 1] if flag in args and args.index(flag) + 1 < len(args) else None


def sh(cmd: list[str], **kw) -> subprocess.CompletedProcess:
    return subprocess.run(cmd, capture_output=True, text=True, **kw)


def listening(port: int) -> list[int]:
    """在 port 上监听的 pid(lsof 没输出就是空)。"""
    r = sh(["lsof", "-nP", f"-iTCP:{port}", "-sTCP:LISTEN", "-t"])
    return [int(p) for p in r.stdout.split() if p.isdigit()]


def healthy() -> bool:
    return healthy_at(HEALTH)


def healthy_at(url: str) -> bool:
    try:
        with urllib.request.urlopen(url, timeout=1) as resp:
            return resp.status == 200
    except (urllib.error.URLError, OSError, ValueError):
        return False


def alive(pid: int) -> bool:
    """进程还在不在:僵尸(ps 的 STAT 以 Z 开头)算不在。"""
    r = sh(["ps", "-o", "stat=", "-p", str(pid)])
    stat = r.stdout.strip()
    return bool(stat) and not stat.startswith("Z")


def children(pid: int, needle: str) -> list[int]:
    """pid 的子进程里命令行含 needle 的(pid 列表)。"""
    out = sh(["ps", "-axo", "pid=,ppid=,command="]).stdout
    found = []
    for line in out.splitlines():
        parts = line.strip().split(None, 2)
        if len(parts) == 3 and parts[1] == str(pid) and needle in parts[2]:
            found.append(int(parts[0]))
    return found


def wait_until(pred: Callable[[], bool], timeout: float, interval: float = 0.2) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if pred():
            return True
        time.sleep(interval)
    return pred()


def check(desc: str, fn: Callable[[], object]) -> None:
    """跑一条断言:返回 None / True / 空串算通过,否则返回值就是失败原因;抛异常也算失败。"""
    try:
        why = fn()
        ok = why is None or why is True or why == ""
    except Exception as e:   # noqa: BLE001 — 断言里的任何异常都是这条断言失败
        ok, why = False, f"{type(e).__name__}: {e}"
    RESULTS.append(ok)
    print(f"[{'PASS' if ok else 'FAIL'}] {desc}" + ("" if ok or why is True else f"  ← {why}"))


def stop(proc: subprocess.Popen | None, timeout: float = 10.0) -> None:
    """SIGTERM → 等退出 → SIGKILL 兜底。"""
    if proc is None or proc.poll() is not None:
        return
    proc.send_signal(signal.SIGTERM)
    try:
        proc.wait(timeout=timeout)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait()


class Run:
    """一次检查的全部状态:产物目录、隔离 home、我们拉起的进程。"""

    def __init__(self) -> None:
        self.out = Path(arg_value("--out") or WORK / "out")
        if not self.out.is_absolute():
            self.out = REPO / self.out
        self.home = Path(arg_value("--home") or WORK / "home")
        if not self.home.is_absolute():
            self.home = REPO / self.home
        self.config = self.home / "config.json5"
        self.app_path = self.out / "tcn.app"
        self.app: subprocess.Popen | None = None
        self.standalone: subprocess.Popen | None = None
        self.gw_pids: list[int] = []
        self.daemon_pids: list[int] = []

    # ---- 构建 ----

    def build(self) -> None:
        shutil.rmtree(self.home / "logs", ignore_errors=True)   # 证据只留本轮的;轮内两次拉起靠偏移量区分
        cmd = [sys.executable, "scripts/build_app.py", "--out", str(self.out), "--no-dmg"]
        if "--skip-build" in sys.argv and (REPO / "target/release/tcn-gateway").is_file():
            cmd.append("--skip-build")
        r = subprocess.run(cmd, cwd=REPO)
        if r.returncode != 0:
            raise SystemExit("[FAIL] 构建 tcn.app 失败(见上面的输出)")

    # ---- 断言 ----

    def bundle(self) -> object:
        info_plist = self.app_path / "Contents/Info.plist"
        r = sh(["plutil", "-lint", str(info_plist)])
        if r.returncode != 0:
            return f"plutil -lint:{r.stdout.strip()}{r.stderr.strip()}"
        info = plistlib.loads(info_plist.read_bytes())
        if info.get("LSUIElement") is not True:
            return f"LSUIElement = {info.get('LSUIElement')!r}"
        for rel in ("Contents/MacOS/tcn-gateway", "Contents/Resources/orca-injector/daemon.js"):
            if not (self.app_path / rel).is_file():
                return f"缺 {rel}"

    def write_config(self) -> None:
        self.config.parent.mkdir(parents=True, exist_ok=True)
        text = (
            "{\n"
            '  gateway: { host: "127.0.0.1", port: %d },\n'
            '  translator: { cache_path: %s },\n'
            '  records: { dir: %s },\n'
            '  inject: { hosts: [ { name: "check", cdp_url: "http://127.0.0.1:19227", url_match: "." } ] },\n'
            "}\n"
        ) % (PORT, json.dumps(str(self.home / "data/translate-cache.db")), json.dumps(str(self.home / "records")))
        self.config.write_text(text, encoding="utf-8")

    def launch_app(self) -> int:
        """直接执行包内二进制(与 Finder 拉起的区别只是 ppid);返回 app.log 的一个偏移,之后的断言只读这之后新增的。

        偏移要在拉起**之前**取:app 一启动就写 app.start,后取的话它可能已经落在偏移之前,断言就永远等不到它。
        还要落在最后一个换行之后(一个完整行的边界)——上一个 app 退出时 app.log 可能正写到半行,
        那半行于是被算进「本次新增」;它只是多读一行别人的日志,不会漏掉新 app 自己的行。
        """
        app_log = self.home / "logs/app.log"
        offset = 0
        if app_log.exists():
            with open(app_log, "rb") as f:
                size = f.seek(0, 2)
                back = min(size, 4096)
                f.seek(size - back)
                tail = f.read()
            last_nl = tail.rfind(b"\n")
            offset = (size - back) + last_nl + 1 if last_nl >= 0 else 0
        fh = open(self.home / "app-stdout.log", "ab")
        try:
            self.app = subprocess.Popen(
                [str(self.app_path / "Contents/MacOS/tcn")],
                cwd=REPO, env={**os.environ, "TCN_CONFIG": str(self.config)}, stdout=fh, stderr=fh,
            )
        finally:
            fh.close()
        return offset

    def app_log_since(self, offset: int) -> str:
        p = self.home / "logs/app.log"
        # offset 是字节偏移(launch_app 用 seek 取的),所以要按字节切、再解码。
        # read_text() 之后再切是按字符数:ui.dom 那行里有中文,两者会错位,切进去的位置就不对了。
        return p.read_bytes()[offset:].decode("utf-8", errors="replace") if p.exists() else ""

    def launch(self) -> object:
        self.write_config()
        if listening(PORT):
            return f"端口 {PORT} 已被 pid {listening(PORT)} 占用(上一轮没清干净?)"
        self.log_offset = self.launch_app()
        if not wait_until(healthy, 30):
            tail = self.app_log_since(self.log_offset).strip().replace("\n", " | ")
            return f"30 s 内 {HEALTH} 没应答;app.log:{tail or '(空)'}"

    def child_processes(self) -> object:
        assert self.app is not None
        self.gw_pids = children(self.app.pid, "tcn-gateway")
        if not self.gw_pids:
            return f"app({self.app.pid}) 名下没有 tcn-gateway 子进程"
        self.daemon_pids = children(self.app.pid, "daemon.js")
        if not self.daemon_pids:
            return f"app({self.app.pid}) 名下没有跑 daemon.js 的 node 子进程;daemon.out.log:{(self.home / 'logs/daemon.out.log').read_text(errors='replace')[-300:] if (self.home / 'logs/daemon.out.log').exists() else '(无)'}"
        if not all("node" in sh(["ps", "-o", "command=", "-p", str(pid)]).stdout for pid in self.daemon_pids):
            return "daemon.js 的子进程不是 node"

    def ui_renders(self) -> object:
        """界面真的画出来了。app 在页面加载完后把 DOM 的状态记成一行 ui.dom;白屏时要么没有这行,要么 views 是 0。"""
        if not wait_until(lambda: "ui.dom " in self.app_log_since(self.log_offset) or "ui.failed" in self.app_log_since(self.log_offset), 20):
            return f"20 s 内 app.log 没有 ui.dom / ui.failed:{self.app_log_since(self.log_offset)[-300:]!r}"
        tail = self.app_log_since(self.log_offset)
        failed = [l for l in tail.splitlines() if "ui.failed" in l]
        if failed:
            return f"界面加载失败:{failed[-1]}"
        line = next(l for l in reversed(tail.splitlines()) if "ui.dom " in l)
        try:
            dom = json.loads(line.split("ui.dom ", 1)[1])
        except ValueError:
            return f"ui.dom 不是 JSON:{line!r}"
        text = dom.get("text") or ""
        if dom.get("views", 0) < 2 or not all(word in text for word in ("概览", "设置")):
            return f"页面没画出来(白屏):{dom}"
        return None

    def app_bridge(self) -> object:
        """设置页的「开机启动」靠两个文件和 app 说话(http.rs 的 app_patch):状态是登录项的真实状态,改了要等 app 在心跳里应用。

        会真的把 dist/tcn.app 登进 / 移出登录项,再改回原样 —— 系统要求用户批准的机器上会失败,那正是要知道的。
        """
        base = HEALTH.rsplit("/", 1)[0]
        def app_status() -> dict:
            with urllib.request.urlopen(f"{base}/status", timeout=3) as r:
                return json.loads(r.read()).get("app") or {}
        def patch(want: bool) -> int:
            req = urllib.request.Request(f"{base}/app", method="PATCH", data=json.dumps({"launchAtLogin": want}).encode(), headers={"content-type": "application/json"})
            try:
                with urllib.request.urlopen(req, timeout=5) as r:
                    return r.status
            except urllib.error.HTTPError as e:
                return e.code
        app = app_status()
        if app.get("managed") is not True:
            return f"/status 的 app 不是受管:{app}"
        on_disk = json.loads(self.home.joinpath("app.json").read_text())
        if on_disk.get("gatewayPid") not in self.gw_pids:
            return f"app.json 的 gatewayPid 不是 app 带的那个网关:{on_disk} vs {self.gw_pids}"
        if not isinstance(on_disk.get("launchAtLogin"), bool):
            return f"app.json 的 launchAtLogin 不是布尔:{on_disk}"
        was = bool(on_disk["launchAtLogin"])
        if app.get("launchAtLogin") is not was:
            return f"/status 的 launchAtLogin 和 app.json 不一致:{app} vs {on_disk}"
        code = patch(not was)
        if code != 202:
            return f"PATCH /app 应 202,得到 {code}"
        if not wait_until(lambda: app_status().get("launchAtLogin") is (not was), 12):
            return f"12 s 内登录项没变成 {not was}:{app_status()};app.log:{self.app_log_since(self.log_offset)[-300:]!r}"
        if self.home.joinpath("app.request").exists():
            return "app 应用完没有清掉 app.request"
        if patch(was) != 202 or not wait_until(lambda: app_status().get("launchAtLogin") is was, 12):
            return f"改回 {was} 没成功:{app_status()}"
        return None

    def quit_app(self) -> object:
        assert self.app is not None
        self.app.send_signal(signal.SIGTERM)
        pids = self.gw_pids + self.daemon_pids
        if not wait_until(lambda: self.app.poll() is not None, 10):
            return "10 s 内 app 没退出"
        if not wait_until(lambda: not any(alive(p) for p in pids), 10):
            return f"10 s 内子进程还在:{[p for p in pids if alive(p)]}"
        if healthy():
            return "app 退出后 /healthz 仍应答"

    def port_taken(self) -> object:
        # 单起一个网关占住端口,再拉 app:它自己的网关起不来(端口被占)就退出,app 本身要活着,状态是「由别处启动」
        self.standalone = subprocess.Popen(
            [str(REPO / "target/release/tcn-gateway")], cwd=self.home,
            env={**os.environ, "TCN_CONFIG": str(self.config)},
            stdout=open(self.home / "standalone.log", "ab"), stderr=subprocess.STDOUT,
        )
        if not wait_until(healthy, 15):
            return "单起的网关 15 s 内没就绪"
        offset = self.launch_app()
        if not wait_until(lambda: "app.start" in self.app_log_since(offset), 10):
            return f"10 s 内 app.log 没有 app.start:{self.app_log_since(offset)[-300:]!r}"
        assert self.app is not None
        if self.app.poll() is not None:
            return f"app 自己退出了(code {self.app.returncode})"
        owners = listening(PORT)
        if owners != [self.standalone.pid]:
            return f"端口归属变了:lsof 说 {owners},单起的网关是 {self.standalone.pid}"
        # 「5 s 后」是断言的终点:期间每 0.5 s 看一眼,app 名下不能有活着的网关
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            time.sleep(0.5)
            if children(self.app.pid, "tcn-gateway"):
                return "app 名下 5 s 内仍有 tcn-gateway 子进程活着"
        if self.app.poll() is not None:
            return "5 s 后 app 不在了"
        if listening(PORT) != [self.standalone.pid]:
            return "5 s 后端口不再属于单起的网关"
        tail = self.app_log_since(offset)
        if "gateway.exit code=" not in tail:
            return f"app.log 没记下自己网关的退出:{tail[-300:]!r}"

    def fresh_home_seeds_config(self) -> object:
        """全新安装:数据目录里没有 config.json5。app 要自己生成,否则设置页「改了即保存」一律 400。

        没有配置文件就没有端口可读,app 只能用默认的 18080 —— 所以这条要求 18080 空着;
        被占(开发机上常是装好的 tcn.app)就明确跳过,不当失败。
        """
        # 上一条(端口被占)结束时 app 是故意活着的:单实例,不先关掉新的会 app.duplicate
        stop(self.app)
        stop(self.standalone)
        if self.config.exists():
            self.config.unlink()
        if listening(18080):
            RESULTS.append(True)
            print(f"  [SKIP] 全新安装自动生成配置(18080 被 pid {listening(18080)} 占着:装好的 tcn.app 在跑?)")
            return None
        offset = self.launch_app()
        if not wait_until(lambda: healthy_at(DEFAULT_HEALTH), 30):
            return f"30 s 内 {DEFAULT_HEALTH} 没应答;app.log:{self.app_log_since(offset)[-300:]!r}"
        if not self.config.is_file():
            return f"配置文件没生成:{self.config};app.log:{self.app_log_since(offset)[-300:]!r}"
        text = self.config.read_text(encoding="utf-8")
        if "//" not in text or text.count("\n") < 50:
            return "生成的配置不是带注释的多行文件(--write-defaults 的形态)"
        # 设置页「改了即保存」走的就是这条:之前文件不存在时它一律 400
        req = urllib.request.Request(
            f"http://127.0.0.1:{DEFAULT_PORT}/config", method="PATCH",
            data=json.dumps({"set": {"policy.min_words": 5}}).encode(),
            headers={"content-type": "application/json"},
        )
        try:
            with urllib.request.urlopen(req, timeout=5) as r:
                body = json.loads(r.read())
        except urllib.error.HTTPError as e:
            return f"PATCH /config 失败 HTTP {e.code}:{e.read()[:200]!r}"
        if body.get("config", {}).get("policy", {}).get("min_words") != 5:
            return f"PATCH 返回的值不对:{body.get('config', {}).get('policy')!r}"
        if "min_words: 5," not in self.config.read_text(encoding="utf-8"):
            return "PATCH 没有写回配置文件"
        assert self.app is not None
        self.app.send_signal(signal.SIGTERM)
        if not wait_until(lambda: self.app.poll() is not None, 10):
            return "10 s 内 app 没退出"
        return None

    def cleanup(self) -> None:
        stop(self.app)
        stop(self.standalone)
        # app 若没把自己的子进程带走,它们已被 launchd 收养、按 ppid 找不到:按命令行里的包路径清(壳坏了也要能连跑两轮)
        needle = str(self.app_path / "Contents") + "/"
        orphans = [int(line.split(None, 1)[0]) for line in sh(["ps", "-axo", "pid=,command="]).stdout.splitlines() if needle in line]
        for pid in orphans:
            if alive(pid):
                os.kill(pid, signal.SIGKILL)
        for pid in listening(PORT):
            cmd = sh(["ps", "-o", "command=", "-p", str(pid)]).stdout
            if "tcn-gateway" in cmd:
                os.kill(pid, signal.SIGTERM)
                wait_until(lambda: not alive(pid), 5)


def main() -> int:
    if platform.system() != "Darwin":
        print(f"[SKIP] tcn-app        (需要 macOS + swiftc;这里是 {platform.system()})")
        return 0
    for port in REAL_CDP_PORTS:
        if listening(port):
            print(f"REFUSING TO RUN: port {port} is in use (a real Orca / WorkBuddy debug port?). Stop it first.")
            return 3
    # app 单实例:别的 tcn.app 开着时,检查拉起的那个一启动就把自己退出(app.duplicate),
    # 后面全是不相干的失败;它还占着 18080(全新安装那条要用)。先看一眼,明确拒绝。
    others = sh(["pgrep", "-f", "tcn.app/Contents/MacOS/tcn$"]).stdout.split()
    if others:
        print(f"REFUSING TO RUN: another tcn.app is running (pid {' '.join(others)}); it holds the single-instance lock and port 18080. Quit it from the menu bar first.")
        return 3
    run = Run()
    try:
        run.build()
        check("Info.plist 合法、LSUIElement 为 true、网关与 daemon 都在包里", run.bundle)
        check(f"拉起 tcn.app 后 {HEALTH} 在 30 s 内应答", run.launch)
        check("网关与 daemon.js 都是 app 的子进程", run.child_processes)
        check("界面画出来了(不是白屏):app.log 有 ui.dom,页面里有视图和导航", run.ui_renders)
        check("设置页的「开机启动」:状态是登录项的真实状态,改了经 app 生效,再改回去", run.app_bridge)
        check("SIGTERM 结束 app:10 s 内 app、网关、daemon 都退出,端口不再应答", run.quit_app)
        check("端口被占:单起的网关仍拥有端口,app 活着且 5 s 后没有自己的网关", run.port_taken)
        check("全新安装:没有 config.json5 时 app 自己生成,设置能保存", run.fresh_home_seeds_config)
    finally:
        run.cleanup()
    passed = sum(RESULTS)
    print(f"{passed}/{len(RESULTS)} passed")
    return 0 if passed == len(RESULTS) and RESULTS else 1


if __name__ == "__main__":
    sys.exit(main())
