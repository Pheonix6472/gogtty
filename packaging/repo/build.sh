#!/bin/sh
# Makes signed package sources for apt, dnf, zypper and pacman out of the
# packages of a release. Runs on Arch Linux with createrepo_c and dpkg. Signs
# with the only secret key in the keyring.
#
#   ./packaging/repo/build.sh PACKAGES SITE https://address.of/the/site
set -eu

[ $# = 3 ] || { echo "usage: $0 PACKAGES SITE URL" >&2; exit 1; }
packages=$(cd "$1" && pwd)
mkdir -p "$2"
site=$(cd "$2" && pwd)
url=$3

sign() { gpg --batch --yes "$@"; }
gpg --armor --export > "$site/gogtty.asc"
[ -s "$site/gogtty.asc" ] || { echo "there is no key" >&2; exit 1; }

# apt: the signed list has the checksums of the packages.
mkdir -p "$site/apt"
cp "$packages"/*.deb "$site/apt/"
cd "$site/apt"
dpkg-scanpackages --multiversion . > Packages
gzip -9 --keep --force Packages
{
    echo "Origin: gogtty"
    echo "Label: gogtty"
    echo "Architectures: amd64"
    echo "Date: $(date -Ru)"
    echo "SHA256:"
    for f in Packages Packages.gz; do
        echo " $(sha256sum "$f" | cut -d' ' -f1) $(stat -c %s "$f") $f"
    done
} > Release
sign --clearsign --output InRelease Release
{
    echo "Types: deb"
    echo "URIs: $url/apt"
    echo "Suites: ./"
    echo "Signed-By:"
    # Lines of a key go into the file indented, empty ones as a dot.
    sed 's/^$/./;s/^/ /' "$site/gogtty.asc"
} > "$site/gogtty.sources"

# dnf and zypper: the same.
mkdir -p "$site/rpm"
cp "$packages"/*.rpm "$site/rpm/"
createrepo_c --quiet "$site/rpm"
sign --armor --detach-sign "$site/rpm/repodata/repomd.xml"
cat > "$site/gogtty.repo" <<EOF
[gogtty]
name=gogtty
baseurl=$url/rpm
enabled=1
gpgcheck=0
repo_gpgcheck=1
gpgkey=$url/gogtty.asc
EOF

# pacman wants a signature for every package.
mkdir -p "$site/arch"
cp "$packages"/*.pkg.tar.zst "$site/arch/"
cd "$site/arch"
for p in *.pkg.tar.zst; do sign --detach-sign "$p"; done
repo-add --quiet --sign gogtty.db.tar.gz ./*.pkg.tar.zst
# GitHub Pages has no links.
for f in gogtty.db gogtty.db.sig gogtty.files gogtty.files.sig; do
    target=$(readlink "$f") && rm "$f" && cp "$target" "$f"
done

cat > "$site/index.html" <<EOF
<!DOCTYPE html>
<html lang="en"><meta charset="utf-8"><title>gogtty packages</title>
<p>Package sources of gogtty. How to use them:
<a href="https://github.com/Pheonix6472/gogtty#install">github.com/Pheonix6472/gogtty</a></p></html>
EOF
