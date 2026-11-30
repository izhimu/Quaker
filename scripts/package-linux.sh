#!/usr/bin/env bash
set -euo pipefail

cd -- "$(dirname -- "$0")/.."
[[ $(uname -s) == Linux ]] || { echo 'Build this package on Linux.' >&2; exit 1; }
manifest=desktop/Cargo.toml
release_build=1
if [[ ${1:-} == --deb ]]; then
    release_build=deb
    shift
fi
if [[ $# -gt 0 ]]; then
    if [[ $# -ne 1 || ! $1 =~ ^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]; then
        echo "Usage: $0 [--deb] [vMAJOR.MINOR.PATCH]" >&2
        exit 1
    fi
    expected=${1#v}
    for cargo_manifest in Cargo.toml "$manifest"; do
        package_id=$(cargo pkgid --locked --manifest-path "$cargo_manifest")
        if [[ ${package_id##*@} != "$expected" ]]; then
            printf '%s 的版本与发行标签 %s 不一致\n' "$cargo_manifest" "$1" >&2
            exit 1
        fi
    done
fi
build_dir=${CARGO_TARGET_DIR:-desktop/target}
QUAKER_RELEASE_BUILD=$release_build cargo build --locked --release --manifest-path "$manifest" --bin quaker --target-dir "$build_dir"
binary="$build_dir/release/quaker"
version=$("$binary" --version)
if [[ $# -eq 1 && $version != "Quaker $expected" ]]; then
    printf '可执行文件的版本 %s 与发行标签 %s 不一致\n' "$version" "$1" >&2
    exit 1
fi
version=${version#Quaker }
dest="$PWD/target/dist"
mkdir -p "$dest"
stage=$(mktemp -d "$dest/.quaker-package.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT

if [[ $release_build == deb ]]; then
    arch=$(dpkg --print-architecture)
    name="quaker_${version}_${arch}.deb"
    root="$stage/debian/quaker"
    install -Dm755 "$binary" "$root/usr/bin/quaker"
    strip --strip-unneeded "$root/usr/bin/quaker"
    assets=desktop/assets
    app_id=dev.quaker.desktop
    install -Dm644 "$assets/$app_id.desktop" "$root/usr/share/applications/$app_id.desktop"
    install -Dm644 "$assets/quaker-icon-stack.svg" "$root/usr/share/icons/hicolor/scalable/apps/$app_id.svg"
    install -Dm644 "$assets/quaker-icon-stack.png" "$root/usr/share/icons/hicolor/512x512/apps/$app_id.png"
    install -Dm644 desktop/licenses/gpui-input-APACHE-2.0.txt "$root/usr/share/doc/quaker/gpui-input-APACHE-2.0.txt"
    install -Dm644 skills/quaker-projects/SKILL.md "$root/usr/share/quaker/skills/quaker-projects/SKILL.md"

    installed_size=$(du -sk "$root" | cut -f1)
    install -d -m755 "$root/DEBIAN"
    cat > "$stage/debian/control" <<'EOF'
Source: quaker

Package: quaker
Architecture: any
Description: Desktop launcher for local development projects
EOF
    dependencies=$(cd "$stage" && dpkg-shlibdeps -O -e "debian/quaker/usr/bin/quaker")
    [[ $dependencies == shlibs:Depends=* ]]
    cat > "$root/DEBIAN/control" <<EOF
Package: quaker
Version: $version
Section: devel
Priority: optional
Architecture: $arch
Maintainer: Haoran <haoran@izhimu.cn>
Homepage: https://github.com/izhimu/Quaker
Installed-Size: $installed_size
Depends: ${dependencies#shlibs:Depends=}, ca-certificates, hicolor-icon-theme, libvulkan1, libwayland-client0
Description: Desktop launcher for local development projects
 Quaker starts and stops local services, groups related codebases,
 and shows their runtime logs in a single desktop workspace.
EOF
    dpkg-deb --root-owner-group -Zxz --build "$root" "$stage/$name"
    mv -- "$stage/$name" "$dest/$name"
    printf '%s\n' "$dest/$name"
    exit 0
fi

name="quaker-$version-linux-$(uname -m)"
install -Dm755 "$binary" "$stage/$name/quaker"
strip --strip-unneeded "$stage/$name/quaker"
install -Dm644 desktop/licenses/gpui-input-APACHE-2.0.txt "$stage/$name/licenses/gpui-input-APACHE-2.0.txt"
install -Dm644 skills/quaker-projects/SKILL.md "$stage/$name/skills/quaker-projects/SKILL.md"
tar -czf "$stage/package.tar.gz" -C "$stage" "$name"
mv -- "$stage/package.tar.gz" "$dest/$name.tar.gz"
printf '%s\n' "$dest/$name.tar.gz"
