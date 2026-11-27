#!/usr/bin/env bash
set -euo pipefail

cd -- "$(dirname -- "$0")/.."
[[ $(uname -s) == Linux ]] || { echo 'Build this package on Linux.' >&2; exit 1; }
manifest=desktop/Cargo.toml
build_dir=${CARGO_TARGET_DIR:-desktop/target}
cargo build --locked --release --manifest-path "$manifest" --bin quaker --target-dir "$build_dir"
binary="$build_dir/release/quaker"
version=$("$binary" --version)
name="quaker-${version#Quaker }-linux-$(uname -m)"
dest="$PWD/target/dist"
mkdir -p "$dest"
stage=$(mktemp -d "$dest/.quaker-package.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
install -Dm755 "$binary" "$stage/$name/quaker"
strip --strip-unneeded "$stage/$name/quaker"
install -Dm644 desktop/licenses/gpui-input-APACHE-2.0.txt "$stage/$name/licenses/gpui-input-APACHE-2.0.txt"
tar -czf "$stage/package.tar.gz" -C "$stage" "$name"
mv -- "$stage/package.tar.gz" "$dest/$name.tar.gz"
printf '%s\n' "$dest/$name.tar.gz"
