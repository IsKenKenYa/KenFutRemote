#!/bin/sh
set -eu

# 控制台访问框含凭据。长期运行的进程仅把 stderr 交给容器日志。
case "${1:-}" in
    -h|--help|-V|--version|--dry-run|--show-access-info) exec /usr/local/bin/kfrs "$@" ;;
    *) exec /usr/local/bin/kfrs "$@" > /dev/null ;;
esac
