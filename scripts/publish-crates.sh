#!/usr/bin/env bash
# Publishes the workspace crates to crates.io, in dependency order. The "Release" workflow
# runs it after tagging a version; locally it uses the token of `cargo login`, or
# CARGO_REGISTRY_TOKEN.
#
#   scripts/publish-crates.sh            # publish
#   scripts/publish-crates.sh --dry-run  # check what would be published
#
# It can run again after a failure: crates already on crates.io at this version are
# left out. crates.io limits how many new crates one account publishes (5 at once, then
# 1 every 10 minutes); when the limit is reached, it waits as long as crates.io asks and
# goes on.
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"
dry_run=()
if [ "${1:-}" = "--dry-run" ]; then
    dry_run=(--dry-run)
fi

meta=$(cargo metadata --no-deps --format-version 1 --locked)
# `publish = false` reads as an empty list of registries.
mapfile -t publishable < <(jq -r '.packages[] | select(.publish != []) | .name' <<< "$meta")
mapfile -t unpublishable < <(jq -r '.packages[] | select(.publish == []) | .name' <<< "$meta")

# Whether the crates.io index has `$1` at its workspace version.
published() {
    local name=$1 version path
    version=$(jq -r --arg name "$name" '.packages[] | select(.name == $name) | .version' <<< "$meta")
    # https://doc.rust-lang.org/cargo/reference/registry-index.html#index-files
    case ${#name} in
        1 | 2) path="${#name}/$name" ;;
        3) path="3/${name:0:1}/$name" ;;
        *) path="${name:0:2}/${name:2:2}/$name" ;;
    esac
    curl -sf "https://index.crates.io/$path" \
        | jq -e --arg version "$version" 'select(.vers == $version)' > /dev/null
}

log=$(mktemp)
trap 'rm -f "$log"' EXIT
for attempt in 1 2 3 4 5 6; do
    args=(--workspace --locked "${dry_run[@]}")
    for name in "${unpublishable[@]}"; do
        args+=(--exclude "$name")
    done
    remaining=()
    for name in "${publishable[@]}"; do
        if published "$name"; then
            args+=(--exclude "$name")
        else
            remaining+=("$name")
        fi
    done
    if [ ${#remaining[@]} -eq 0 ]; then
        echo "Every crate is on crates.io at this version."
        exit 0
    fi

    echo "Publishing ${remaining[*]} (attempt $attempt)"
    if cargo publish "${args[@]}" 2>&1 | tee "$log"; then
        exit 0
    fi

    # crates.io: "... Please try again after Tue, 16 Dec 2026 10:47:29 GMT and see ..."
    retry_at=$(grep -oP 'try again after \K\w{3}, \d+ \w{3} \d{4} [\d:]+ GMT' "$log" | tail -n 1 || true)
    if [ -z "$retry_at" ]; then
        exit 1
    fi
    wait=$(($(date -d "$retry_at" +%s) - $(date +%s) + 30))
    if [ "$wait" -lt 30 ]; then
        wait=30
    fi
    echo "::notice::crates.io's limit on new crates: going on at $retry_at (in ${wait}s)."
    sleep "$wait"
done
echo "::error::Not every crate was published; run the script again." >&2
exit 1
