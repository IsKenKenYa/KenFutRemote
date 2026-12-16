#!/usr/bin/env bash
set -euo pipefail

repo_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
package_dir="$repo_dir/apps/macos"
bridge_dir="$repo_dir/engine/kfr-rd-bridge"
app_path="$package_dir/.build/KenFutRemote.app"
info_plist="$package_dir/Info.plist"
minimum_macos="$(plutil -extract LSMinimumSystemVersion raw -o - "$info_plist")"

export VCPKG_ROOT="${VCPKG_ROOT:-$HOME/.cache/kfr-vcpkg}"
if [[ ! -d "$VCPKG_ROOT" || -z "$(ls -A "$VCPKG_ROOT")" ]]; then
    "$repo_dir/scripts/setup-vcpkg-prebuilt.sh"
fi
export LIBCLANG_PATH="${LIBCLANG_PATH:-$(brew --prefix llvm)/lib}"
export OPENSSL_STATIC=1
export KFR_BUILD_CHANNEL="${KFR_BUILD_CHANNEL:-dev}"
(cd "$repo_dir" && cargo --config "$bridge_dir/.cargo/config.toml" build --release --manifest-path "$bridge_dir/Cargo.toml" --lib --bin kfr-service)

build_config="${KFR_BUILD_CONFIG:-release}"
swift build -c "$build_config" --package-path "$package_dir" --product KenFutRemoteMac
bin_dir="$(swift build -c "$build_config" --package-path "$package_dir" --show-bin-path)"

staging_dir="$(mktemp -d "$package_dir/.build/kenfutremote-app.XXXXXXXX")"
trap 'rm -rf "$staging_dir"' EXIT
staged_app="$staging_dir/KenFutRemote.app"
contents="$staged_app/Contents"
resources="$contents/Resources"
frameworks="$contents/Frameworks"
icon_plist="$staging_dir/icons.plist"
mkdir -p "$contents/MacOS" "$resources" "$frameworks"
cp "$bin_dir/KenFutRemoteMac" "$contents/MacOS/"
if [[ -f "$bridge_dir/target/release/kfr-service" ]]; then
    cp "$bridge_dir/target/release/kfr-service" "$contents/MacOS/"
fi
cp "$info_plist" "$contents/Info.plist"
mkdir -p "$resources/Brands"
cp "$repo_dir"/assets/icons/brands/*.svg "$resources/Brands/"

sidecar_source="${KFR_SIDECARS_DIR:-$HOME/.cache/kfr-assembly/bin}"
sidecars="$resources/sidecars"
for component in easytier-core apollo sunshine; do
    if [[ -e "$sidecar_source/$component" ]]; then
        mkdir -p "$sidecars"
        ditto "$sidecar_source/$component" "$sidecars/$component"
    fi
done

if [[ ! -f "$bridge_dir/target/release/libkfr_rd_bridge.dylib" ]]; then
    echo "error: expected $bridge_dir/target/release/libkfr_rd_bridge.dylib after cargo build" >&2
    exit 1
fi
cp "$bridge_dir/target/release/libkfr_rd_bridge.dylib" "$frameworks/"
install_name_tool -id @rpath/libkfr_rd_bridge.dylib "$frameworks/libkfr_rd_bridge.dylib"

xcrun actool --compile "$resources" --platform macosx \
    --minimum-deployment-target "$minimum_macos" --app-icon AppIcon \
    --output-partial-info-plist "$icon_plist" "$package_dir/AppIcon.icon"
for key in CFBundleIconName CFBundleIconFile; do
    icon_value="$(plutil -extract "$key" raw -o - "$icon_plist")"
    plutil -insert "$key" -string "$icon_value" "$contents/Info.plist"
done

# Prefer a stable signing identity so macOS TCC permissions (Screen Recording /
# Accessibility / Full Disk Access) remain valid across rebuilds. Override via
# KFR_CODESIGN_IDENTITY (set to "-" to explicitly force ad-hoc signing).
if [[ -n "${KFR_CODESIGN_IDENTITY:-}" ]]; then
    codesign_identity="$KFR_CODESIGN_IDENTITY"
else
    detected_identity="$(
        security find-identity -v -p codesigning 2>/dev/null \
            | sed -nE 's/.*"((Apple Development|Developer ID Application):[^"]+)".*/\1/p' \
            | head -n 1 || true
    )"
    if [[ -n "$detected_identity" ]]; then
        codesign_identity="$detected_identity"
    else
        codesign_identity="-"
        echo "warning: no Apple Development codesigning identity found; falling back to ad-hoc '-' (TCC grants will reset on rebuild)." >&2
    fi
fi

echo "Signing KenFutRemote.app with identity: $codesign_identity" >&2
codesign --force --sign "$codesign_identity" "$frameworks/libkfr_rd_bridge.dylib"
if [[ -f "$contents/MacOS/kfr-service" ]]; then
    codesign --force --sign "$codesign_identity" "$contents/MacOS/kfr-service"
fi
if [[ -d "$sidecars" ]]; then
    find "$sidecars" -depth \( -type f -o -type d \( -name '*.app' -o -name '*.framework' -o -name '*.xpc' \) \) -print0 |
    while IFS= read -r -d '' item; do
        if [[ -d "$item" ]]; then
            codesign --force --sign "$codesign_identity" --preserve-metadata=entitlements,flags "$item"
        elif [[ "$item" == *.dylib || -x "$item" ]] && [[ "$(file -b "$item")" == *Mach-O* ]]; then
            codesign --force --sign "$codesign_identity" --preserve-metadata=entitlements,flags "$item"
        fi
    done
fi
codesign --force --sign "$codesign_identity" "$staged_app"
rm -rf "$app_path"
ditto "$staged_app" "$app_path"
codesign --verify --deep --strict "$app_path"
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$app_path" >/dev/null 2>&1 || true
printf '%s\n' "$app_path"
