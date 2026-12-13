#!/usr/bin/env bash
set -euo pipefail

repo_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
bin_dir="$HOME/.cache/kfr-assembly/bin"
check=false
with_host=false
target=
os=$(uname -s)
case "$os/$(uname -m)" in
    Darwin/arm64) native_target=macos-arm64 ;;
    Darwin/x86_64) native_target=macos-x64 ;;
    MINGW*/x86_64|MSYS*/x86_64|CYGWIN*/x86_64) native_target=windows-x64 ;;
    Linux/x86_64) native_target=linux-x64 ;;
    *) native_target= ;;
esac

usage() {
    printf 'Usage: %s [--check] [--target macos-arm64|macos-x64|windows-x64|linux-x64] [--output-dir dir] [--with-host]\n' "$0" >&2
    exit 2
}

while (( $# )); do
    case "$1" in
        --check) check=true; shift ;;
        --with-host) with_host=true; shift ;;
        --target|--output-dir)
            [[ -n "${2:-}" && "$2" != --* ]] || usage
            if [[ "$1" == --target ]]; then target=$2; else bin_dir=$2; fi
            shift 2
            ;;
        *) usage ;;
    esac
done
target=${target:-$native_target}
binary="easytier-core"
files=("$binary")
case "$target" in
    macos-arm64|macos-x64|linux-x64) ;;
    windows-x64)
        binary="easytier-core.exe"
        # 进程启动时需要 Packet.dll，因此先安装 DLL。
        files=(Packet.dll "$binary")
        ;;
    *) printf 'Unsupported target: %s\n' "${target:-$os/$(uname -m)}" >&2; usage ;;
esac

check_component() {
    local label=$1 file
    shift
    for file in "$@"; do
        [[ -f "$file" && ( "$target" == windows-x64 || -x "$file" ) ]] || continue
        if [[ "$label" == EasyTier && "$target" == windows-x64 && ! -f "$(dirname -- "$file")/Packet.dll" ]]; then
            continue
        fi
        printf '%s installed: %s\n' "$label" "$file"
        return
    done
    printf '%s missing\n' "$label"
}

if $check; then
    easytier=("$bin_dir/$binary")
    hosts=("")
    standard_hosts=("")
    case "$target" in
        macos-*)
            contents="$repo_dir/apps/macos/.build/KenFutRemote.app/Contents"
            easytier+=("$contents/Resources/sidecars/$binary" "$contents/MacOS/$binary" "$contents/Resources/$binary"
                "/opt/homebrew/bin/$binary" "/usr/local/bin/$binary" "/usr/bin/$binary")
            hosts=("$bin_dir/apollo/Sunshine.app/Contents/MacOS/Sunshine"
                "$bin_dir/apollo/Sunshine.app/Contents/MacOS/sunshine" "$bin_dir/apollo/sunshine" "$bin_dir/sunshine"
                "$contents/Resources/sidecars/apollo/Sunshine.app/Contents/MacOS/Sunshine"
                "$contents/Resources/sidecars/apollo/Sunshine.app/Contents/MacOS/sunshine"
                "$contents/Resources/sidecars/apollo/sunshine" "$contents/Resources/sidecars/sunshine"
                "$contents/MacOS/apollo" "$contents/MacOS/sunshine" "$contents/Resources/apollo" "$contents/Resources/sunshine")
            standard_hosts=(/Applications/Sunshine.app/Contents/MacOS/Sunshine /Applications/Sunshine.app/Contents/MacOS/sunshine
                /opt/homebrew/bin/sunshine /usr/local/bin/sunshine)
            ;;
        windows-x64)
            easytier+=("${ProgramFiles:-C:/Program Files}/EasyTier/$binary")
            hosts=("$bin_dir/apollo/apollo.exe" "$bin_dir/apollo/sunshine.exe" "$bin_dir/apollo.exe" "$bin_dir/sunshine.exe")
            standard_hosts=("${ProgramFiles:-C:/Program Files}/Apollo/sunshine.exe" "${ProgramFiles:-C:/Program Files}/Sunshine/sunshine.exe")
            ;;
        linux-x64)
            easytier+=("/usr/local/bin/$binary" "/usr/bin/$binary")
            hosts=("$bin_dir/apollo/sunshine" "$bin_dir/sunshine")
            standard_hosts=(/usr/local/bin/sunshine /usr/bin/sunshine)
            ;;
    esac
    if [[ "$target" == "$native_target" ]]; then
        easytier+=("$(type -P "$binary" || true)")
    fi
    if [[ -n "${KFR_EASYTIER_BIN:-}" ]]; then easytier=("$KFR_EASYTIER_BIN"); fi
    if [[ -n "${KFR_APOLLO_BIN:-}" ]]; then hosts=("$KFR_APOLLO_BIN"); standard_hosts=(""); fi
    check_component EasyTier "${easytier[@]}"
    check_component Apollo/Sunshine "${hosts[@]}" "${standard_hosts[@]}"
    exit 0
fi

