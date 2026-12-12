#!/usr/bin/env bash
set -euo pipefail

# 服务端无感滚动更新脚本：仅拉取目标镜像、重建容器、验证健康状态并清理悬空旧镜像。
# 全程不输出环境变量、密钥、地址等敏感信息，仅报告脱敏部署状态。

deploy_dir="${CD_DEPLOY_DIR:-/opt/kfrs}"
image="${1:-${KFR_IMAGE:-}}"

if [[ ! -f "$deploy_dir/docker-compose.yml" ]]; then
    echo "cd-update: missing $deploy_dir/docker-compose.yml" >&2
    exit 1
fi

if [[ ! -f "$deploy_dir/.env" ]]; then
    echo "cd-update: missing $deploy_dir/.env (configure PUBLIC_HOST before running CD)" >&2
    exit 1
fi

compose_cmd=(docker compose --project-directory "$deploy_dir" --env-file "$deploy_dir/.env" -f "$deploy_dir/docker-compose.yml")

if [[ -n "$image" ]]; then
    export KFR_IMAGE="$image"
fi

echo "cd-update: pulling container image..."
if ! "${compose_cmd[@]}" pull --quiet >/dev/null 2>&1; then
    echo "cd-update: image pull failed." >&2
    exit 1
fi

echo "cd-update: recreating service..."
if ! "${compose_cmd[@]}" up -d --no-build --remove-orphans >/dev/null 2>&1; then
    echo "cd-update: service recreation failed." >&2
    exit 1
fi

if ! relay_port="$("${compose_cmd[@]}" exec -T kfrs printenv KFR_UDP_RELAY_PORT 2>/dev/null)" ||
    [[ ! "$relay_port" =~ ^[0-9]{1,5}$ ]] ||
    ! "${compose_cmd[@]}" port --protocol udp kfrs "$relay_port" >/dev/null 2>&1; then
    echo "cd-update: the UDP relay port is not published." >&2
    exit 1
fi

echo "cd-update: verifying local healthz..."
ready=false
for _ in $(seq 1 30); do
    for scheme in https http; do
        if curl --fail --silent --insecure --noproxy '*' --max-time 2 \
            "$scheme://127.0.0.1:21114/healthz" >/dev/null 2>&1; then
            ready=true
            break 2
        fi
    done
    sleep 1
done

if [[ "$ready" != "true" ]]; then
    echo "cd-update: health check failed." >&2
    exit 1
fi

docker image prune -f >/dev/null 2>&1 || true
echo "cd-update: deployment healthy."
