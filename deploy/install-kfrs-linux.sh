#!/usr/bin/env bash
set -euo pipefail
umask 077

service=kfrs.service
env_file=/etc/kfrs/kfrs.env
unit_file=/etc/systemd/system/$service
installed_bin=/usr/local/bin/kfrs

usage() {
    printf '%s\n' \
        'Usage: install-kfrs-linux.sh [install] [OPTIONS]' \
        '       install-kfrs-linux.sh status | logs | info | uninstall' \
        '' \
        '  --public-ip IP       Public IPv4 or IPv6 address (required for a new install)' \
        '  --bin PATH           Local Linux kfrs binary (defaults to kfrs beside this script)' \
        '  --url URL            Download a kfrs binary or kfrs-linux-x86_64.tar.gz' \
        '  --invite-code CODE   Allow registration with this code' \
        '  --admin-token TOKEN  Use this token in place of the generated token' \
        '  --data-dir DIR       Data directory (default /var/lib/kfrs)' \
        '' \
        'Run install, info, and uninstall with sudo. Uninstall preserves settings and data.'
}

fail() {
    printf 'Error: %s\n' "$*" >&2
    exit 1
}

require_root() {
    [[ $EUID == 0 ]] || fail "run $action with sudo"
}

read_settings() {
    # 此文件由安装脚本生成，仅 root 可读写，写入格式同时支持 Bash 和 systemd。
    if [[ -f $env_file ]]; then
        # shellcheck source=/dev/null
        source "$env_file"
    fi
}

write_setting() {
    local key=$1 value=$2
    [[ $value != *$'\n'* && $value != *$'\r'* ]] || fail "$key must fit on one line"
    value=${value//\\/\\\\}
    value=${value//\"/\\\"}
    value=${value//\$/\\\$}
    value=${value//\`/\\\`}
    printf '%s="%s"\n' "$key" "$value"
}

case ${1:-install} in
    -h|--help) usage; exit 0 ;;
    install|status|logs|info|uninstall) action=${1:-install}; if [[ $# != 0 ]]; then shift; fi ;;
    --*) action=install ;;
    *) usage >&2; fail 'unknown action' ;;
esac

if [[ $action != install ]]; then
    [[ $# == 0 ]] || fail "$action does not accept options"
fi
case $action in
    status) exec systemctl status "$service" ;;
    logs) exec journalctl -u "$service" -n 100 -f ;;
    info)
        require_root
        [[ -x $installed_bin && -f $env_file ]] || fail 'install kfrs before requesting access details'
        unset KFR_ADMIN_TOKEN KFR_INVITE_CODE KFR_TLS_CERT KFR_TLS_KEY
        set -a
        read_settings
        set +a
        exec runuser -u kfrs -- "$installed_bin" --show-access-info --tls-auto \
            --api-bind "${KFR_BIND_IP}:4432" --relay-bind "${KFR_BIND_IP}:4433" --derp-bind "${KFR_BIND_IP}:8443"
        ;;
    uninstall)
        require_root
        if [[ -f $unit_file ]]; then
            systemctl disable --now "$service"
            rm -- "$unit_file"
            systemctl daemon-reload
        fi
        rm -f -- "$installed_bin"
        printf '%s\n' 'kfrs removed. Settings and data are preserved.'
        exit 0
        ;;
esac

while [[ $# != 0 ]]; do
    case $1 in
        -h|--help) usage; exit 0 ;;
        --public-ip|--bin|--url|--invite-code|--admin-token|--data-dir)
            [[ $# -ge 2 && $2 != --* ]] || fail "$1 requires a value"
            case $1 in
                --public-ip) public_ip=$2 ;;
                --bin) source_bin=$2 ;;
                --url) source_url=$2 ;;
                --invite-code) invite_code=$2 ;;
                --admin-token) admin_token=$2 ;;
                --data-dir) data_dir=$2 ;;
            esac
            shift 2
            ;;
        *) fail "unknown option $1" ;;
    esac
done

