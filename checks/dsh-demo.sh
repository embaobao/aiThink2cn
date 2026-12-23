#!/usr/bin/env bash
# dsh 端到端:隔离的 DSH_HOME + 假模型(不花钱)+ 真实翻译网关 → 真实浏览器里译文卡出现。
#
# 依赖本机安装的 dsh、Google Chrome、node ≥22(WebSocket)。不进 CI。
# 产物在 .work/dsh-demo/。全程不写 ~/.dsh、不调用任何真实模型。
set -uo pipefail
cd "$(dirname "$0")/.."
ROOT="$PWD"; . "$ROOT/checks/lib.sh"  # start_gateway / stop_gateway:Rust 网关
OUT="$ROOT/.work/dsh-demo"; H="$OUT/home"; mkdir -p "$OUT" "$H/profiles"
GW="${BSC_KERNEL_PORT:-18089}"; FAKE=19099; CDP=19226
GW_PORT=""; DSH_PORT=""   # cleanup 会在赋值前被调用一次,先给初值(set -u)
log() { echo "[dsh-demo] $*"; }
PASS=0; FAIL=0
# 断言:第 2 个参数是 shell 条件串。必须在函数内 eval —— 直接写 "$2" 会把整串当成一个命令名,
# 所有断言都变成 "command not found"(omp-demo.sh 犯过同一个错)。
check() { if eval -- "$2"; then PASS=$((PASS+1)); echo "[PASS] $1"; else FAIL=$((FAIL+1)); echo "[FAIL] $1"; fi; }
q() { python3 - "$@"; }

cleanup() {
  for port in "$GW_PORT" "$DSH_PORT" "$FAKE" "$CDP"; do
    for p in $(lsof -nP -iTCP:"$port" -sTCP:LISTEN -t 2>/dev/null); do kill "$p" 2>/dev/null; done
  done
}
trap cleanup EXIT
cleanup; sleep 0.5

# --- 1. 翻译网关(Rust;真实免登录翻译;零模型配置) ---
start_gateway "$OUT" "$GW"
check "翻译网关就绪" 'curl -sf -m 2 "http://127.0.0.1:'"$GW"'/healthz" | grep -q ok'
GW_PORT=$GW

# --- 2. 假模型(OpenAI 兼容;思考 + 正文 + 代码块) ---
BSC_FAKE_UPSTREAM_PORT=$FAKE BSC_REQUESTS_LOG="$OUT/requests.log" python3 "$ROOT/checks/omp-demo/fake-upstream.py" > "$OUT/upstream.log" 2>&1 &
for _ in $(seq 1 30); do curl -sf -m 1 "http://127.0.0.1:$FAKE/v1/models" >/dev/null && break; sleep 0.2; done
check "假模型上游就绪" 'curl -sf -m 2 "http://127.0.0.1:'"$FAKE"'/v1/models" | grep -q mock'

# 用户自己的 dsh profile:本检查全程只写隔离的 DSH_HOME。装没装过本插件不是这里的事 —— 装过的人(也就是真实用户)
# 跑这条检查时,旧断言「profile 里没有 tcn-dsh-bilingual」恒失败。比的是本次运行前后这两个文件一字不差。
USER_PROFILE="$HOME/.dsh/profiles/web"
profile_sum() { { cat "$USER_PROFILE/package.json" "$USER_PROFILE/cordis.patch.yml" 2>/dev/null || true; } | shasum; }
USER_PROFILE_BEFORE="$(profile_sum)"

# --- 3. 隔离的 dsh:出厂 web profile + 本地插件(link) + 假模型路由 ---
# profile 骨架照 dsh 自己生成的形态:cordis.yml 是空列表(树由 patch 组合),patch 层放默认模型与插件。
# welcomeNoticeVersion 对上就不再弹「预览版说明」;agent-default-model 预选假模型 —— 两者都省掉 UI 里的手工点击。
if [ ! -f "$H/profiles/demo/cordis.yml" ]; then
  mkdir -p "$H/profiles/demo"
  printf '[]\n' > "$H/profiles/demo/cordis.yml"
  cat > "$H/profiles/demo/package.json" <<'EOF'
{
  "name": "dsh-profile-bsc-demo",
  "private": true,
  "dependencies": {},
  "dsh": { "profile": { "bundles": ["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-web-app"] } }
}
EOF
  printf 'packages:\n  - .\n\nnodeLinker: hoisted\nautoInstallPeers: false\n' > "$H/profiles/demo/pnpm-workspace.yaml"
