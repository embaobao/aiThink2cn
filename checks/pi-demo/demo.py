"""驱动 tmux 里的真实 pi(TUI):隔离的 agent 目录 + 插件,假上游出英文,按确定的状态等,再抓屏。零模型成本。

用法:python3 checks/pi-demo/demo.py   (环境:TCN_GATEWAY_URL = 已起好的网关;BSC_PI = pi 可执行文件;BSC_FAKE_UPSTREAM_PORT)
等的是状态不是秒数:TUI 画出了扩展列表才发提示词;会话文件里出现译文卡(或超时)才抓屏。
产物在 .work/pi-demo/:capture-1.txt(抓屏)、pi.err(pi 的 stderr)、session.path(本次会话文件)、requests.log(假上游收到的请求)。
"""

import json
import os
import shlex
import shutil
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
OUT = ROOT / ".work" / "pi-demo"
SESSION = "tcn-pi-demo"
GATEWAY = os.environ.get("TCN_GATEWAY_URL", "")
UPSTREAM = f"http://127.0.0.1:{os.environ.get('BSC_FAKE_UPSTREAM_PORT', '19097')}/v1/models"


def wait_ready(url: str, timeout: float = 20) -> bool:
	end = time.time() + timeout
	while time.time() < end:
		try:
			with urllib.request.urlopen(url, timeout=1) as r:
				if r.status == 200:
					return True
		except OSError:
			time.sleep(0.2)
	return False


def pane() -> str:
	return subprocess.run(["tmux", "capture-pane", "-p", "-S", "-", "-t", SESSION], capture_output=True, text=True).stdout


def wait_pane(needle: str, timeout: float) -> bool:
	end = time.time() + timeout
	while time.time() < end:
		if needle in pane():
			return True
		time.sleep(0.3)
	return False


def run(*args: str, **kw: object) -> subprocess.CompletedProcess:
	return subprocess.run(list(args), capture_output=True, text=True, **kw)  # type: ignore[arg-type]


def main() -> int:
	pi_bin = shutil.which(os.environ.get("BSC_PI") or "pi")
	if not pi_bin:
		raise SystemExit("pi not found in PATH (set BSC_PI)")
	if not GATEWAY:
		raise SystemExit("set TCN_GATEWAY_URL=<url>: this check needs a running gateway (see checks/pi-demo.sh)")
	OUT.mkdir(parents=True, exist_ok=True)
	(OUT / "cwd").mkdir(exist_ok=True)
	# 就绪检查必须能停下流程
	if not wait_ready(f"{GATEWAY}/healthz"):
		raise SystemExit(f"gateway at {GATEWAY} did not become ready")
	if not wait_ready(UPSTREAM):
		raise SystemExit(f"fake upstream at {UPSTREAM} did not become ready (port already in use?)")
	print("gateway ready: True; upstream ready: True", flush=True)

	# 隔离的 agent 目录:模型指向假上游;关掉首启的各种提示;再把插件登记进去(pi install 写它自己的 settings.json)
	agent = OUT / "agent"
	shutil.rmtree(agent, ignore_errors=True)
	(agent / "sessions").mkdir(parents=True)
	shutil.copy(HERE / "agent" / "models.json", agent / "models.json")
	version = run(pi_bin, "--version").stdout.strip().splitlines()[0]
	settings = {"defaultProjectTrust": "always", "lastChangelogVersion": version, "theme": "dark", "tuiMode": "regular", "packages": []}
	(agent / "settings.json").write_text(json.dumps(settings, indent=2), encoding="utf-8")
	env = {**os.environ, "PI_CODING_AGENT_DIR": str(agent)}
	r = run(pi_bin, "install", str(ROOT / "packages" / "omp-bilingual"), env=env)
	if r.returncode != 0:
		raise SystemExit(f"pi install failed: {r.stdout[-200:]} {r.stderr[-200:]}")
	# 只读本次运行新增的请求:上一轮的 requests.log 会骗过「译文没进历史」的断言
	(OUT / "requests.log").unlink(missing_ok=True)

	err_log = OUT / "pi.err"
	err_log.unlink(missing_ok=True)
	cmd = [
		"env", f"PI_CODING_AGENT_DIR={agent}", f"TCN_GATEWAY_URL={GATEWAY}", "TERM=xterm-256color", pi_bin,
		"--model", "tcn-demo/mock", "--no-skills", "--no-prompt-templates", "--no-themes", "--no-context-files", "--no-mcp", "--approve",
	]
	wrapped = f"{shlex.join(cmd)} 2>{shlex.quote(str(err_log))}; echo \"[pi exited: $?]\"; sleep 600"
	run("tmux", "kill-session", "-t", SESSION)
	run("tmux", "new-session", "-d", "-s", SESSION, "-x", "116", "-y", "64", "-c", str(OUT / "cwd"), wrapped)
	# 就绪 = TUI 画出了扩展列表,而且里面是本插件
	if not wait_pane("omp-bilingual", 40):
		(OUT / "capture-0.txt").write_text(pane(), encoding="utf-8")
		run("tmux", "kill-session", "-t", SESSION)
		raise SystemExit("pi TUI did not show the extension list in 40 s (capture-0.txt, pi.err)")
	print("tui ready: True", flush=True)

	run("tmux", "send-keys", "-t", SESSION, "-l", "hi there, please summarize the build status")
	run("tmux", "send-keys", "-t", SESSION, "Enter")

	# 终点 = 会话文件里出现了译文卡(回答结束后批量译 + 挂卡),最多等 75 s
	deadline = time.time() + 75
	session = ""
	card_seen = False
	while time.time() < deadline:
		files = sorted((agent / "sessions").rglob("*.jsonl"), key=lambda p: p.stat().st_mtime, reverse=True)
		if files:
			session = str(files[0])
			rows = [json.loads(line) for line in files[0].read_text(encoding="utf-8").splitlines() if line.strip()]
			card_seen = any(r.get("type") == "custom" and r.get("customType") == "tcn-translation" for r in rows)
			if card_seen:
				break
		time.sleep(0.5)
	(OUT / "session.path").write_text(session, encoding="utf-8")
	time.sleep(2)  # 卡片挂上去后 TUI 还要画一帧
	text = pane()
	(OUT / "capture-1.txt").write_text(text, encoding="utf-8")
	print(f"card in session: {card_seen}", flush=True)
	print(f"===== capture-1 =====\n{text.rstrip()}\n", flush=True)
	if err_log.exists() and err_log.stat().st_size:
		print("===== pi stderr =====\n" + err_log.read_text(encoding="utf-8")[-2000:], flush=True)
	run("tmux", "kill-session", "-t", SESSION)
	return 0


if __name__ == "__main__":
	sys.exit(main())
