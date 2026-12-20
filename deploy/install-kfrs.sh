#!/usr/bin/env bash
set -euo pipefail

repository=https://github.com/IsKenKenYa/KenFutRemote
raw_base=https://raw.githubusercontent.com/IsKenKenYa/KenFutRemote/main/deploy
docker_dir=/opt/kfrs
service_unit=/etc/systemd/system/kfrs.service
server_bin=/usr/local/bin/kfrs
container_data=/var/lib/kfrs
web_admin_dir=/usr/share/kfrs/web-admin/dist

usage() {
    printf '%s\n' \
        'Usage: install-kfrs.sh [install|status|logs|info|reset-password|uninstall] [options]' \
        '  --mode systemd|docker   Default: systemd on a new host' \
        '  --image IMAGE          Docker image to pull in docker mode (default: iskenkenya/kenfutremote-server:dev)' \
        '  --bin PATH             Install a local kfrs binary' \
        '  --url HTTPS_URL        Install a kfrs binary or release tar.gz from this URL' \
        '  --public-host HOST     Publish this IP address or domain' \
        '  -- ADMIN_ARGS          Forward arguments to info or reset-password'
}

die() {
    printf 'kfrs: %s\n' "$*" >&2
    exit 1
}

download() {
    curl --fail --silent --show-error --location --proto '=https' --retry 3 "$@"
}

compose() {
    env -u PUBLIC_HOST docker compose --project-directory "$docker_dir" \
        --env-file "$env_file" -f "$docker_dir/docker-compose.yml" "$@"
}

admin() {
    if [[ $mode == docker ]]; then
        compose exec -T kfrs kfrs admin "$1" --data-dir "$container_data" "${@:2}"
    else
        runuser -u kfrs -- "$server_bin" admin "$1" --data-dir "$data_dir" "${@:2}"
    fi
}

stage_binary() {
    if [[ -n $bin ]]; then
        install -m 0755 "$bin" "$stage/kfrs"
        return
    fi
    if [[ -z $url ]]; then
        local release tag archive checksum
        release=$(download -o /dev/null -w '%{url_effective}' "$repository/releases/latest")
        tag=${release##*/}
        [[ $tag =~ ^v[[:alnum:]_.-]+$ ]] || die 'No tagged release found. Use --bin or --url.'
        archive="kfrs-$tag-linux-$arch.tar.gz"
        url="$repository/releases/download/$tag/$archive"
        download -o "$stage/SHA256SUMS.txt" "$repository/releases/download/$tag/SHA256SUMS.txt"
        checksum=$(awk -v asset="$archive" '$2 == asset {print $1}' "$stage/SHA256SUMS.txt")
        [[ $checksum =~ ^[[:xdigit:]]{64}$ ]] || die "Missing checksum for $archive."
        download -o "$stage/download" "$url"
        printf '%s  %s\n' "$checksum" "$stage/download" | sha256sum --check --status ||
            die "Checksum mismatch for $archive."
        bundled=true
    else
        download -o "$stage/download" "$url"
    fi
    if [[ $bundled == true ]]; then
        archive_entries=$(tar -tzf "$stage/download")
    elif ! archive_entries=$(tar -tzf "$stage/download" 2>/dev/null); then
        install -m 0755 "$stage/download" "$stage/kfrs"
        return
    fi

    local binary_member
    binary_member=$(archive_member kfrs)
    [[ -n $binary_member ]] || die 'Release archive is missing kfrs.'
    tar -xOzf "$stage/download" "$binary_member" > "$stage/kfrs"
    chmod 0755 "$stage/kfrs"
}

archive_member() {
    local name=$1
    case $'\n'"$archive_entries"$'\n' in
        *$'\n'"$name"$'\n'*) printf '%s\n' "$name" ;;
        *$'\n'"./$name"$'\n'*) printf './%s\n' "$name" ;;
    esac
}

