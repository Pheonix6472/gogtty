#!/bin/sh
# Publishes a version:
#
#   ./tools/release.sh 0.2.0
#
# This sets the version, commits, tags and pushes. The release workflow on
# GitHub does the rest: tests, the release and the package on the AUR.
set -eu

fail() { printf 'Error: %s\n' "$*" >&2; exit 1; }

version=${1:-}
printf '%s\n' "$version" | grep -Eqx '[0-9]+\.[0-9]+\.[0-9]+' || fail "usage: $0 1.2.3"
tag=v$version
cd "$(dirname "$0")/.."

[ "$(git branch --show-current)" = main ] || fail "switch to main first"
[ -z "$(git status --porcelain)" ] || fail "there are uncommitted changes"
git fetch --quiet --tags origin
[ "$(git rev-parse HEAD)" = "$(git rev-parse origin/main)" ] || fail "main differs from GitHub, pull or push first"
[ -z "$(git tag --list "$tag")" ] || fail "$tag exists already"

sed -i "/^\[workspace.package\]/,/^\[/s/^version = .*/version = \"$version\"/" Cargo.toml
sed -i "s/^pkgver=.*/pkgver=$version/" packaging/aur/PKGBUILD
# Only takes the new version over, the dependencies stay as they are.
cargo update --quiet --workspace --offline
cargo metadata --quiet --locked --offline --format-version 1 >/dev/null

if [ -n "$(git status --porcelain)" ]; then
    git commit --quiet --all --message "Release $version"
fi
git tag --annotate "$tag" --message "gogtty $version"
git push --atomic origin main "$tag"
printf 'Pushed %s. Progress: gh run watch\n' "$tag"
