#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
[[ $(uname -s) == Darwin ]] || { echo 'Build this package on macOS.' >&2; exit 1; }
id=$(cargo pkgid --locked --manifest-path desktop/Cargo.toml)
version=${id##*@}
backend=$(cargo pkgid --locked)
[[ ${backend##*@} == "$version" && ${1:-v$version} == "v$version" ]] || { echo 'Release version mismatch.' >&2; exit 1; }
case $(uname -m) in
    arm64) arch=aarch64 ;;
    x86_64) arch=x86_64 ;;
    *) exit 1 ;;
esac
build_dir=${CARGO_TARGET_DIR:-desktop/target}
cargo build --release --locked --manifest-path desktop/Cargo.toml --bin quaker --target-dir "$build_dir"
binary="$build_dir/release/quaker"
[[ $("$binary" --version) == "Quaker $version" ]]
dest="$PWD/target/dist"
mkdir -p "$dest"
stage=$(mktemp -d "$dest/.quaker-mac.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
app="$stage/image/Quaker.app"
resources="$app/Contents/Resources"
mkdir -p "$app/Contents/MacOS" "$resources/skills/quaker" "$resources/licenses" "$stage/Quaker.iconset"
install -m755 "$binary" "$app/Contents/MacOS/quaker"
cp skills/quaker/SKILL.md "$resources/skills/quaker/"
cp desktop/licenses/gpui-input-APACHE-2.0.txt "$resources/licenses/"
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" desktop/assets/quaker-icon-stack.png --out "$stage/Quaker.iconset/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    sips -z "$double" "$double" desktop/assets/quaker-icon-stack.png --out "$stage/Quaker.iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$stage/Quaker.iconset" -o "$resources/Quaker.icns"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>dev.quaker.desktop</string>
<key>CFBundleName</key><string>Quaker</string>
<key>CFBundleExecutable</key><string>quaker</string>
<key>CFBundleIconFile</key><string>Quaker.icns</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>$version</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
plutil -lint "$app/Contents/Info.plist"
codesign --force --sign - "$app"
codesign --verify --strict "$app"
ln -s /Applications "$stage/image/Applications"
name="quaker-$version-macos-$arch.dmg"
hdiutil create -quiet -format UDZO -volname Quaker -srcfolder "$stage/image" "$stage/$name"
hdiutil verify "$stage/$name"
mv "$stage/$name" "$dest/$name"