stage_web_admin() {
    local script_source=${BASH_SOURCE[0]:-} script_dir archive_index
    local dist=$stage/web-admin/dist
    archive_index=$(archive_member web-admin/dist/index.html)
    if [[ -n $archive_index ]]; then
        awk -v prefix="${archive_index%index.html}" 'index($0, prefix) == 1' \
            <<< "$archive_entries" > "$stage/web-admin-members"
        tar -xzf "$stage/download" -C "$stage" --no-same-owner --no-same-permissions \
            -T "$stage/web-admin-members"
    elif [[ -f $script_source ]] && script_dir=$(dirname -- "$script_source") &&
        [[ -f $script_dir/../web-admin/dist/index.html ]]; then
        mkdir -p "$dist"
        cp -R "$script_dir/../web-admin/dist/." "$dist/"
    else
        printf '%s\n' 'No web admin assets in the release or local checkout.' >&2
        return
    fi
    [[ -f $dist/index.html ]] || die 'Web admin assets are missing index.html.'
    find "$dist" -type d -exec chmod 0755 {} +
    find "$dist" -type f -exec chmod 0644 {} +
}

stage_template() {
    local name=$1
    local script_source=${BASH_SOURCE[0]:-} script_dir member
    member=$(archive_member "$name")
    if [[ -n $member ]]; then
        tar -xOzf "$stage/download" "$member" > "$stage/$name"
    elif [[ $bundled == true ]]; then
        die "Release archive is missing $name."
    elif [[ -f $script_source ]] && script_dir=$(dirname -- "$script_source") &&
        [[ -f $script_dir/$name ]]; then
        install -m 0644 "$script_dir/$name" "$stage/$name"
    else
        download -o "$stage/$name" "$raw_base/$name"
    fi
}

