"""驱动 tmux 里的真实 omp(TUI):假上游出英文,按步骤发输入并抓屏。零模型成本。

用法:python3 checks/omp-demo/demo.py "wait:6,capture:0,type:hi,key:Enter,wait:14,capture:1"
步骤:wait:<秒> / capture:<名> / type:<文本> / key:<tmux 键名>(如 Enter、C-o)
环境:BSC_KERNEL_PORT 复用已起好的内核(不再自己起);BSC_OMP 指定 omp 可执行文件(默认 PATH 里的 omp)。
      BSC_EXT 换成别的扩展文件(探 API 用);BSC_EXT_ENV 给扩展传额外环境变量(KEY=VAL,可重复,逗号分隔)。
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
	# -S -:从滚动缓冲区顶部抓起(不只是可见区域)。长回答在 card 样式下译文行数翻倍,末尾会滚出屏幕
	args = ["tmux", "capture-pane", "-p", "-S", "-", "-t", SESSION, *(["-e"] if ansi else [])]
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
	# 就绪检查必须能停下流程:以前只把结果打印出来,假上游没起来也照常启动 omp,
	# 结果是 omp 对着没人监听的端口重试 11 次,再给出一串"译文没出现"的误导性失败。
	if not wait_ready(f"http://127.0.0.1:{KERNEL_PORT}/healthz"):
		raise SystemExit(f"kernel on :{KERNEL_PORT} did not become ready")
	print("kernel ready: True", flush=True)
	if not wait_ready("http://127.0.0.1:19095/v1/models"):
		upstream.terminate()
		upstream.wait(timeout=5)
		logs.close()
		detail = (OUT / "procs.log").read_text(errors="replace").strip().splitlines()[-6:]
		raise SystemExit("fake upstream on :19095 did not become ready (port already in use?). procs.log tail: " + " | ".join(detail))
	print("upstream ready: True", flush=True)
	(OUT / "cwd").mkdir(exist_ok=True)
	omp_env = {
		"PI_CODING_AGENT_DIR": str(HERE / "agent"),
		"BSC_GATEWAY_URL": f"http://127.0.0.1:{KERNEL_PORT}",
		"TERM": "xterm-256color",
	}
	for pair in filter(None, os.environ.get("BSC_EXT_ENV", "").split(",")):
		k, _, v = pair.partition("=")
		omp_env[k] = v
	ext = os.environ.get("BSC_EXT") or str(ROOT / "packages/omp-bilingual/index.ts")
	command = shlex.join(["env", *[f"{k}={v}" for k, v in omp_env.items()], omp_bin, "--model", "bsc-demo/mock", "--no-skills", "--no-extensions", "-e", ext])
	# omp 的 stderr 落日志(写控制台会毁掉 TUI);它退出后窗格保留,方便看退出码
	err_log = OUT / "omp.err"
	err_log.unlink(missing_ok=True)
	wrapped = f"{command} 2>{shlex.quote(str(err_log))}; echo \"[omp exited: $?]\"; sleep 600"
	try:
		subprocess.run(["tmux", "kill-session", "-t", SESSION], capture_output=True)
		subprocess.run(["tmux", "new-session", "-d", "-s", SESSION, "-x", "116", "-y", "64", "-c", str(OUT / "cwd"), wrapped], check=True)
		# omp 的日志文件名带 PID(omp.<日期>.<pid>.log):记下本次 omp 的 PID,断言据此找这一次的日志,不读用户自己会话的。
		# 不按命令行文本模糊匹配(窗格里还有一层 zsh -c 包装,命令行同样含 omp 和模型名):从 tmux 窗格进程出发,
		# 找 argv 里有一项解析后恰为 omp 脚本的子进程。omp 19.8.11 起进程是 bun 跑脚本,comm 和 argv[0] 都是 bun,
		# 按「可执行名 == omp」找不到了;zsh 包装层的 argv 里没有这个脚本,别的 bun 进程跑的是别的脚本。
		def find_omp_pid() -> str:
			omp_script = os.path.realpath(omp_bin)
			pane = subprocess.run(["tmux", "display", "-p", "-t", SESSION, "#{pane_pid}"], capture_output=True, text=True).stdout.strip()
			for _ in range(40):
				kids = subprocess.run(["pgrep", "-P", pane], capture_output=True, text=True).stdout.split() if pane else []
				for kid in kids:
					argv = subprocess.run(["ps", "-ww", "-o", "command=", "-p", kid], capture_output=True, text=True).stdout.split()
					if any(os.path.realpath(a) == omp_script for a in argv if os.path.isabs(a) or "/" in a):
						return kid
				time.sleep(0.25)
			return ""

		omp_pid = find_omp_pid()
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
		(OUT / "omp.pid").write_text(omp_pid, encoding="utf-8")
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
