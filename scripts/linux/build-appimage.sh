#!/usr/bin/env bash
set -euo pipefail
root=$1 arch=$2 output=$3
case $arch in
    x86_64) digest=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d ;;
    aarch64) digest=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444 ;;
    *) echo "Unsupported AppImage architecture: $arch" >&2; exit 1 ;;
esac
# The AppImage type 2 runtime locates the SquashFS immediately after its ELF.
runtime="$output.runtime"
curl -fsSL --retry 3 "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-$arch" -o "$runtime"
echo "$digest  $runtime" | sha256sum -c -
app_id=dev.quaker.desktop
sed 's|^Exec=/usr/bin/quaker$|Exec=quaker|' "$root/usr/share/applications/$app_id.desktop" > "$root/$app_id.desktop"
ln -s usr/bin/quaker "$root/AppRun"
ln -s "usr/share/icons/hicolor/512x512/apps/$app_id.png" "$root/$app_id.png"
ln -s "$app_id.png" "$root/.DirIcon"

# Ship the X11 keyboard/client libraries alongside Quaker. Leave libc and
# graphics drivers to the host. RUNPATH keeps these private to this process.
binary="$root/usr/bin/quaker"
mkdir -p "$root/usr/lib"
libraries=$(ldd "$binary")
while read -r soname arrow path _; do
    case "$soname" in
        libxcb*.so.*|libxkbcommon*.so.*|libXau.so.*|libXdmcp.so.*|libbsd.so.*|libmd.so.*)
            [[ $arrow == '=>' && -f $path ]]
            install -m644 "$path" "$root/usr/lib/$soname"
            patchelf --set-rpath '$ORIGIN' "$root/usr/lib/$soname"
            # Debian-family builds provide the corresponding redistribution notices.
            real=$(realpath "$path")
            owner=$(dpkg-query -S "$real" 2>/dev/null || dpkg-query -S "/${real#/usr/}")
            package=${owner%%:*}
            install -Dm644 "/usr/share/doc/$package/copyright" "$root/usr/share/doc/$package/copyright"
            ;;
    esac
done <<< "$libraries"
patchelf --set-rpath '$ORIGIN/../lib' "$binary"
mksquashfs "$root" "$output.squashfs" -noappend -all-root -comp gzip -no-progress
cat "$runtime" "$output.squashfs" > "$output"
chmod 755 "$output"
