#!/usr/bin/env bash
# Prepares a release on dev: sets the version, writes the version's section of
# CHANGELOG.md from the conventional commits since the last release (git-cliff, see
# cliff.toml), and commits both. Then open a pull request from dev to main, and once it
# is merged, tag the merge on main to publish the release.
#
#   scripts/prepare-release.sh 0.2.0
set -euo pipefail

version="${1:?usage: scripts/prepare-release.sh <version, e.g. 0.2.0>}"
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
    echo "not a version: $version" >&2
    exit 1
fi
cd "$(git rev-parse --show-toplevel)"
if [ "$(git branch --show-current)" != dev ]; then
    echo "releases are prepared on dev" >&2
    exit 1
fi
if [ -n "$(git status --porcelain)" ]; then
    echo "commit or stash your changes first" >&2
    exit 1
fi
if ! command -v git-cliff > /dev/null; then
    echo "git-cliff is needed: cargo install git-cliff --locked" >&2
    exit 1
fi
if git rev-parse -q --verify "refs/tags/v$version" > /dev/null; then
    echo "v$version exists already" >&2
    exit 1
fi

# The workspace version and the versions of the eebus-* path dependencies.
sed -i -E "/^\[workspace\.package\]/,/^\[/ s/^version = \"[^\"]+\"/version = \"$version\"/" Cargo.toml
sed -i -E "s/^(eebus-[a-z-]+ = \{ path = \"crates\/[a-z-]+\", version = )\"[^\"]+\"/\1\"$version\"/" Cargo.toml
cargo update --workspace --quiet

# The new version's section, from the commits since the last tag.
git cliff --unreleased --tag "v$version" --prepend CHANGELOG.md

git add Cargo.toml Cargo.lock CHANGELOG.md
git commit --quiet -m "chore(release): v$version"

cat << EOF
Prepared v$version on dev. Review CHANGELOG.md; to add highlights, edit it and
amend the commit. Then:

  git push
  gh pr create --base main --head dev --title "Release v$version"

Once the pull request is merged, tag the merge on main:

  git switch main && git pull
  git tag -a v$version -m "eebus-rs $version" && git push origin v$version
  git switch dev
EOF
