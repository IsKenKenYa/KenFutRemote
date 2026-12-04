#!/usr/bin/env bash
set -u

destination=${1:-./references}
mkdir -p -- "$destination" || exit 1

repositories=(
    "ClassicOldSong/Apollo@adc5c5a"
    "ClassicOldSong/moonlight-android@c5cf27f"
    "moonlight-stream/moonlight-common-c@ff76040"
    "kunkundi/crossdesk@cc2ca42"
    "EasyTier/EasyTier@dbd665d"
    "rustdesk/rustdesk@e78e6ab"
    "games-on-whales/wolf@10f286b"
    "quinn-rs/quinn@7f61297"
)

failed=0
for entry in "${repositories[@]}"; do
    repository="${entry%%@*}"
    commit="${entry##*@}"
    url="https://github.com/$repository.git"
    checkout="$destination/${repository##*/}"

    if [[ -e "$checkout" || -L "$checkout" ]]; then
        origin=$(git -C "$checkout" remote get-url origin 2>/dev/null) || origin=
        if [[ -d "$checkout/.git" && "$origin" == "$url" ]]; then
            printf 'Already present: %s (pinned %s)\n' "$checkout" "$commit"
        else
            printf 'Destination already in use: %s\n' "$checkout" >&2
            failed=1
        fi
        continue
    fi

    if ! git clone --depth 1 --single-branch -- "$url" "$checkout"; then
        failed=1
        continue
    fi
    if git -C "$checkout" fetch --depth 1 origin "$commit" 2>/dev/null; then
        git -C "$checkout" checkout --detach "$commit" 2>/dev/null || true
    fi
done

exit "$failed"
