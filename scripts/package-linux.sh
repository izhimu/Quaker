#!/usr/bin/env bash
set -euo pipefail

cd -- "$(dirname -- "$0")/.."
[[ $(uname -s) == Linux ]] || { echo 'Build this package on Linux.' >&2; exit 1; }
manifest=desktop/Cargo.toml
release_build=1
case ${1:-} in
    --deb|--rpm|--appimage) release_build=${1#--}; shift ;;
esac
if [[ $# -gt 0 ]]; then
    if [[ $# -ne 1 || ! $1 =~ ^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]; then
        echo "Usage: $0 [--deb|--rpm|--appimage] [vMAJOR.MINOR.PATCH]" >&2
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
dest=${QUAKER_DIST_DIR:-"$PWD/target/dist"}
mkdir -p "$dest"
dest=$(realpath -- "$dest")
stage=$(mktemp -d "$dest/.quaker-package.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT

arch=$(uname -m)
bundle="quaker-$version-linux-$arch"
if [[ $release_build != 1 ]]; then
    root="$stage/debian/quaker"
    install -Dm755 "$binary" "$root/usr/bin/quaker"
    strip --strip-unneeded "$root/usr/bin/quaker"
    assets=desktop/assets
    app_id=dev.quaker.desktop
    install -Dm644 "$assets/$app_id.desktop" "$root/usr/share/applications/$app_id.desktop"
    install -Dm644 "$assets/quaker-icon-stack.svg" "$root/usr/share/icons/hicolor/scalable/apps/$app_id.svg"
    install -Dm644 "$assets/quaker-icon-stack.png" "$root/usr/share/icons/hicolor/512x512/apps/$app_id.png"
    install -Dm644 desktop/licenses/gpui-input-APACHE-2.0.txt "$root/usr/share/doc/quaker/gpui-input-APACHE-2.0.txt"
    install -Dm644 skills/quaker/SKILL.md "$root/usr/share/quaker/skills/quaker/SKILL.md"
fi

if [[ $release_build == rpm ]]; then
    name="$bundle.rpm"
    mkdir -p "$stage/rpmbuild/SOURCES"
    tar -czf "$stage/rpmbuild/SOURCES/quaker.tar.gz" -C "$root" usr
    rpmbuild -bb --target "$arch" --define "_topdir $stage/rpmbuild" \
        --define "quaker_version $version" scripts/linux/quaker.spec
    mv -- "$stage/rpmbuild/RPMS/$arch/quaker-$version-1.$arch.rpm" "$dest/$name"
elif [[ $release_build == appimage ]]; then
    name="$bundle.AppImage"
    ./scripts/linux/build-appimage.sh "$root" "$arch" "$stage/$name"
    mv -- "$stage/$name" "$dest/$name"
elif [[ $release_build == deb ]]; then
    arch=$(dpkg --print-architecture)
    name="quaker_${version}_${arch}.deb"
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
Depends: ${dependencies#shlibs:Depends=}, apt, pkexec | policykit-1, fontconfig, ca-certificates, hicolor-icon-theme, libvulkan1, libwayland-client0
Description: Desktop launcher for local development projects
 Quaker starts and stops local services, groups related codebases,
 and shows their runtime logs in a single desktop workspace.
EOF
    dpkg-deb --root-owner-group -Zxz --build "$root" "$stage/$name"
    mv -- "$stage/$name" "$dest/$name"
else
    name="$bundle.tar.gz"
    install -Dm755 "$binary" "$stage/$bundle/quaker"
    strip --strip-unneeded "$stage/$bundle/quaker"
    install -Dm644 desktop/licenses/gpui-input-APACHE-2.0.txt "$stage/$bundle/licenses/gpui-input-APACHE-2.0.txt"
    install -Dm644 skills/quaker/SKILL.md "$stage/$bundle/skills/quaker/SKILL.md"
    tar -czf "$stage/$name" -C "$stage" "$bundle"
    mv -- "$stage/$name" "$dest/$name"
fi
printf '%s\n' "$dest/$name"
