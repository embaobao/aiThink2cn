#!/usr/bin/env python3
"""build_app.py — 把 tcn 打成 macOS 菜单栏应用 tcn.app(可选再打一个 DMG)。

    python3 scripts/build_app.py                  # 构建 → dist/tcn.app + dist/tcn-<版本>-macos-<架构>.dmg
    python3 scripts/build_app.py --no-dmg         # 只出 .app
    python3 scripts/build_app.py --skip-build     # 不跑 cargo / npm,用已有的 target/release/tcn-gateway
    python3 scripts/build_app.py --out ~/Desktop  # 换输出目录(默认 dist)

包内布局(apps/tcn-app/main.swift 按这个找东西):
    Contents/MacOS/tcn                  Swift 壳(apps/tcn-app/main.swift)
    Contents/MacOS/tcn-gateway          网关(Rust,target/release/tcn-gateway)
    Contents/Resources/tcn.icns         图标(apps/tcn-app/gen_icon.swift 生成;没有这个脚本就不带图标)
    Contents/Resources/plugins/<name>/  出厂插件的七份清单
    Contents/Resources/orca-injector/   daemon.js / inject.js / package.json + node_modules/ws(daemon 唯一的依赖)
    Contents/Resources/LICENSE NOTICE
只在 macOS 上跑(swiftc / iconutil / codesign / hdiutil 都是 Xcode 自带的),只用标准库;任何一步失败就停并说明。
"""

from __future__ import annotations

import platform
import plistlib
import re
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Any

REPO = Path(__file__).resolve().parents[1]
SCRATCH = REPO / ".work" / "tcn-app-build"   # 图标的 iconset 与 DMG 的暂存目录(不碰 /tmp)
BUNDLE_ID = "cn.aithink.tcn"


class Stop(Exception):
    """某一步失败:带一句给用户看的话。"""


def sh(cmd: list[str], cwd: Path = REPO) -> str:
    """跑一条命令,失败就停。输出原样带在错误里,方便用户自己判断。"""
    try:
        r = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True)
    except OSError as e:   # 命令不存在
        raise Stop(f"找不到命令 {cmd[0]}:{e.strerror}。") from e
    if r.returncode != 0:
        raise Stop(f"命令失败({' '.join(cmd[:3])}…):\n{(r.stderr or r.stdout).strip()[:400]}")
    return (r.stdout or "").strip()


def run(cmd: list[str], cwd: Path = REPO) -> None:
    """跑一条长命令(cargo / hdiutil),输出直接透传给用户看进度。"""
    print(f"[build_app] {' '.join(str(c) for c in cmd)}")
    if subprocess.run(cmd, cwd=cwd).returncode != 0:
        raise Stop(f"命令失败:{' '.join(str(c) for c in cmd)}")


def arg_value(flag: str) -> str | None:
    args = sys.argv[1:]
    if flag in args:
        i = args.index(flag)
        if i + 1 < len(args):
            return args[i + 1]
        raise Stop(f"{flag} 后面要跟一个值。")
    return None


def cargo_version() -> str:
    text = (REPO / "Cargo.toml").read_text(encoding="utf-8")
    m = re.search(r'\[workspace\.package\][^\[]*?version\s*=\s*"([^"]+)"', text)
    if not m:
        raise Stop("Cargo.toml 的 [workspace.package] 里没有 version,无法给应用标版本。")
    return m.group(1)


def ensure_ws() -> None:
    """daemon 只依赖 ws(npm workspaces 装的):从 packages/orca-injector 解析不到就 npm install 一次。"""
    probe = ["node", "-e", "console.log(require.resolve('ws'))"]
    try:
        sh(probe, cwd=REPO / "packages/orca-injector")
    except Stop:
        run(["npm", "install", "--no-audit", "--no-fund"])
        sh(probe, cwd=REPO / "packages/orca-injector")


def find_swiftc() -> str:
    try:
        p = Path(sh(["xcrun", "-f", "swiftc"]))
        if p.is_file():
            return str(p)
    except Stop:
        pass
    found = shutil.which("swiftc")
    if not found:
        raise Stop("找不到 swiftc:装 Xcode(或 Command Line Tools:xcode-select --install)后再跑。")
    return found


def package_root(entry: Path) -> Path:
    """require.resolve('ws') 给的是入口文件(如 ws/index.js);往上找到带 package.json 的那层才是包目录。"""
    d = entry.parent
    while not (d / "package.json").is_file() and d != d.parent:
        d = d.parent
    return d


def sdk_args() -> list[str]:
    """工具链里的 swiftc 直接调用时找不到 target 的标准库(只有 /usr/bin/swiftc 这个 xcrun 壳会补 SDK),显式给。"""
    try:
        return ["-sdk", sh(["xcrun", "--show-sdk-path"])]
    except Stop:
        return []


