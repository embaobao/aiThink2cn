#!/usr/bin/env python3
"""文档事实核对:README、安装指南、agent 交付文件、发布流程里写的命令、路径、名字、数字,必须和仓库一致。

离线、只读、秒级。改了这些任一处都要跑:
- README.md / README.en.md 的链接、宿主表、MCP 工具名
- scripts/install.py 的宿主名(文档里的 `python3 scripts/install.py --yes <宿主>` 要认得)
- crates/tcn-gateway/src/mcp.rs 的工具名(README 与 SKILL.md 点名的工具要真的存在)
- skills/tcn/SKILL.md 的 frontmatter
"""

import os
import pathlib
import re
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parents[1]
DOCS = ["README.md", "README.en.md", "docs/install.md", "skills/tcn/SKILL.md", "docs/release.md"]
FAILS: list[str] = []


def check(name: str, ok: bool, detail="") -> None:
    print(f"[{'PASS' if ok else 'FAIL'}] {name}{'' if ok else ' :: ' + str(detail)[:200]}")
    if not ok:
        FAILS.append(name)


def read(p: str) -> str:
    return (ROOT / p).read_text(encoding="utf-8")


# 1. 本地链接都能解析到磁盘上的文件(去掉 #锚点;http(s) / mailto 不查)
missing = []
for d in DOCS:
    for href in re.findall(r"\]\(([^)]+)\)", read(d)):
        h = href.split("#")[0]
        if not h or h.startswith(("http://", "https://", "mailto:")):
            continue
        if not ((ROOT / d).parent / h).exists():
            missing.append(f"{d} -> {href}")
check("本地链接都存在", not missing, missing)

# 2. README 点名的社区 / 法务文件都在
for f in ["LICENSE", "NOTICE", "CODE_OF_CONDUCT.md", "SECURITY.md", "CONTRIBUTING.md", "PRODUCT.md", "CHANGELOG.md"]:
    check(f"{f} 存在", (ROOT / f).is_file())

# 3. 宿主表里的适配器目录都有 README.md
for p in ["omp-bilingual", "codex-bilingual", "claude-bilingual", "hermes-bilingual", "dsh-bilingual", "orca-injector"]:
    check(f"packages/{p}/README.md", (ROOT / "packages" / p / "README.md").is_file())

# 4. 安装向导认识的宿主名 == 文档里列的
src = read("scripts/install.py")
wizard_block = src.split("HOSTS:")[1].split("CDP_HOSTS")[0] if "HOSTS:" in src else ""
cdp_block = src.split("CDP_HOSTS")[1].split("\n\n")[0] if "CDP_HOSTS" in src else ""
wizard = set(re.findall(r'"(omp|pi|hermes|codex|claude|dsh)"\s*:', wizard_block))
cdp = set(re.findall(r'"(orca|workbuddy)"\s*:', cdp_block))
for name in ["omp", "pi", "hermes", "codex", "claude", "dsh"]:
    check(f"安装向导认识 {name}", name in wizard)
for name in ["orca", "workbuddy"]:
    check(f"安装向导认识 {name}(不用装,只打印启动命令)", name in cdp)
check("安装向导有 --yes / --uninstall", "--yes" in src and "--uninstall" in src)

# 5. SKILL.md 的 frontmatter 合法(name 要和目录名一致;description 是带引号的一行)
sk = read("skills/tcn/SKILL.md")
fm = re.match(r"^---\n(.*?)\n---\n", sk, re.S)
check("SKILL.md 有 frontmatter", bool(fm))
if fm:
    check("  name: tcn", re.search(r"^name:\s*tcn\s*$", fm.group(1), re.M) is not None)
    check("  description 是带引号的一行", re.search(r'^description:\s*"[^"\n]+"$', fm.group(1), re.M) is not None)

# 6. MCP 工具名 == 网关源码里真的有的(#[tool] 宏按方法名定工具名)
tools = set(re.findall(r"async fn (tcn_[a-z_]+)\(", read("crates/tcn-gateway/src/mcp.rs")))
named = set()
for d in ["README.md", "README.en.md", "skills/tcn/SKILL.md", "docs/install.md"]:
    named |= set(re.findall(r"`(tcn_[a-z_]+)`", read(d)))
check(f"MCP 是 9 个工具 (实际 {len(tools)})", len(tools) == 9, sorted(tools))
check("文档点名的工具都在网关里", named <= tools, named - tools)

# 7. 文档里出现的配置键真的在注册表里
reg = read("crates/tcn-gateway/src/registry.rs")
for key in ["policy.min_words", "policy.min_chars", "translator.base_url", "translator.model", "translator.api_key"]:
    check(f"注册表有 {key}", f'"/{key.replace(".", "/")}"' in reg)

# 8. 安装向导不带 --yes 是 dry-run:退出 0,覆盖 8 个宿主,且不以「完成」收尾
def dry_run(env: dict) -> subprocess.CompletedProcess:
    return subprocess.run([sys.executable, "scripts/install.py"], cwd=ROOT, env=env, capture_output=True, text=True, timeout=60)


FRESH = {**os.environ, "HOME": tempfile.mkdtemp(prefix="tcn-docs-"), "PATH": "/usr/bin:/bin"}  # 没装任何宿主、没有 ~/.dsh
for label, env in (("本机", None), ("全新机器", FRESH)):
    r = dry_run(env if env else {**os.environ})
    check(f"scripts/install.py 不带 --yes 退出 0 · {label}", r.returncode == 0, r.stdout[-300:] or r.stderr[-300:])
    seen = set(re.findall(r"\b(omp|pi|hermes|codex|claude|dsh|orca|workbuddy)\b", r.stdout))
    check(f"  计划覆盖 8 个宿主 (实际 {len(seen)}) · {label}", len(seen) == 8, seen)
    # dry-run 什么都没做:不能说「没装成」,也不能以「完成」收尾
    check(f"  不说「没装成」、不以「完成」收尾 · {label}", "没装成" not in r.stdout and "完成:" not in r.stdout, r.stdout[-160:])
    check(f"  明说还没动文件 · {label}", "还没动任何文件" in r.stdout, r.stdout[-120:])

# 9. 两个 README 结构对称(二级标题一一对应),且都保持在门面的体量
zh = re.findall(r"^## (.+)$", read("README.md"), re.M)
en = re.findall(r"^## (.+)$", read("README.en.md"), re.M)
check(f"两个 README 的二级标题数相同 ({len(zh)} / {len(en)})", len(zh) == len(en))
check("README 有页头标识 docs/assets/mark.svg", "docs/assets/mark.svg" in read("README.md") and (ROOT / "docs/assets/mark.svg").is_file())
for f in DOCS:
    print(f"      {len(read(f).splitlines()):>4} 行  {f}")

print()
if FAILS:
    print(f"DOCS CHECK FAILED ({len(FAILS)}): {FAILS}")
    sys.exit(1)
print("DOCS CHECK PASSED")