fi
# 幂等:profile 的 dependencies 里已经有本插件就不重装。用 jq 看 dependencies,不用 grep ——
# grep 在"文件里提到名字但依赖为空"时也会通过(pnpm 失败后 package.json 可能被改了一半)。
if ! jq -e '.dependencies["tcn-dsh-bilingual"]' "$H/profiles/demo/package.json" >/dev/null 2>&1; then
  # 残留的 node_modules 可能是用另一个 pnpm store 装的,pnpm 会拒绝(ERR_PNPM_UNEXPECTED_STORE):删掉重装。
  # 这是隔离沙箱里的目录,不是用户的东西。
  # 不强删:挪到 .work 的垃圾堆里(万一判断错了还能找回来)
  [ -d "$H/profiles/demo/node_modules" ] && mv "$H/profiles/demo/node_modules" "$OUT/stale-node_modules.$$.dir"
  if ! DSH_HOME="$H" timeout 180 dsh plugin --profile demo add "$ROOT/packages/dsh-bilingual" > "$OUT/pnpm.log" 2>&1; then
    log "插件装不进隔离 profile,pnpm 的诊断:"
    grep -v '^\s*$' "$OUT/pnpm.log" | tail -12 | sed 's/^/    /'
    log "(产物: $OUT)"
    exit 2
  fi
fi
check "插件已装进隔离 profile(link)" 'jq -e ".dependencies[\"tcn-dsh-bilingual\"]" "$H/profiles/demo/package.json" >/dev/null'
cat > "$H/profiles/demo/cordis.patch.yml" <<EOF
- id: ui-settings-general
  name: "@deepseek-ai/dsh-client-ui-settings-general"
  config:
    welcomeNoticeVersion: 2026-09-28.1
- id: agent-default-model
  name: "@deepseek-ai/dsh-agent-default-model"
  config:
    provider: bsc-fake
    model: bsc-fake/model
- insert:
    - id: bsc-bilingual
      name: tcn-dsh-bilingual
EOF
cat > "$OUT/overlay.yml" <<EOF
- id: llm-pi-ai
  config:
    providers:
      bsc-fake:
        displayName: BSC Fake
        apiKeyEnv: BSC_FAKE_KEY
        api: openai-completions
        baseURL: http://127.0.0.1:$FAKE/v1
        models:
          - id: bsc-fake/model
            name: BSC Fake Model
            contextWindow: 128000
            maxTokens: 8192
            input: [text]
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 }
EOF
# BSC_GATEWAY_URL:dsh 进程的环境变量,Node 半经 index 注入表发成页面全局 —— 浏览器里没有环境变量,这是
# 插件知道网关在哪的唯一途径(默认 18080;本检查的网关在别的端口,不传就会连错)。
DSH_HOME="$H" BSC_GATEWAY_URL="http://127.0.0.1:$GW" BSC_FAKE_KEY="fake-key-not-a-secret" timeout 400 dsh demo --patch "$OUT/overlay.yml" --no-open --port 0 > "$OUT/dsh.log" 2>&1 &
DSH_PID=$!
for _ in $(seq 1 120); do grep -q 'dsh web: http' "$OUT/dsh.log" 2>/dev/null && break; sleep 0.5; done
URL=$(grep -o 'http://[^ ]*' "$OUT/dsh.log" | head -1)
DSH_PORT=$(echo "$URL" | sed 's|.*:||; s|/.*||')
check "隔离 dsh 启动(带访问令牌)" '[ -n "$URL" ] && echo "$URL" | grep -q token='
check "插件激活(启动日志无 did not activate)" '! grep -q "did not activate" "$OUT/dsh.log"'
check "没有碰用户的 ~/.dsh" '[ "$(profile_sum)" = "$USER_PROFILE_BEFORE" ]'
[ -z "$URL" ] && { log "dsh 未启动,见 $OUT/dsh.log"; exit 1; }

# --- 4. 真实浏览器(headless Chrome + CDP;整组退出,不留进程) ---
CHROME="${CHROME:-/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
PROFILE="$OUT/chrome-$$"; mkdir -p "$PROFILE"
HELPERS=$(pgrep -f 'GoogleUpdater|Google Chrome.app/Contents/Frameworks/Google Chrome Framework.*crashpad_handler' 2>/dev/null | tr '\n' ' ')
"$CHROME" --headless=new --remote-debugging-port="$CDP" --user-data-dir="$PROFILE" \
  --no-first-run --no-default-browser-check --disable-crash-reporter --disable-background-networking \
  "$URL" > "$OUT/chrome.log" 2>&1 < /dev/null &   # macOS 没有 setsid;辅助进程在脚本末尾按「本次新增」差集清理
