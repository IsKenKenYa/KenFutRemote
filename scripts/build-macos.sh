#!/usr/bin/env bash
set -euo pipefail

repo_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
package_dir="$repo_dir/apps/macos"
app_path="$package_dir/.build/KenFutRemote.app"
info_plist="$package_dir/Info.plist"
minimum_macos="$(plutil -extract LSMinimumSystemVersion raw -o - "$info_plist")"

swift build --package-path "$package_dir" --product KenFutRemoteMac
bin_dir="$(swift build --package-path "$package_dir" --show-bin-path)"

staging_dir="$(mktemp -d "$package_dir/.build/kenfutremote-app.XXXXXXXX")"
trap 'rm -rf "$staging_dir"' EXIT
staged_app="$staging_dir/KenFutRemote.app"
contents="$staged_app/Contents"
resources="$contents/Resources"
icon_plist="$staging_dir/icons.plist"
mkdir -p "$contents/MacOS" "$resources"
cp "$bin_dir/KenFutRemoteMac" "$contents/MacOS/"
cp "$info_plist" "$contents/Info.plist"

xcrun actool --compile "$resources" --platform macosx \
    --minimum-deployment-target "$minimum_macos" --app-icon AppIcon \
    --output-partial-info-plist "$icon_plist" "$package_dir/AppIcon.icon"
for key in CFBundleIconName CFBundleIconFile; do
    icon_value="$(plutil -extract "$key" raw -o - "$icon_plist")"
    plutil -insert "$key" -string "$icon_value" "$contents/Info.plist"
done

# Use a stable signing identity via KFR_CODESIGN_IDENTITY (e.g. "Apple Development: ...")
# to keep macOS TCC permissions (Screen Recording / Accessibility) valid across rebuilds.
codesign_identity="${KFR_CODESIGN_IDENTITY:--}"
codesign --force --sign "$codesign_identity" "$staged_app"
ditto "$staged_app" "$app_path"
printf '%s\n' "$app_path"
