#!/usr/bin/env bash
set -euo pipefail
version=${1#v}
arch=$(uname -m)
deb_arch=$(dpkg --print-architecture)
dist=$(realpath "${QUAKER_DIST_DIR:-target/dist}")
bundle="quaker-$version-linux-$arch"
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
cd "$stage"
tar -xzf "$dist/$bundle.tar.gz"
test "$("./$bundle/quaker" --version)" = "Quaker $version"

deb="$dist/quaker_${version}_$deb_arch.deb"
test "$(dpkg-deb -f "$deb" Version)" = "$version"
test "$(dpkg-deb -f "$deb" Architecture)" = "$deb_arch"
dpkg-deb -x "$deb" deb

rpm="$dist/$bundle.rpm"
mkdir rpmdb
test "$(rpm --dbpath "$stage/rpmdb" -qp --queryformat '%{VERSION} %{ARCH}' "$rpm")" = "$version $arch"
mkdir rpm
(cd rpm && rpm2cpio "$rpm" | cpio -idm --quiet)
for root in deb rpm; do
    test "$("$root/usr/bin/quaker" --version)" = "Quaker $version"
    test -s "$root/usr/share/applications/dev.quaker.desktop.desktop"
    test -s "$root/usr/share/quaker/skills/quaker/SKILL.md"
done

image="$dist/$bundle.AppImage"
test "$(APPIMAGE_EXTRACT_AND_RUN=1 "$image" --version)" = "Quaker $version"
mkdir config data
HOME="$stage" XDG_CONFIG_HOME="$stage/config" XDG_DATA_HOME="$stage/data" \
    APPIMAGE_EXTRACT_AND_RUN=1 "$image" --install-desktop
grep -Fx "Exec=\"$image\"" data/applications/dev.quaker.desktop.desktop