CHROME_PID=$!
WS=$(node "$ROOT/checks/dsh-demo/cdp-wait.js" "$CDP" 25000 2>/dev/null)
[ -z "$WS" ] && { log "Chrome 未就绪"; exit 1; }
EV="$ROOT/checks/dsh-demo/cdp-eval.js"; CK="$ROOT/checks/dsh-demo/cdp-click.js"; SD="$ROOT/checks/dsh-demo/cdp-send.js"
for f in "$EV" "$CK" "$SD"; do [ -f "$f" ] || { log "缺 CDP 辅助脚本 $f"; exit 1; }; done
ev() { node "$EV" "$WS" "$1"; }
# 等页面真正就绪再发消息:固定 sleep 在机器忙时不够,消息会在插件加载前发出,回合空转、卡片永远不来。
if ! node "$ROOT/checks/dsh-demo/wait-ready.js" "$WS" 60000 > "$OUT/ready.log" 2>&1; then
  log "dsh 页面在 60s 内没有就绪(插件未执行或输入框未出现):"
  cat "$OUT/ready.log" | sed 's/^/    /'
  exit 3
fi
check "页面就绪:插件已在页面里执行,输入框存在" 'grep -q "^ready after" "$OUT/ready.log"'
node "$SD" "$WS" '[contenteditable="true"]' 'say hi' >/dev/null 2>&1
# 等回合完成 + 译文回来(真实免登录翻译 2–5s/段,批量)。等待逻辑在 Node 里,shell 不内嵌 JS。
node "$ROOT/checks/dsh-demo/wait-cards.js" "$WS" 50000 > "$OUT/wait.log" 2>&1
node "$ROOT/checks/dsh-demo/facts.js" "$WS" > "$OUT/facts.json" 2>/dev/null
python3 - "$OUT/facts.json" "$OUT/tui.txt" "$OUT/cards.json" <<'PYEOF' > /dev/null
import json, sys, pathlib
f = json.loads(pathlib.Path(sys.argv[1]).read_text())
pathlib.Path(sys.argv[2]).write_text(f.get("bodyText", ""))
pathlib.Path(sys.argv[3]).write_text(json.dumps({"tag": f.get("tags"), "paras": f.get("paras")}, ensure_ascii=False, indent=1))
PYEOF

# --- 5. 断言:全部读 facts.json,shell 里只有简单比较 ---
F="$OUT/facts.json"
check "回合完成(模型请求到了假上游)" '[ -f "$OUT/requests.log" ] && [ "$(wc -l < "$OUT/requests.log")" -ge 1 ]'
check "facts 可读(页面里取到事实)" '[ -s "$F" ] && jq -e . "$F" >/dev/null 2>&1'
check "译文卡出现在界面里" '[ "$(jq -r ".cards // 0" "$F")" -ge 1 ]'
check "卡片来自 turnTail(标签 turn1)" 'jq -e ".tags | index(\"turn1\") != null" "$F" >/dev/null'
check "正文段落被译成中文(卡片里有汉字)" 'jq -e ".hanInCards == true" "$F" >/dev/null'
check "思考段落也被译(reasoning 段存在)" 'jq -e ".paras | map(.kind) | index(\"reasoning\") != null" "$F" >/dev/null'
check "代码块没被塞进译文卡(translate_code 默认关)" '! grep -q "keep_me_intact" "$OUT/cards.json"'
check "原文仍在(纯显示,不替换)" 'grep -q "The build finished without errors" "$OUT/tui.txt"'
check "页面拿到了网关地址(Node 半经 index 注入表发来)" 'jq -e ".gateway == \"http://127.0.0.1:$GW\"" "$F" >/dev/null'
# 网关每次翻译都记一行进 records.jsonl(带 rid);rid 前缀 dsh- 能把请求归到这个插件
check "网关收到了插件的翻译请求(rid 前缀 dsh-)" 'grep -q "\"rid\":\"dsh-" "$OUT/records/records.jsonl"'
check "纯函数挂载在页面上(供离线检查)" 'jq -e ".pureFns == true" "$F" >/dev/null'
check "界面里没有插件异常" '! grep -qi "Uncaught.*bsc\\|bsc.dsh.*failed" "$OUT/chrome.log"'
node "$ROOT/checks/dsh-demo/kit-test.js" "$ROOT/packages/dsh-bilingual/client.js" > "$OUT/pure.log" 2>&1
check "纯函数(切段 / 预筛 / 截断)" 'grep -q "12/12 passed" "$OUT/pure.log"'

log "PASS=$PASS FAIL=$FAIL  (产物: $OUT)"
kill "$CHROME_PID" 2>/dev/null; wait "$CHROME_PID" 2>/dev/null
# 整组退出后按「本次新增」清理 Chrome 辅助进程(差集,不碰用户自己的 Chrome)
for p in $(pgrep -f 'GoogleUpdater|Google Chrome.app/Contents/Frameworks/Google Chrome Framework.*crashpad_handler' 2>/dev/null); do
  case " $HELPERS " in *" $p "*) ;; *) kill "$p" 2>/dev/null ;; esac
done
[ "$FAIL" -eq 0 ] && echo "DSH-DEMO OK" || echo "DSH-DEMO FAILED"
exit "$FAIL"
