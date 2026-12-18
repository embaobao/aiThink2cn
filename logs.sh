#!/usr/bin/env bash
# Bilingual-Sidecar 统一日志入口。实现见 scripts/logs.py。
#
# 各组件写同构的 JSON 行:
#   logs/bsc.log                        Python 内核 + 代理(translate.* / proxy.*)
#   logs/daemon.log                     Orca CDP 守护进程,含页面脚本经心跳传回的事件(page.*)
#   logs/translations.log               旁路模式下 CLI 代理的译文(纯文本,是产物不是日志)
#   ~/.omp/logs/omp.<日期>.<pid>.log    omp 自己的日志;扩展的 bsc.* 行在这里
#
# 用法:
#   ./logs.sh tail [N] [-f]   全部组件最近 N 行(默认 40);-f 实时跟随
#   ./logs.sh errors [N]      只看 warning / error
#   ./logs.sh omp [N]         只看 omp 扩展的 bsc.* 行
#   ./logs.sh rid <请求ID>    一条翻译请求的全链路:宿主 → 内核每一档 → 结果
#   ./logs.sh files           日志文件与大小
#   ./logs.sh search <关键词>  在译过的原文 / 译文里检索(最近的在前;需网关在运行)
set -euo pipefail
ROOT="$(cd "$(dirname "$0")" && pwd)"
PY="$ROOT/.venv/bin/python"
[ -x "$PY" ] || PY="$(command -v python3)"
exec "$PY" "$ROOT/scripts/logs.py" "$@"
