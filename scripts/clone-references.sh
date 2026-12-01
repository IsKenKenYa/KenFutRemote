#!/usr/bin/env bash
set -u

destination=${1:-./references}
mkdir -p -- "$destination" || exit 1

repositories=(
    ClassicOldSong/Apollo
    ClassicOldSong/moonlight-android
    moonlight-stream/moonlight-common-c
    EasyTier/EasyTier
    rustdesk/rustdesk
    games-on-whales/wolf
    quinn-rs/quinn
)

failed=0
for repository in "${repositories[@]}"; do
    url="https://github.com/$repository.git"
    checkout="$destination/${repository##*/}"

    if [[ -e "$checkout" || -L "$checkout" ]]; then
        origin=$(git -C "$checkout" remote get-url origin 2>/dev/null) || origin=
        if [[ -d "$checkout/.git" && "$origin" == "$url" ]]; then
            printf 'Already present: %s\n' "$checkout"
        else
            printf 'Destination already in use: %s\n' "$checkout" >&2
            failed=1
        fi
        continue
    fi

    if ! git clone --depth 1 --single-branch -- "$url" "$checkout"; then
        failed=1
    fi
done

exit "$failed"