def icon(res: Path, swiftc: str) -> bool:
    gen = REPO / "apps/tcn-app/gen_icon.swift"
    if not gen.is_file():
        return False
    swift = Path(swiftc).with_name("swift")
    iconset = SCRATCH / "tcn.iconset"
    shutil.rmtree(iconset, ignore_errors=True)
    run([str(swift) if swift.is_file() else "swift", str(gen), str(iconset)])
    run(["iconutil", "-c", "icns", str(iconset), "-o", str(res / "tcn.icns")])
    shutil.rmtree(iconset, ignore_errors=True)
    return True


def assemble(app: Path, version: str, arch: str, swiftc: str) -> Path:
    gw = REPO / "target/release/tcn-gateway"
    if not gw.is_file():
        raise Stop("找不到 target/release/tcn-gateway:先跑 cargo build --release -p tcn-gateway(或去掉 --skip-build)。")
    shutil.rmtree(app, ignore_errors=True)
    macos, res = app / "Contents/MacOS", app / "Contents/Resources"
    macos.mkdir(parents=True)
    res.mkdir()

    run([swiftc, "-O", "-target", f"{arch}-apple-macosx13.0", *sdk_args(), "apps/tcn-app/main.swift", "-o", str(macos / "tcn")])
    shutil.copy2(gw, macos / "tcn-gateway")

    info: dict[str, Any] = {
        "CFBundleIdentifier": BUNDLE_ID,
        "CFBundleName": "tcn",
        "CFBundleDisplayName": "tcn",
        "CFBundleExecutable": "tcn",
        "CFBundlePackageType": "APPL",
        "CFBundleShortVersionString": version,
        "CFBundleVersion": version,
        "LSUIElement": True,
        "LSMinimumSystemVersion": "13.0",
        "NSHighResolutionCapable": True,
        "LSApplicationCategoryType": "public.app-category.utilities",
        "CFBundleDevelopmentRegion": "zh_CN",
        "NSAppTransportSecurity": {"NSAllowsLocalNetworking": True},
    }
    if icon(res, swiftc):
        info["CFBundleIconFile"] = "tcn"
    else:
        print("[build_app] 没有 apps/tcn-app/gen_icon.swift:这个包不带图标")
    (app / "Contents/Info.plist").write_bytes(plistlib.dumps(info, sort_keys=False))
    (app / "Contents/PkgInfo").write_bytes(b"APPL????")

    for manifest in sorted((REPO / "plugins").glob("*/tcn-plugin.json5")):
        dst = res / "plugins" / manifest.parent.name
        dst.mkdir(parents=True)
        shutil.copy2(manifest, dst / "tcn-plugin.json5")

    src = REPO / "packages/orca-injector"
    inj = res / "orca-injector"
    inj.mkdir()
    for name in ("daemon.js", "inject.js", "package.json"):
        shutil.copy2(src / name, inj / name)
    ws = package_root(Path(sh(["node", "-e", "console.log(require.resolve('ws'))"], cwd=src)))
    shutil.copytree(ws, inj / "node_modules/ws")

    for name in ("LICENSE", "NOTICE"):
        shutil.copy2(REPO / name, res / name)
    return app


def make_dmg(app: Path, out: Path, version: str, arch: str) -> Path:
    stage = SCRATCH / "dmg"
    shutil.rmtree(stage, ignore_errors=True)
    stage.mkdir(parents=True)
    try:
        shutil.copytree(app, stage / "tcn.app", symlinks=True)
        (stage / "Applications").symlink_to("/Applications")
        dmg = out / f"tcn-{version}-macos-{arch}.dmg"
        run(["hdiutil", "create", "-volname", f"tcn {version}", "-srcfolder", str(stage), "-ov", "-format", "UDZO", str(dmg)])
    finally:
        shutil.rmtree(stage, ignore_errors=True)
    return dmg


def main() -> int:
    try:
        out_arg = arg_value("--out")
        out = Path(out_arg) if out_arg else Path("dist")
        if not out.is_absolute():
            out = REPO / out
        out.mkdir(parents=True, exist_ok=True)
        arch = platform.machine()
        if arch not in ("arm64", "x86_64"):
            raise Stop(f"不认识的 CPU 架构 {arch!r},只会打 arm64 / x86_64。")
        version = cargo_version()
        if "--skip-build" not in sys.argv:
            run(["cargo", "build", "--release", "-p", "tcn-gateway"])
            ensure_ws()
        app = assemble(out / "tcn.app", version, arch, find_swiftc())
        if shutil.which("codesign"):
            run(["codesign", "--force", "--deep", "--sign", "-", str(app)])
        else:
            print("[build_app] 没有 codesign,跳过签名")
        dmg = None if "--no-dmg" in sys.argv else make_dmg(app, out, version, arch)
    except Stop as e:
        print(f"[build_app] {e}", file=sys.stderr)
        return 1
    print("[build_app] 完成:")
    print(f"  {app}")
    if dmg:
        print(f"  {dmg}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
