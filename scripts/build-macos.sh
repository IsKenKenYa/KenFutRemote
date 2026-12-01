#!/usr/bin/env bash
set -euo pipefail

repo_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
package_dir="$repo_dir/apps/macos"
app_path="$package_dir/.build/KenFutRemote.app"
info_plist="$package_dir/Info.plist"
minimum_macos="$(plutil -extract LSMinimumSystemVersion raw -o - "$info_plist")"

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
cp "$info_plist" "$contents/Info.plist"

# Bundle shared Rust kfr-core cdylib (and kfrd if built) so macOS & Windows share the exact same Rust core.
cargo build --release -p kfr-core --manifest-path "$repo_dir/Cargo.toml" --quiet
if [[ ! -f "$repo_dir/target/release/libkfr_core.dylib" ]]; then
    echo "error: expected $repo_dir/target/release/libkfr_core.dylib after cargo build" >&2
    exit 1
fi
cp "$repo_dir/target/release/libkfr_core.dylib" "$frameworks/"
if [[ -f "$repo_dir/target/release/kfrd" ]]; then
    cp "$repo_dir/target/release/kfrd" "$contents/MacOS/"
fi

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
if [[ -f "$frameworks/libkfr_core.dylib" ]]; then
    codesign --force --sign "$codesign_identity" "$frameworks/libkfr_core.dylib"
fi
if [[ -f "$contents/MacOS/kfrd" ]]; then
    codesign --force --sign "$codesign_identity" "$contents/MacOS/kfrd"
fi
codesign --force --sign "$codesign_identity" "$staged_app"
rm -rf "$app_path"
ditto "$staged_app" "$app_path"
codesign --verify --deep --strict "$app_path"
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$app_path" >/dev/null 2>&1 || true
printf '%s\n' "$app_path"
