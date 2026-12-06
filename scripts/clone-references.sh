#!/usr/bin/env bash
set -u

destination=${1:-./references}
mkdir -p -- "$destination" || exit 1

repositories=(
    "kunkundi/crossdesk@cc2ca42"
    "kunkundi/crossdesk-server@0212530"
    "kunkundi/minirtc@eb20825"
    "EasyTier/EasyTier@dbd665d"
    "rustdesk/rustdesk@e78e6ab"
    "RoaycL/CC-Remote@5305d4cd9a5f642da89f3c536842e4402e234df4"
    "rustdesk/rustdesk-server@691a45e851f68fd7144d5936990a7f7eab9278b4"
    "zephyr4123/snug@4547049"
    "OsmiumRemote/Osmium@9a80da0"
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
    if ! git -C "$checkout" fetch --depth 1 origin "$commit" 2>/dev/null; then
        printf 'Failed to fetch pinned commit %s for %s\n' "$commit" "$repository" >&2
        failed=1
        continue
    fi
    if ! git -C "$checkout" checkout --detach "$commit" 2>/dev/null; then
        printf 'Failed to checkout pinned commit %s for %s\n' "$commit" "$repository" >&2
        failed=1
    fi
done

exit "$failed"
