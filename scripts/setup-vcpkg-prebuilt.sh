#!/usr/bin/env bash
set -euo pipefail

readonly VCPKG_COMMIT_ID=9e593bb18ea69cc5095e012465dcd675a822ed0d
readonly LIBYUV_COMMIT_ID=0faf8dd0e004520a61a603a4d2996d5ecc80dc3f
engine_dir=$(cd "$(dirname "${BASH_SOURCE[0]}")/../engine/rustdesk" && pwd)
host_os=$(uname -s)
host_arch=$(uname -m)
vcpkg_root=${VCPKG_ROOT:-"$HOME/.cache/kfr-vcpkg"}
mkdir -p "$vcpkg_root"
vcpkg_root=$(cd "$vcpkg_root" && pwd)

fetch_revision() {
    local directory=$1 url=$2 revision=$3
    if [[ ! -e "$directory/.git" ]]; then
        git init -q "$directory"
    fi
    if [[ $(git -C "$directory" rev-parse --verify HEAD 2>/dev/null || true) != "$revision" ]]; then
        git -C "$directory" fetch --depth 1 "$url" "$revision"
        git -C "$directory" checkout --detach FETCH_HEAD
    fi
}

install_macos_bottles() {
    local prefix="$vcpkg_root/installed/arm64-osx"
    local formula archive formula_prefix header
    local -a missing=()
    command -v brew >/dev/null || { printf '请先安装 arm64 Homebrew。\n' >&2; return 1; }
    # pkg-config 由 Homebrew 的 pkgconf 提供。
    for formula in libvpx aom opus jpeg-turbo llvm nasm cmake pkgconf; do
        if ! brew list --versions "$formula" >/dev/null; then
            missing+=("$formula")
        fi
    done
    if [[ ${#missing[@]} -gt 0 ]]; then
        HOMEBREW_NO_AUTO_UPDATE=1 HOMEBREW_NO_INSTALL_CONFIRMATION=1 brew install --force-bottle "${missing[@]}"
    fi
    local libclang_path
    libclang_path="$(brew --prefix llvm)/lib"
    export LIBCLANG_PATH="$libclang_path"

    mkdir -p "$prefix/lib" "$prefix/include"
    for formula in libvpx aom opus jpeg-turbo; do
        formula_prefix=$(brew --prefix "$formula")
        case "$formula" in
            libvpx) archive=libvpx.a ;;
            aom) archive=libaom.a ;;
            opus) archive=libopus.a ;;
            jpeg-turbo) archive=libjpeg.a ;;
        esac
        if [[ ! -f "$formula_prefix/lib/$archive" ]]; then
            printf '%s 缺少静态库 %s。\n' "$formula" "$archive" >&2
            return 1
        fi
        [[ -e "$prefix/lib/$archive" ]] || ln -sfn "$formula_prefix/lib/$archive" "$prefix/lib/$archive"
        for header in "$formula_prefix/include/"*; do
            [[ -e "$prefix/include/${header##*/}" ]] || ln -sfn "$header" "$prefix/include/${header##*/}"
        done
    done
    # Homebrew 的 aom 静态库启用了 libvmaf，合并进 libaom.a 以避免下游链接缺符号。
    local vmaf_archive
    vmaf_archive="$(brew --prefix libvmaf)/lib/libvmaf.a"
    if [[ -f "$vmaf_archive" ]]; then
        rm -f "$prefix/lib/libaom.a"
        libtool -static -o "$prefix/lib/libaom.a" "$(brew --prefix aom)/lib/libaom.a" "$vmaf_archive"
    fi
    formula_prefix=$(brew --prefix jpeg-turbo)
    [[ -e "$prefix/lib/libturbojpeg.a" ]] || ln -sfn "$formula_prefix/lib/libturbojpeg.a" "$prefix/lib/libturbojpeg.a"

    if [[ ! -f "$prefix/lib/libyuv.a" || ! -f "$prefix/include/libyuv.h" ]]; then
        local source="$vcpkg_root/libyuv" build="$vcpkg_root/libyuv-build" cmake
        local created_source=0 created_build=0
        [[ -e "$source" ]] || created_source=1
        [[ -e "$build" ]] || created_build=1
        cmake="$(brew --prefix cmake)/bin/cmake"
        fetch_revision "$source" https://chromium.googlesource.com/libyuv/libyuv "$LIBYUV_COMMIT_ID"
        "$cmake" -S "$source" -B "$build" -DCMAKE_BUILD_TYPE=Release \
            -DCMAKE_OSX_ARCHITECTURES=arm64 -DCMAKE_POLICY_VERSION_MINIMUM=3.10 \
            -DCMAKE_DISABLE_FIND_PACKAGE_JPEG=ON
        "$cmake" --build "$build" --target yuv --parallel 2
        cp -R "$source/include/." "$prefix/include/"
        cp "$build/libyuv.a" "$prefix/lib/"
        # 仅清理本次运行新建的临时源码与构建目录，保留安装前已存在的目录。
        if [[ $created_source -eq 1 ]]; then rm -rf "$source"; fi
        if [[ $created_build -eq 1 ]]; then rm -rf "$build"; fi
    fi
}

