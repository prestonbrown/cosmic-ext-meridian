#!/usr/bin/env bash
# Installs a .deb with apt in a fresh container, checks it, then removes it and checks that
# nothing is left. Usage: tools/check-deb.sh <file.deb> <image>   (ubuntu:24.04, debian:13)
set -euo pipefail

deb=$(realpath "${1:?usage: check-deb.sh file.deb image}")
image=${2:?usage: check-deb.sh file.deb image}

docker run --rm -v "$deb":/pkg.deb:ro "$image" bash -euo pipefail -c '
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq --no-install-recommends /pkg.deb > /dev/null
pkg=cosmic-ext-meridian
echo "installed: $(dpkg-query -W -f="\${Version}" $pkg)"
dpkg -L $pkg | sort > /tmp/files
id=io.github.prestonbrown.Meridian
for f in /usr/bin/meridian /usr/share/applications/$id.desktop /usr/share/metainfo/$id.metainfo.xml \
    /usr/share/icons/hicolor/scalable/apps/$id.svg /usr/lib/udev/rules.d/60-meridian-i2c.rules \
    /usr/lib/modules-load.d/meridian.conf /usr/share/doc/$pkg/copyright; do
    test -e "$f" || { echo "missing $f"; exit 1; }
done
# Container images drop most docs from what dpkg unpacks, so this is checked in the package.
dpkg-deb -c /pkg.deb | grep "doc/$pkg/THIRD-PARTY-LICENSES.md.gz\$" > /dev/null || { echo "no license list"; exit 1; }
missing=$(ldd /usr/bin/meridian | grep "not found" || true)
test -z "$missing" || { echo "unresolved libraries: $missing"; exit 1; }
meridian --version
for tool in spotread targen colprof xicclu oeminst; do
    command -v $tool > /dev/null || { echo "argyll has no $tool"; exit 1; }
done
apt-get purge -y -qq $pkg > /dev/null
left=$(while read -r f; do if [ -f "$f" ] || [ -L "$f" ]; then echo "$f"; fi; done < /tmp/files)
test -z "$left" || { echo "left behind: $left"; exit 1; }
echo "OK $(sed -n "s/^PRETTY_NAME=//p" /etc/os-release)"
'
