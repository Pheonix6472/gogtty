#!/bin/sh
# Builds gogtty and installs it for the current user. Needs no root.
#
#   ./install.sh              install to ~/.local
#   PREFIX=/some/dir ./install.sh
#   ./install.sh --uninstall  remove the program, keep games and settings
set -eu

prefix=${PREFIX:-$HOME/.local}
bin=$prefix/bin
apps=$prefix/share/applications
icons=$prefix/share/icons/hicolor/scalable/apps

say() { printf '%s\n' "$*"; }
fail() { say "Error: $*" >&2; exit 1; }

case ${1:-} in
--uninstall)
    rm -f "$bin/gogtty" "$bin/gogtty-browser" "$apps/gogtty.desktop" "$icons/gogtty.svg"
    say "Removed gogtty from $prefix."
    say "Games, saves and settings are still in:"
    say "  ${XDG_DATA_HOME:-$HOME/.local/share}/gogtty"
    say "  ${XDG_CACHE_HOME:-$HOME/.cache}/gogtty"
    say "  and in your install folder (default: ~/Games/gogtty)"
    exit 0
    ;;
'') ;;
*) fail "unknown option $1" ;;
esac

[ "$(id -u)" -ne 0 ] || fail "run this as your normal user, not as root"
cd "$(dirname "$0")"
[ "$(uname -m)" = x86_64 ] || fail "only x86_64 is supported"

missing=
command -v cargo >/dev/null || missing="$missing rust"
command -v pkg-config >/dev/null || missing="$missing pkgconf"
if command -v pkg-config >/dev/null; then
    pkg-config --exists gtk+-3.0 || missing="$missing gtk3"
    pkg-config --exists webkit2gtk-4.1 || missing="$missing webkit2gtk-4.1"
fi
if [ -n "$missing" ]; then
    say "Missing packages:$missing"
    say "On Arch Linux: sudo pacman -S --needed$missing"
    exit 1
fi

say "Building, this takes a few minutes the first time..."
# Two builds, so that the terminal program does not link GTK.
cargo build --release --locked -p gog-tui --bin gogtty
cargo build --release --locked -p gog-run --features browser --bin gogtty-browser

target=${CARGO_TARGET_DIR:-target}/release
install -Dm755 "$target/gogtty" "$bin/gogtty"
install -Dm755 "$target/gogtty-browser" "$bin/gogtty-browser"
install -Dm644 assets/gogtty.desktop "$apps/gogtty.desktop"
install -Dm644 assets/gogtty.svg "$icons/gogtty.svg"

say "Installed to $bin."
command -v gamescope >/dev/null ||
    say "Note: games on a console need gamescope (sudo pacman -S gamescope)."
case :$PATH: in
*":$bin:"*) say "Start it with: gogtty" ;;
*) say "$bin is not in your PATH. Start it with: $bin/gogtty" ;;
esac
