# checks/ 公共:起 Rust 网关(tcn-gateway)。由 checks/*-demo.sh、checks/omp-display.sh source,不单独执行。
#   . "$ROOT/checks/lib.sh"; start_gateway <out_dir> <port> [plugins_dir]
# 调用方先定义 cleanup()(tmux、假上游这些网关以外的东西);本函数把 EXIT trap 设成 cleanup → stop_gateway。
# 起来之后:GW_PID 网关进程,GW_CFG 配置文件,GW_LOG stdout + stderr。
# 配置是手写最小 JSON5:没写的键用网关默认值(同 --write-defaults)。要加顶层键(display / links…)就在调用前设
# GW_EXTRA(JSON5 片段,如 'display: { mode: "off" },')。TCN_GATEWAY 可换网关可执行文件(默认 release 构建)。
GW_BIN="${TCN_GATEWAY:-$ROOT/target/release/tcn-gateway}"

stop_gateway() { kill "${GW_PID:-}" 2>/dev/null || true; wait "${GW_PID:-}" 2>/dev/null || true; }

start_gateway() { # start_gateway <out_dir> <port> [plugins_dir]
	local out="$1" plugins="${3:-$1/plugins}"
	[ -x "$GW_BIN" ] || { echo "missing $GW_BIN: run cargo build --release -p tcn-gateway (or set TCN_GATEWAY)"; return 1; }
	mkdir -p "$out" "$plugins"
	# 记录从本次运行算起:records.jsonl 是追加的,上一轮的 rid 会让「网关收到了请求」这类断言空过
	rm -f "$out"/records/records.jsonl*
	GW_CFG="$out/config.json5"; GW_LOG="$out/gateway.log"
	cat >"$GW_CFG" <<CFG
{
  gateway: { host: "127.0.0.1", port: $2 },
  translator: { cache_path: "$out/cache.db" },
  records: { dir: "$out/records" },
  ${GW_EXTRA:-}
}
CFG
	TCN_CONFIG="$GW_CFG" TCN_PLUGINS="$plugins" "$GW_BIN" >"$GW_LOG" 2>&1 &
	GW_PID=$!
	trap 'cleanup; stop_gateway' EXIT
	for _ in $(seq 1 50); do
		if curl -sf -m 1 "http://127.0.0.1:$2/healthz" >/dev/null 2>&1; then
			# 应答的可能不是我们起的这个进程(端口被别的网关占着时,自己的进程绑定失败已经退出)
			kill -0 "$GW_PID" 2>/dev/null && return 0
			echo "[FAIL] 端口 $2 上应答的不是本次起的网关(被别的进程占着?先 lsof -iTCP:$2)"; return 1
		fi
		kill -0 "$GW_PID" 2>/dev/null || break
		sleep 0.2
	done
	echo "[FAIL] 网关没起来(见 $GW_LOG)"; tail -5 "$GW_LOG"; return 1
}