install_vcpkg_manifest() {
    local triplet executable=vcpkg bootstrap=bootstrap-vcpkg cache_dir
    case "$host_os:$host_arch" in
        Linux:x86_64) triplet=x64-linux ;;
        Linux:aarch64|Linux:arm64) triplet=arm64-linux ;;
        Darwin:x86_64) triplet=x64-osx ;;
        Darwin:arm64) triplet=arm64-osx ;;
        MINGW*:x86_64|MSYS*:x86_64|CYGWIN*:x86_64) triplet=x64-windows-static ;;
        MINGW*:aarch64|MINGW*:arm64|MSYS*:aarch64|MSYS*:arm64|CYGWIN*:aarch64|CYGWIN*:arm64)
            triplet=arm64-windows-static ;;
        *) printf '当前平台不受支持：%s %s\n' "$host_os" "$host_arch" >&2; return 1 ;;
    esac
    if [[ "$triplet" == *-windows-static ]]; then
        vcpkg_root=$(cygpath -m "$vcpkg_root")
        executable=vcpkg.exe
    fi
    fetch_revision "$vcpkg_root" https://github.com/microsoft/vcpkg.git "$VCPKG_COMMIT_ID"
    if [[ "$triplet" == *-windows-static ]]; then
        # 固定提交后的引导程序会检查并复用版本匹配的二进制文件。
        (cd "$vcpkg_root" && MSYS2_ARG_CONV_EXCL='*' cmd.exe /d /c "$bootstrap.bat" -disableMetrics)
    else
        "$vcpkg_root/$bootstrap.sh" -disableMetrics
    fi

    cache_dir=${VCPKG_BINARY_CACHE_DIR:-"$vcpkg_root/binary-cache"}
    mkdir -p "$cache_dir"
    cache_dir=$(cd "$cache_dir" && pwd)
    if [[ "$triplet" == *-windows-static ]]; then
        cache_dir=$(cygpath -m "$cache_dir")
    fi
    export VCPKG_BINARY_SOURCES="${VCPKG_BINARY_SOURCES:-clear};files,$cache_dir,readwrite"
    (
        cd "$engine_dir"
        "$vcpkg_root/$executable" install --triplet "$triplet" --host-triplet "$triplet" \
            --x-install-root="$vcpkg_root/installed" --clean-after-build
    )
}

if [[ "$host_os:$host_arch" == Darwin:arm64 && "${CI:-}" != true ]]; then
    install_macos_bottles >&2
else
    install_vcpkg_manifest >&2
fi
printf 'export VCPKG_ROOT=%q\n' "$vcpkg_root"
