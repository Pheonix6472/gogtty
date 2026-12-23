#!/bin/sh
# Builds the .deb and the .rpm and tries them out. Needs docker.
#
#   ./packaging/linux/build.sh dist
set -eu

out=${1:?usage: $0 FOLDER}
cd "$(dirname "$0")/../.."
mkdir -p "$out"
rm -f "$out"/*.deb "$out"/*.rpm "$out/failed"
out=$(cd "$out" && pwd)
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)

# Debian 12 has the oldest libraries that are supported. Programs built on it
# run on everything newer.
docker run --rm -v "$PWD:/src:ro" -v "$out:/out" -w /src -e CARGO_TARGET_DIR=/tmp/target \
    rust:1-bookworm sh -euc '
        apt-get update -qq
        apt-get install -qq -y --no-install-recommends libgtk-3-dev libwebkit2gtk-4.1-dev >/dev/null
        # Two builds, so that the terminal program does not link GTK.
        cargo build --release --locked -p gog-tui --bin gogtty
        cargo build --release --locked -p gog-run --features browser --bin gogtty-browser
        install -d /out/bin
        install -m755 /tmp/target/release/gogtty /tmp/target/release/gogtty-browser /out/bin/
        chown -R "$(stat -c %u:%g /out)" /out/bin
    '

for format in deb rpm; do
    docker run --rm -u "$(id -u):$(id -g)" -v "$PWD:/src:ro" -v "$out:/out" -w /src \
        -v "$out/bin:/build:ro" -e VERSION="$version" \
        goreleaser/nfpm:v2.49.2 package -f packaging/linux/nfpm.yaml -p "$format" -t /out/
done

# Install it everywhere at the same time.
try() {
    docker run --rm -v "$out:/out:ro" "$1" sh -euc "
        { $2; } >/tmp/log 2>&1 || { tail -20 /tmp/log; exit 1; }
        test \"\$(gogtty --version)\" = 'gogtty $version'
        ! ldd /usr/bin/gogtty /usr/bin/gogtty-browser | grep 'not found'" \
        && echo "$1: works" || { echo "$1: FAILED"; touch "$out/failed"; }
}
apt='apt-get update && apt-get install -y --no-install-recommends /out/*.deb'
for image in debian:12 debian:13 ubuntu:22.04 ubuntu:24.04 ubuntu:26.04; do try "$image" "$apt" & done
try fedora:latest 'dnf install -y --setopt=install_weak_deps=False /out/*.rpm' &
try opensuse/tumbleweed 'zypper --non-interactive --no-gpg-checks install --no-recommends --allow-unsigned-rpm /out/*.rpm' &
wait
[ ! -e "$out/failed" ]
