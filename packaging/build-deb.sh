#!/bin/sh
# Repackage a released Linux tarball as a .deb.
# Usage: build-deb.sh <tarball> <version> <amd64|arm64> <output-dir>
set -eu
umask 022

tarball=$1 version=$2 arch=$3 out=$4

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/src" "$work/pkg"
tar -xJf "$tarball" -C "$work/src" --strip-components=1

pkg=$work/pkg
install -Dm755 "$work/src/lyrtui" "$pkg/usr/bin/lyrtui"
install -Dm644 "$work/src/LICENSE" "$pkg/usr/share/doc/lyrtui/copyright"
install -Dm644 "$work/src/README.md" "$pkg/usr/share/doc/lyrtui/README.md"

mkdir "$pkg/DEBIAN"
# Debian orders "~" before everything, so 1.0.0-rc.1 sorts below 1.0.0.
cat > "$pkg/DEBIAN/control" <<CONTROL
Package: lyrtui
Version: $(echo "$version" | sed 's/-/~/')
Architecture: $arch
Maintainer: Hristo Jelev <jeleff@gmail.com>
Installed-Size: $(du -sk "$pkg/usr" | cut -f1)
Depends: libc6 (>= 2.34), libgcc-s1, libssl3t64 | libssl3
Section: sound
Priority: optional
Homepage: https://github.com/hjelev/lyrtui
Description: TUI for Lyrion Music Server
 Browse and control a Lyrion Music Server (formerly Logitech Media Server)
 from the terminal, with cover art, search, queue control and multi-room sync.
CONTROL

mkdir -p "$out"
# No version in the file name, so releases/latest/download/ links stay valid.
# xz, because older dpkg cannot read Ubuntu's default zstd.
dpkg-deb --root-owner-group -Zxz --build "$pkg" "$out/lyrtui-$arch.deb"