require_root
[[ $(uname -s) == Linux ]] || fail 'the installer requires Linux with systemd'
command -v systemctl >/dev/null || fail 'systemctl is required'
command -v curl >/dev/null || fail 'curl is required to download the binary and check HTTPS readiness'
[[ -z ${source_bin+x} || -z ${source_url+x} ]] || fail 'choose one of --bin or --url'
read_settings
public_ip=${public_ip:-${KFR_PUBLIC_IP:-}}
invite_code=${invite_code-${KFR_INVITE_CODE:-}}
admin_token=${admin_token-${KFR_ADMIN_TOKEN:-}}
data_dir=${data_dir:-${KFR_DATA_DIR:-/var/lib/kfrs}}
[[ -n $public_ip ]] || fail 'supply --public-ip with the public IPv4 or IPv6 address'
[[ $data_dir == /* ]] || fail '--data-dir must be an absolute path'
data_dir=$(realpath -m -- "$data_dir")
[[ $data_dir != / ]] || fail '--data-dir must be a dedicated directory'

stage=$(mktemp -d /var/tmp/kfrs-install.XXXXXXXX)
trap 'rm -rf -- "$stage"' EXIT
chmod 0755 "$stage"
if [[ -n ${source_url:-} ]]; then
    curl --fail --silent --show-error --location --output "$stage/download" -- "$source_url"
    if gzip -t "$stage/download" 2>/dev/null; then
        tar -xOzf "$stage/download" -- kfrs > "$stage/kfrs"
    else
        mv -- "$stage/download" "$stage/kfrs"
    fi
    chmod 0755 "$stage/kfrs"
else
    script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
    if [[ -z ${source_bin+x} && ! -f $script_dir/kfrs && -f $installed_bin ]]; then
        source_bin=$installed_bin
    fi
    source_bin=${source_bin:-$script_dir/kfrs}
    [[ -f $source_bin ]] || fail 'place kfrs beside this script or supply --bin or --url'
    install -m 0755 -- "$source_bin" "$stage/kfrs"
fi

if ! id -u kfrs >/dev/null 2>&1; then
    useradd --system --user-group --home-dir /var/lib/kfrs --shell /usr/sbin/nologin kfrs
fi
runuser -u kfrs -- "$stage/kfrs" --mode all --tls-auto --public-ip "$public_ip" --dry-run >/dev/null
if [[ -d $data_dir ]]; then
    if ! runuser -u kfrs -- test -w "$data_dir" || ! runuser -u kfrs -- test -x "$data_dir"; then
        fail 'the existing data directory must be writable and searchable by kfrs'
    fi
else
    install -d -m 0750 -o kfrs -g kfrs -- "$data_dir"
fi

db_path=${data_dir//%/%25}
db_path=${db_path//\?/%3F}
bind_ip=0.0.0.0
health_host=127.0.0.1
if [[ $public_ip == *:* ]]; then
    bind_ip='[::]'
    health_host='[::1]'
fi
{
    write_setting KFR_PUBLIC_IP "$public_ip"
    write_setting KFR_DATA_DIR "$data_dir"
    write_setting KFR_DATABASE_URL "sqlite://$db_path/kfrs.db?mode=rwc"
    write_setting KFR_BIND_IP "$bind_ip"
    if [[ -n $admin_token ]]; then write_setting KFR_ADMIN_TOKEN "$admin_token"; fi
    if [[ -n $invite_code ]]; then write_setting KFR_INVITE_CODE "$invite_code"; fi
} > "$stage/settings"

rw_path=${data_dir//\\/\\\\}
rw_path=${rw_path//\"/\\\"}
rw_path=${rw_path//%/%%}
printf '%s\n' \
    '[Unit]' \
    'Description=KenFutRemote signaling and relay' \
    'After=network-online.target' \
    'Wants=network-online.target' \
    '' \
    '[Service]' \
    'Type=exec' \
    'User=kfrs' \
    'Group=kfrs' \
    "EnvironmentFile=$env_file" \
    "ExecStart=$installed_bin --mode all --api-bind \${KFR_BIND_IP}:4432 --relay-bind \${KFR_BIND_IP}:4433 --derp-bind \${KFR_BIND_IP}:8443 --tls-auto --database-url \${KFR_DATABASE_URL}" \
    'Restart=always' \
    'RestartSec=2s' \
    'StandardOutput=null' \
    'StandardError=journal' \
    'UMask=0077' \
    'NoNewPrivileges=true' \
    'PrivateTmp=true' \
    'PrivateDevices=true' \
    'ProtectHome=read-only' \
    'ProtectSystem=strict' \
    "ReadWritePaths=\"$rw_path\"" \
    'ProtectKernelTunables=true' \
    'ProtectKernelModules=true' \
    'ProtectControlGroups=true' \
    'RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6' \
    '' \
    '[Install]' \
    'WantedBy=multi-user.target' > "$stage/service"

install -d -m 0750 /etc/kfrs
install -m 0600 "$stage/settings" "$env_file"
install -m 0755 "$stage/kfrs" "$installed_bin"
install -m 0644 "$stage/service" "$unit_file"
systemctl daemon-reload
systemctl enable "$service"
systemctl restart "$service"
deadline=$((SECONDS + 15))
until [[ -f $data_dir/tls/kfrs-cert.pem ]] && curl --fail --silent --noproxy '*' \
    --cacert "$data_dir/tls/kfrs-cert.pem" --max-time 2 "https://$health_host:4432/healthz" >/dev/null; do
    (( SECONDS < deadline )) || fail 'kfrs did not become ready; check status and logs'
    sleep 1
done
systemctl is-active --quiet "$service" || fail 'kfrs is not active; check status and logs'

printf '\n%s\n' \
    'kfrs service enabled and started. Run this script with sudo and the info command for access details.' \
    '' \
    'Cloud security group: allow TCP 4432, UDP 4433, TCP 8443.' \
    'ufw:' \
    '  sudo ufw allow 4432/tcp' \
    '  sudo ufw allow 4433/udp' \
    '  sudo ufw allow 8443/tcp' \
    'firewalld:' \
    '  sudo firewall-cmd --permanent --add-port=4432/tcp --add-port=4433/udp --add-port=8443/tcp' \
    '  sudo firewall-cmd --reload'