if $with_host; then
    case "$target/$os" in
        macos-*/Darwin|windows-x64/*) ;;
        macos-*/*) printf 'Extracting Sunshine DMG requires macOS (hdiutil).\n' >&2; exit 1 ;;
        *) printf 'No verified Sunshine runtime for %s.\n' "$target" >&2; exit 1 ;;
    esac
fi

mkdir -p -- "$bin_dir"
bin_dir=$(cd -- "$bin_dir" && pwd)
stage=$(mktemp -d "$bin_dir/.assembly.XXXXXXXX")
mount=
cleanup() {
    if [[ -n "$mount" ]] && ! hdiutil detach "$mount" >/dev/null 2>&1 && ! rmdir -- "$mount"; then
        printf 'Unable to detach Sunshine disk image at %s\n' "$mount" >&2
        return 1
    fi
    rm -rf -- "$stage"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

download() {
    local component=$1 destination=$2 platform name url sha256 actual
    while IFS=$'\t' read -r platform name url sha256; do
        sha256=${sha256%$'\r'}
        [[ "$platform" == "$target" && "$name" == "$component" ]] || continue
        curl --fail --silent --show-error --location --connect-timeout 15 --max-time 300 --output "$destination" "$url"
        if command -v sha256sum >/dev/null; then
            actual=$(sha256sum < "$destination")
        else
            actual=$(shasum -a 256 < "$destination")
        fi
        if [[ "${actual%% *}" != "$sha256" ]]; then
            printf '%s archive checksum mismatch\n' "$component" >&2
            return 1
        fi
        return
    done < "$repo_dir/config/kfr-assembly-releases.tsv"
    printf 'No verified %s release for %s\n' "$component" "$target" >&2
    return 1
}

extract_zip() {
    local archive=$1 dest=$2
    mkdir -p -- "$dest"
    if command -v unzip >/dev/null; then
        unzip -q "$archive" -d "$dest"
    elif command -v python3 >/dev/null; then
        python3 -m zipfile -e "$archive" "$dest"
    elif command -v powershell.exe >/dev/null; then
        local win_archive=$archive win_dest=$dest
        if command -v cygpath >/dev/null; then
            win_archive=$(cygpath -w "$archive")
            win_dest=$(cygpath -w "$dest")
        fi
        win_archive=${win_archive//\'/\'\'}
        win_dest=${win_dest//\'/\'\'}
        powershell.exe -NoProfile -NonInteractive -Command \
            "Expand-Archive -LiteralPath '$win_archive' -DestinationPath '$win_dest' -Force"
    else
        printf 'No zip extractor (unzip, python3, powershell) available for %s\n' "$archive" >&2
        return 1
    fi
}

download easytier "$stage/easytier.zip"
case "$target" in
    macos-arm64) archive_dir="easytier-macos-aarch64" ;;
    *) archive_dir="easytier-${target%-x64}-x86_64" ;;
esac
extract_zip "$stage/easytier.zip" "$stage/easytier"
for file in "${files[@]}"; do
    [[ -f "$stage/easytier/$archive_dir/$file" ]]
    mv -- "$stage/easytier/$archive_dir/$file" "$stage/$file"
done
chmod 755 "$stage/$binary"

if $with_host; then
    if [[ "$target" == windows-x64 && ! -f "$bin_dir/apollo/sunshine.exe" ]]; then
        download apollo "$stage/sunshine.zip"
        extract_zip "$stage/sunshine.zip" "$stage/host"
        runtime="$stage/host"
        if [[ ! -f "$runtime/sunshine.exe" ]]; then
            entries=("$runtime"/*)
            [[ "${#entries[@]}" -eq 1 && -d "${entries[0]}" ]]
            runtime=${entries[0]}
        fi
        [[ -f "$runtime/sunshine.exe" && -d "$runtime/assets" ]]
        if [[ -d "$bin_dir/apollo" ]]; then rmdir "$bin_dir/apollo"; fi
        mv -- "$runtime" "$bin_dir/apollo"
        printf 'Installed: %s\n' "$bin_dir/apollo/sunshine.exe"
    elif [[ "$target" == macos-* && ! -x "$bin_dir/apollo/Sunshine.app/Contents/MacOS/Sunshine" &&
            ! -x "$bin_dir/apollo/Sunshine.app/Contents/MacOS/sunshine" ]]; then
        download apollo "$stage/sunshine.dmg"
        mkdir -- "$stage/mount"
        mount="$stage/mount"
        hdiutil attach -nobrowse -readonly -mountpoint "$mount" "$stage/sunshine.dmg"
        ditto "$mount/Sunshine.app" "$stage/Sunshine.app"
        hdiutil detach "$mount"
        mount=
        [[ -x "$stage/Sunshine.app/Contents/MacOS/Sunshine" ]]
        mkdir -p -- "$bin_dir/apollo"
        [[ ! -e "$bin_dir/apollo/Sunshine.app" ]]
        mv -- "$stage/Sunshine.app" "$bin_dir/apollo/"
        printf 'Installed: %s\n' "$bin_dir/apollo/Sunshine.app"
    fi
fi

for file in "${files[@]}"; do
    mv -f -- "$stage/$file" "$bin_dir/$file"
    printf 'Installed: %s\n' "$bin_dir/$file"
done
