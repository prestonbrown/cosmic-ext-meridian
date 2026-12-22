#!/usr/bin/env bash
# Builds dist/cosmic-ext-meridian_<version>_amd64.deb from a release build.
# Run from the repository root.
set -euo pipefail

id=io.github.prestonbrown.Meridian
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
cargo build --locked --release -p meridian
mkdir -p dist
# The newest glibc symbol in the binary is the oldest glibc it runs on.
glibc=$(objdump -T target/release/meridian | grep -oP 'GLIBC_\K2\.[0-9]+' | sort -V | tail -1)

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
chmod 755 "$stage"

install -Dm755 target/release/meridian "$stage/usr/bin/meridian"
install -Dm644 packaging/$id.svg "$stage/usr/share/icons/hicolor/scalable/apps/$id.svg"
install -Dm644 packaging/$id.desktop "$stage/usr/share/applications/$id.desktop"
install -Dm644 packaging/$id.metainfo.xml "$stage/usr/share/metainfo/$id.metainfo.xml"
install -Dm644 packaging/60-meridian-i2c.rules "$stage/usr/lib/udev/rules.d/60-meridian-i2c.rules"
install -Dm644 packaging/meridian-modules.conf "$stage/usr/lib/modules-load.d/meridian.conf"
install -Dm644 README.md "$stage/usr/share/doc/cosmic-ext-meridian/README.md"
install -Dm644 LICENSE "$stage/usr/share/doc/cosmic-ext-meridian/copyright"
mkdir -p "$stage/usr/share/man/man1"
gzip -9n < packaging/meridian.1 > "$stage/usr/share/man/man1/meridian.1.gz"
chmod 644 "$stage/usr/share/man/man1/meridian.1.gz"
gzip -9n < THIRD-PARTY-LICENSES.md > "$stage/usr/share/doc/cosmic-ext-meridian/THIRD-PARTY-LICENSES.md.gz"
chmod 644 "$stage/usr/share/doc/cosmic-ext-meridian/THIRD-PARTY-LICENSES.md.gz"
install -Dm755 packaging/postinst "$stage/DEBIAN/postinst"
cat > "$stage/DEBIAN/control" <<CONTROL
Package: cosmic-ext-meridian
Version: $version
Section: graphics
Priority: optional
Architecture: amd64
Depends: libc6 (>= $glibc), libxkbcommon0, libwayland-client0, argyll, xdg-utils
Maintainer: Preston Brown <7024735+prestonbrown@users.noreply.github.com>
Homepage: https://github.com/prestonbrown/cosmic-ext-meridian
Description: Display calibration for the COSMIC desktop environment
 Meridian measures displays with a colorimeter, sets their brightness and white
 point over DDC/CI, and builds an ICC profile for each. It can match several
 displays to one another.
CONTROL
dpkg-deb --root-owner-group --build "$stage" "dist/cosmic-ext-meridian_${version}_amd64.deb" >/dev/null
ls -l dist