configure() {
    if [[ -z $public_host && -f $env_file ]]; then
        return
    fi
    if [[ -z $public_host ]]; then
        public_host=$(download --max-time 10 https://api64.ipify.org) ||
            die 'Public IP detection failed. Run install again with --public-host.'
    fi
    [[ $public_host =~ ^[[:alnum:]:._-]+$ ]] ||
        die 'Supply a hostname or IP address without a URL scheme or brackets.'
    if [[ -f $env_file && -f $data_dir/kfrs-tls.pem ]]; then
        local saved_host
        saved_host=$(awk '/^PUBLIC_HOST=/ {sub(/^PUBLIC_HOST=/, ""); print}' "$env_file")
        [[ $saved_host == "$public_host" ]] ||
            printf '%s\n' 'kfrs will automatically reissue its self-signed TLS certificate for the new PUBLIC_HOST on restart.' >&2
    fi
    {
        if [[ -f $env_file ]]; then
            awk '!/^(PUBLIC_HOST|KFR_IMAGE)=/' "$env_file"
        else
            printf '%s\n' 'KFR_TLS_AUTO=true' 'KFR_RELAY_MAX_MBPS_PER_SESSION=200' 'KFR_EASYTIER_PEERS='
            if [[ $mode == docker && -n ${bin}${url} ]]; then
                printf '%s\n' 'KFR_BUILD_CONTEXT=./image' 'KFR_DOCKERFILE=Dockerfile' \
                    'KFR_BUILD_TARGET=release-runtime'
            fi
        fi
        if [[ $mode == docker && -z ${bin}${url} ]]; then
            printf 'KFR_IMAGE=%s\n' "$image"
        fi
        printf 'PUBLIC_HOST=%s\n' "$public_host"
    } > "$stage/kfrs.env"
    mv -f "$stage/kfrs.env" "$env_file"
}

install_systemd() {
    local web_admin_args=''
    if ! id kfrs >/dev/null 2>&1; then
        useradd --system --user-group --home-dir "$data_dir" --no-create-home \
            --shell /usr/sbin/nologin kfrs
    fi
    mkdir -p "$(dirname "$server_bin")"
    install -m 0755 "$stage/kfrs" "$server_bin.install"
    mv -f "$server_bin.install" "$server_bin"
    if [[ -f $stage/web-admin/dist/index.html ]]; then
        install -d -m 0755 "$web_admin_dir"
        cp -Rp "$stage/web-admin/dist/." "$web_admin_dir/"
        web_admin_args=" --web-admin-dir $web_admin_dir"
    fi
    printf '%s\n' \
        '[Unit]' 'Description=KenFutRemote server' \
        'After=network-online.target' 'Wants=network-online.target' '' \
        '[Service]' 'Type=exec' 'User=kfrs' 'Group=kfrs' \
        'Environment=KFR_HIDE_INITIAL_PASSWORD=true' "EnvironmentFile=$env_file" \
        'StateDirectory=kfrs' 'StateDirectoryMode=0700' \
        'WorkingDirectory=/var/lib/kfrs' "ExecStart=$server_bin serve --data-dir $data_dir$web_admin_args" \
        'Restart=on-failure' 'RestartSec=2s' 'NoNewPrivileges=true' '' \
        '[Install]' 'WantedBy=multi-user.target' > "$stage/kfrs.service"
    install -m 0644 "$stage/kfrs.service" "$service_unit.install"
    mv -f "$service_unit.install" "$service_unit"
    systemctl daemon-reload
    systemctl enable kfrs.service
    systemctl restart kfrs.service
}

install_docker() {
    install -d -m 0700 -o 10001 -g 10001 "$data_dir"
    install -m 0644 "$stage/docker-compose.yml" "$docker_dir/docker-compose.yml"
    if [[ -n ${bin}${url} ]]; then
        local dist=$docker_dir/image/web-admin/dist
        install -d -m 0700 "$docker_dir/image"
        install -d -m 0755 "$dist"
        if [[ -f $stage/web-admin/dist/index.html ]]; then
            cp -Rp "$stage/web-admin/dist/." "$dist/"
        fi
        install -m 0755 "$stage/kfrs" "$docker_dir/image/kfrs"
        install -m 0644 "$stage/Dockerfile" "$docker_dir/image/Dockerfile"
        KFR_BUILD_CONTEXT=./image KFR_DOCKERFILE=Dockerfile KFR_BUILD_TARGET=release-runtime \
            compose up -d --build
    else
        compose pull
        compose up -d --no-build
    fi
}

wait_for_server() {
    local attempt scheme
    for ((attempt=0; attempt<30; attempt++)); do
        for scheme in https http; do
            if curl --fail --silent --insecure --noproxy '*' --max-time 1 \
                "$scheme://localhost:21114/healthz" >/dev/null; then
                return
            fi
        done
        sleep 1
    done
    die 'The server did not become ready. Run the logs subcommand for details.'
}

install_server() (
    local first_install=false summary initial_password
    [[ -f $data_dir/kfrs.sqlite3 ]] || first_install=true
    install -d -m 0700 "$config_dir"
    stage=$(mktemp -d "$config_dir/.install.XXXXXXXX")
    trap 'rm -rf -- "$stage"' EXIT
    if [[ $mode == docker && -z ${bin}${url} ]]; then
        stage_template docker-compose.yml
    else
        stage_binary
        stage_web_admin
        "$stage/kfrs" --version
        if [[ $mode == docker ]]; then
            stage_template Dockerfile
            stage_template docker-compose.yml
        fi
    fi
    configure
    if [[ $mode == docker ]]; then
        install_docker
    else
        install_systemd
    fi
    wait_for_server
    summary=$(admin info)
    if [[ $first_install == true ]] &&
        ! grep -qE '^[[:space:]]*(export[[:space:]]+)?KFR_ADMIN_PASSWORD[[:space:]]*=' "$env_file"; then
        initial_password=$(admin reset-password)
    fi
    printf '\n%s\n\nMode: %s\nData: %s\nAllow inbound 21114–21117/tcp, 21116/udp and 21118/udp in your firewall.\n' \
        "$summary" "$mode" "$data_dir"
    if [[ -n ${initial_password:-} ]]; then
        printf '\nFirst install: %s\n' "$initial_password"
    fi
)

uninstall_server() {
    if [[ $mode == docker && -f $docker_dir/docker-compose.yml ]]; then
        compose down
        rm -f "$docker_dir/docker-compose.yml" "$docker_dir/image/Dockerfile" "$docker_dir/image/kfrs"
    elif [[ $mode == systemd && -f $service_unit ]]; then
        systemctl disable --now kfrs.service
        rm -f "$service_unit" "$server_bin"
        systemctl daemon-reload
    fi
    printf 'Data and configuration kept in %s and %s.\n' "$data_dir" "$env_file"
}

main() {
    local command=install mode='' bin='' url='' public_host=${PUBLIC_HOST:-}
    local image=${KFR_IMAGE:-iskenkenya/kenfutremote-server:dev}
    local arch config_dir data_dir env_file stage bundled=false archive_entries=''
    local -a admin_args=()
    case ${1:-} in
        install|status|logs|info|reset-password|uninstall) command=$1; shift ;;
    esac
    while (($#)); do
        case $1 in
            --help|-h) usage; return ;;
            --mode|--image|--bin|--url|--public-host)
                (($# >= 2)) && [[ -n $2 ]] || die "Missing value for $1."
                case $1 in
                    --mode) mode=$2 ;;
                    --image) image=$2 ;;
                    --bin) bin=$2 ;;
                    --url) url=$2 ;;
                    --public-host) public_host=$2 ;;
                esac
                shift 2 ;;
            --) shift; admin_args=("$@"); break ;;
            *) die "Unknown argument $1. Run --help for usage." ;;
        esac
    done
    [[ -z $bin || -z $url ]] || die 'Choose one of --bin and --url.'
    [[ $(uname -s) == Linux ]] || die 'Run this installer on Linux.'
    arch=$(uname -m)
    case $arch in
        x86_64|aarch64) ;;
        *) die "Unsupported Linux architecture: $arch." ;;
    esac
    ((EUID == 0)) || die 'Run this installer with sudo.'
    umask 077
    if [[ $command == install || $command == uninstall ]]; then
        exec 9>/run/lock/kfrs-install.lock
        flock -n 9 || die 'Another kfrs installation or removal is in progress.'
    fi
    if [[ -z $mode ]]; then
        mode=systemd
        if [[ -f $docker_dir/docker-compose.yml && ! -f $service_unit ]]; then
            mode=docker
        fi
    fi
    case $mode in
        systemd) config_dir=/etc/kfrs; data_dir=/var/lib/kfrs; env_file=$config_dir/kfrs.env ;;
        docker) config_dir=$docker_dir; data_dir=$docker_dir/data; env_file=$config_dir/.env ;;
        *) die 'Use --mode systemd or --mode docker.' ;;
    esac
    if [[ $command == install ]]; then
        if [[ $mode == docker && -f $service_unit ]] ||
            [[ $mode == systemd && -f $docker_dir/docker-compose.yml ]]; then
            die 'Uninstall the current service before switching deployment modes.'
        fi
    fi
    if [[ $mode == docker ]]; then
        docker compose version >/dev/null || die 'Install Docker and the Compose plugin.'
    fi
    case "$command:$mode" in
        install:*) install_server ;;
        uninstall:*) uninstall_server ;;
        status:systemd) systemctl status --no-pager kfrs.service ;;
        status:docker) compose ps ;;
        logs:systemd) journalctl -u kfrs.service -n 100 -f ;;
        logs:docker) compose logs --tail 100 -f kfrs ;;
        info:*|reset-password:*) admin "$command" "${admin_args[@]}" ;;
    esac
}

# 此调用在整个脚本读完后才执行，避免下载中断时开始安装。
main "$@"
