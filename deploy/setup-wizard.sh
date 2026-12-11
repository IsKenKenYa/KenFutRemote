#!/usr/bin/env bash
set -euo pipefail

main() {
    local script_source=${BASH_SOURCE[0]:-} script_dir
    if [[ -f $script_source ]] && script_dir=$(dirname -- "$script_source") &&
        [[ -f $script_dir/install-kfrs.sh ]]; then
        exec bash "$script_dir/install-kfrs.sh" install --mode docker "$@"
    fi
    curl --fail --silent --show-error --location --proto '=https' \
        https://raw.githubusercontent.com/IsKenKenYa/KenFutRemote/main/deploy/install-kfrs.sh |
        bash -s -- install --mode docker "$@"
}

main "$@"
