"""驱动 tmux 里的真实 omp(TUI):假上游出英文,按步骤发输入并抓屏。零模型成本。

用法:.venv/bin/python checks/omp-demo/demo.py "wait:6,capture:0,type:hi,key:Enter,wait:14,capture:1"
步骤:wait:<秒> / capture:<名> / type:<文本> / key:<tmux 键名>(如 Enter、C-o)
环境:BSC_KERNEL_PORT 复用已起好的内核(不再自己起);BSC_OMP 指定 omp 可执行文件(默认 PATH 里的 omp)。
omp 用 checks/omp-demo/agent/ 这个隔离配置目录(含跳过首次向导的标记),不碰 ~/.omp。
"""

import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
OUT = ROOT / ".work" / "omp-demo"  # 运行产物(gitignore)
SESSION = "bsc-omp-demo"
KERNEL_PORT = os.environ.get("BSC_KERNEL_PORT")
HAN = re.compile(r"[\u4e00-\u9fff]")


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


def pane(ansi: bool = False) -> str:
	args = ["tmux", "capture-pane", "-p", "-t", SESSION, *(["-e"] if ansi else [])]
	return subprocess.run(args, capture_output=True, text=True).stdout


def upstream_requests() -> list[dict]:
	log = OUT / "requests.log"
	if not log.exists():
		return []
	return [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines()]


def main() -> int:
	steps = sys.argv[1].split(",")
	omp_bin = shutil.which(os.environ.get("BSC_OMP") or "omp")
	if not omp_bin:
		raise SystemExit("omp not found in PATH (set BSC_OMP)")
	OUT.mkdir(parents=True, exist_ok=True)
	(OUT / "requests.log").unlink(missing_ok=True)
	logs = open(OUT / "procs.log", "w")
	upstream = subprocess.Popen([sys.executable, str(HERE / "fake-upstream.py")], stdout=logs, stderr=subprocess.STDOUT)
	kernel = None
	if not KERNEL_PORT:
		raise SystemExit("set BSC_KERNEL_PORT=<port>: this check needs a running kernel (see checks/omp-demo.sh)")
	print("kernel ready:", wait_ready(f"http://127.0.0.1:{KERNEL_PORT}/healthz"), flush=True)
	print("upstream ready:", wait_ready("http://127.0.0.1:19095/v1/models"), flush=True)
	(OUT / "cwd").mkdir(exist_ok=True)
	omp_env = {
		"PI_CODING_AGENT_DIR": str(HERE / "agent"),
		"BSC_TRANSLATE_URL": f"http://127.0.0.1:{KERNEL_PORT}/translate",
		"TERM": "xterm-256color",
	}
	command = shlex.join(["env", *[f"{k}={v}" for k, v in omp_env.items()], omp_bin, "--model", "bsc-demo/mock", "--no-skills", "--no-extensions", "-e", str(ROOT / "packages/omp-bilingual/index.ts")])
	# omp 的 stderr 落日志(写控制台会毁掉 TUI);它退出后窗格保留,方便看退出码
	err_log = OUT / "omp.err"
	err_log.unlink(missing_ok=True)
	wrapped = f"{command} 2>{shlex.quote(str(err_log))}; echo \"[omp exited: $?]\"; sleep 600"
	try:
		subprocess.run(["tmux", "kill-session", "-t", SESSION], capture_output=True)
		subprocess.run(["tmux", "new-session", "-d", "-s", SESSION, "-x", "116", "-y", "64", "-c", str(OUT / "cwd"), wrapped], check=True)
		for step in steps:
			kind, _, arg = step.partition(":")
			if kind == "wait":
				time.sleep(float(arg))
			elif kind == "capture":
				(OUT / f"capture-{arg}.ansi").write_text(pane(ansi=True), encoding="utf-8")
				text = pane()
				(OUT / f"capture-{arg}.txt").write_text(text, encoding="utf-8")
				print(f"===== capture-{arg} =====\n{text.rstrip()}\n", flush=True)
			elif kind == "type":
				# 步骤串按逗号分隔,所以提示里用下划线代替空格
				subprocess.run(["tmux", "send-keys", "-t", SESSION, "-l", arg.replace("_", " ")], check=True)
			elif kind == "key":
				subprocess.run(["tmux", "send-keys", "-t", SESSION, arg], check=True)
			else:
				raise SystemExit(f"unknown step {step!r}")
		history = upstream_requests()
		print(f"===== upstream saw {len(history)} chat requests =====", flush=True)
		for i, req in enumerate(history):
			assistant = [m["content"] for m in req["messages"] if m["role"] == "assistant"]
			han_in_history = sum(len(HAN.findall(text)) for text in assistant)
			print(f"  request {i}: stream={req['stream']} messages={len(req['messages'])} assistant_msgs={len(assistant)} han_chars_in_assistant_history={han_in_history}", flush=True)
		if err_log.exists():
			print("===== omp stderr =====\n" + err_log.read_text(encoding="utf-8")[-3000:], flush=True)
	finally:
		subprocess.run(["tmux", "kill-session", "-t", SESSION], capture_output=True)
		upstream.terminate()
		upstream.wait(timeout=5)
		logs.close()
	return 0


if __name__ == "__main__":
	sys.exit(main())
