#!/usr/bin/env bash
set -euo pipefail

version=v2.6.4
bin_dir="$HOME/.cache/kfr-assembly/bin"
binary=easytier-core
os=$(uname -s)
arch=$(uname -m)
case "$os" in
    MINGW*|MSYS*|CYGWIN*) binary=easytier-core.exe ;;
esac
files=("$binary")
# Windows 在进程启动时加载 Packet.dll，即使 EasyTier 使用 no-TUN。
if [[ "$binary" == *.exe ]]; then
    files=(Packet.dll "$binary")
fi

case "${1:-}" in
    --check)
        for file in "${files[@]}"; do
            if [[ -f "$bin_dir/$file" && ( "$file" != "$binary" || -x "$bin_dir/$file" ) ]]; then
                printf 'Installed: %s\n' "$bin_dir/$file"
            else
                printf 'Missing: %s\n' "$bin_dir/$file"
            fi
        done
        exit 0
        ;;
    '') ;;
    *) printf 'Usage: %s [--check]\n' "$0" >&2; exit 2 ;;
esac

case "$os/$arch" in
    Darwin/arm64)
        platform=macos-aarch64
        sha256=4be1882d1aa36d31c1d6ba0596f2cf8a097e371f8da124212324b2e0f8df7e4b
        ;;
    Linux/x86_64)
        platform=linux-x86_64
        sha256=61b659eaedba658fa66fe47d17e1426cdd77e5d02fa15fed447bb4357c09dfd6
        ;;
    MINGW*/x86_64|MSYS*/x86_64|CYGWIN*/x86_64)
        platform=windows-x86_64
        sha256=27af91e270e554709b048bd32327fefd2dfce5062ae1e8701af7550c6f525f84
        ;;
    *) printf 'EasyTier archive unavailable for %s/%s\n' "$os" "$arch" >&2; exit 1 ;;
esac

mkdir -p "$bin_dir"
stage=$(mktemp -d "$bin_dir/.easytier.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
archive="easytier-$platform-$version"
curl --fail --silent --show-error --location --output "$stage/$archive.zip" \
    "https://github.com/EasyTier/EasyTier/releases/download/$version/$archive.zip"
if command -v sha256sum >/dev/null; then
    actual=$(sha256sum < "$stage/$archive.zip")
else
    actual=$(shasum -a 256 < "$stage/$archive.zip")
fi
if [[ "${actual%% *}" != "$sha256" ]]; then
    printf 'EasyTier archive checksum mismatch\n' >&2
    exit 1
fi
for file in "${files[@]}"; do
    unzip -p "$stage/$archive.zip" "easytier-$platform/$file" > "$stage/$file"
done
chmod 755 "$stage/$binary"
for file in "${files[@]}"; do
    mv -f -- "$stage/$file" "$bin_dir/$file"
    printf 'Installed: %s\n' "$bin_dir/$file"
done
