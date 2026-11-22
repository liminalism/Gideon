#!/usr/bin/env sh
# Builds Gideon on macOS and assembles dist/Gideon.app: the desktop shell, the
# CLI beside it, and Gideon.icns made from the iconset build.rs derived from
# icon/gideon.png.
#
#   sh scripts/bundle_macos.sh              build for this Mac's architecture
#   TARGET=aarch64-apple-darwin sh scripts/bundle_macos.sh
#
# Needs the Xcode command line tools (for iconutil and the linker) and rustup;
# rust-toolchain.toml selects the nightly it needs. The bundle is unsigned:
# on first launch, right-click it and choose Open, or run
# `xattr -dr com.apple.quarantine dist/Gideon.app` on a copy you built.
#
# Finder starts apps in /, so the bundle's launcher moves to
# ~/Library/Application Support/Gideon, where the desktop shell keeps
# evidence.sqlite and office.sqlite.
set -eu

cd "$(dirname "$0")/.."

target_args=
if [ -n "${TARGET:-}" ]; then
    target_args="--target $TARGET"
fi

# shellcheck disable=SC2086 # target_args is deliberately split
messages=$(cargo build --release --features gui-liminal --bins $target_args \
    --message-format=json-render-diagnostics)
out_dir=$(printf '%s\n' "$messages" \
    | grep '"reason":"build-script-executed"' | grep '#gideon@' \
    | sed 's/.*"out_dir":"\([^"]*\)".*/\1/' | tail -n 1)
executables=$(printf '%s\n' "$messages" \
    | grep '"reason":"compiler-artifact"' | grep '"executable":"/' \
    | sed 's/.*"executable":"\([^"]*\)".*/\1/')

if [ -z "$out_dir" ] || [ ! -d "$out_dir/Gideon.iconset" ]; then
    echo "error: could not find the iconset build.rs generated" >&2
    exit 1
fi

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
app=dist/Gideon.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"

for name in gideon gideon-desktop; do
    binary=$(printf '%s\n' "$executables" | grep "/$name\$" | tail -n 1)
    if [ -z "$binary" ]; then
        echo "error: cargo did not report a $name executable" >&2
        exit 1
    fi
    cp "$binary" "$app/Contents/MacOS/$name"
done

cat >"$app/Contents/MacOS/Gideon" <<'LAUNCHER'
#!/bin/sh
# CFBundleExecutable: give the desktop shell a writable working directory.
data="$HOME/Library/Application Support/Gideon"
mkdir -p "$data" && cd "$data" || exit 1
# Older macOS passes a -psn_ process serial number; never take it for a path.
case "${1:-}" in -psn_*) shift ;; esac
exec "$(dirname "$0")/gideon-desktop" "$@"
LAUNCHER
chmod 755 "$app/Contents/MacOS/Gideon"

sed "s/@VERSION@/$version/g" packaging/macos/Info.plist >"$app/Contents/Info.plist"
iconutil -c icns "$out_dir/Gideon.iconset" -o "$app/Contents/Resources/Gideon.icns"
printf 'APPL????' >"$app/Contents/PkgInfo"

echo "Built $app ($version). Drag it to /Applications to install."
