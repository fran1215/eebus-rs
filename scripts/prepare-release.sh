#!/usr/bin/env bash
# Prepares the next release on dev; the "Release PR" workflow runs it for every pull
# request from dev to main, and it works locally too.
#
#   scripts/prepare-release.sh            # the version follows from the commits
#   scripts/prepare-release.sh 1.0.0      # or is given
#
# It looks at the conventional commits since the last release (cliff.toml):
#
# - only ci, docs, test, style, build or chore commits: nothing to release, no change;
# - otherwise the next version: minor for a feature (or, below 1.0, a breaking change),
#   patch for the rest. It sets the version in Cargo.toml, writes the version's section
#   of CHANGELOG.md (replacing the section of an earlier, unreleased preparation) and
#   commits both as `chore(release): vX.Y.Z`.
#
# Prints `version=X.Y.Z` (or `version=` when there is nothing to release) on its last
# line.
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"
if [ -n "$(git status --porcelain)" ]; then
    echo "commit or stash your changes first" >&2
    exit 1
fi
if ! command -v git-cliff > /dev/null || ! command -v jq > /dev/null; then
    echo "git-cliff and jq are needed: cargo install git-cliff --locked" >&2
    exit 1
fi

# Commits that matter to users of the crates: features, fixes, performance,
# refactoring, dependency updates and breaking changes.
releasable=$(git cliff --unreleased --context 2> /dev/null | jq '[.[0].commits[]
    | select(.breaking or (.group | test("Features|Bug fixes|Performance|Refactoring|Dependencies")))]
    | length')
if [ "${1:-}" = "" ] && [ "$releasable" -eq 0 ]; then
    echo "Nothing to release: no features, fixes or dependency updates since the last release."
    echo "version="
    exit 0
fi

version="${1:-$(git cliff --bumped-version 2> /dev/null)}"
version="${version#v}"
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
    echo "not a version: $version" >&2
    exit 1
fi
if git rev-parse -q --verify "refs/tags/v$version" > /dev/null; then
    echo "v$version exists already" >&2
    exit 1
fi

# A section of a version that has no tag yet comes from an earlier preparation: it is
# written again with the commits added since.
top=$(grep -m1 -oP '^## \[\K[^]]+' CHANGELOG.md || true)
if [ -n "$top" ] && ! git rev-parse -q --verify "refs/tags/v$top" > /dev/null; then
    awk -v top="$top" '
        index($0, "## [" top "]") == 1 { skipping = 1; next }
        skipping && /^## \[/ { skipping = 0 }
        !skipping
    ' CHANGELOG.md > CHANGELOG.md.new
    mv CHANGELOG.md.new CHANGELOG.md
fi

# The workspace version and the versions of the eebus-* path dependencies.
sed -i -E "/^\[workspace\.package\]/,/^\[/ s/^version = \"[^\"]+\"/version = \"$version\"/" Cargo.toml
sed -i -E "s/^(eebus-[a-z-]+ = \{ path = \"crates\/[a-z-]+\", version = )\"[^\"]+\"/\1\"$version\"/" Cargo.toml
cargo update --workspace --quiet

git cliff --unreleased --tag "v$version" --prepend CHANGELOG.md 2> /dev/null

if git diff --quiet; then
    echo "v$version is prepared already."
else
    git add Cargo.toml Cargo.lock CHANGELOG.md
    git commit --quiet -m "chore(release): v$version"
    echo "Prepared v$version: see CHANGELOG.md."
fi
echo "version=$version"
