#!/usr/bin/env sh
# Builds Gideon and installs it for the current user on a freedesktop Linux
# desktop (GNOME, KDE, and the like): both binaries, a launcher, and the icon
# series build.rs derived from icon/gideon.png.
#
#   sh scripts/install_linux.sh         install into ~/.local
#   PREFIX=/usr/local sudo -E sh scripts/install_linux.sh
#   sh scripts/install_linux.sh --uninstall
#
# Build prerequisites (Debian/Ubuntu names): build-essential pkg-config
# libasound2-dev libxkbcommon-dev libwayland-dev. Rust comes from rustup;
# rust-toolchain.toml selects the nightly it needs.
#
# The launcher starts the desktop shell in DATADIR, where it keeps
# evidence.sqlite and office.sqlite. The data is never touched by --uninstall.
set -eu

APP_ID=io.github.liminalism.Gideon
PREFIX=${PREFIX:-$HOME/.local}
BINDIR=$PREFIX/bin
SHAREDIR=$PREFIX/share
DATADIR=${GIDEON_DATA_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/gideon}

refresh_caches() {
    if command -v gtk-update-icon-cache >/dev/null 2>&1; then
        gtk-update-icon-cache -q -t -f "$SHAREDIR/icons/hicolor" || true
    fi
    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database -q "$SHAREDIR/applications" || true
    fi
}

if [ "${1:-}" = "--uninstall" ]; then
    rm -f "$BINDIR/gideon" "$BINDIR/gideon-desktop" \
        "$SHAREDIR/applications/$APP_ID.desktop"
    rm -f "$SHAREDIR"/icons/hicolor/*/apps/"$APP_ID".png
    refresh_caches
    echo "Removed Gideon from $PREFIX. Data in $DATADIR was left in place."
    exit 0
fi

cd "$(dirname "$0")/.."

# Cargo's JSON messages name the binaries it built and the OUT_DIR where
# build.rs wrote the icons, wherever the target directory happens to be.
messages=$(cargo build --release --features gui-liminal --bins \
    --message-format=json-render-diagnostics)
out_dir=$(printf '%s\n' "$messages" \
    | grep '"reason":"build-script-executed"' | grep '#gideon@' \
    | sed 's/.*"out_dir":"\([^"]*\)".*/\1/' | tail -n 1)
executables=$(printf '%s\n' "$messages" \
    | grep '"reason":"compiler-artifact"' | grep '"executable":"/' \
    | sed 's/.*"executable":"\([^"]*\)".*/\1/')

if [ -z "$out_dir" ] || [ ! -d "$out_dir/icons" ]; then
    echo "error: could not find the icons build.rs generated" >&2
    exit 1
fi

for name in gideon gideon-desktop; do
    binary=$(printf '%s\n' "$executables" | grep "/$name\$" | tail -n 1)
    if [ -z "$binary" ]; then
        echo "error: cargo did not report a $name executable" >&2
        exit 1
    fi
    install -Dm755 "$binary" "$BINDIR/$name"
done

for size_dir in "$out_dir"/icons/*x*; do
    size=$(basename "$size_dir")
    install -Dm644 "$size_dir/gideon.png" "$SHAREDIR/icons/hicolor/$size/apps/$APP_ID.png"
done

mkdir -p "$DATADIR" "$SHAREDIR/applications"
sed -e "s|@BINDIR@|$BINDIR|g" -e "s|@DATADIR@|$DATADIR|g" \
    "packaging/linux/$APP_ID.desktop" >"$SHAREDIR/applications/$APP_ID.desktop"
chmod 644 "$SHAREDIR/applications/$APP_ID.desktop"

refresh_caches

echo "Installed Gideon into $PREFIX (data directory: $DATADIR)."
case ":$PATH:" in
*":$BINDIR:"*) ;;
*) echo "note: $BINDIR is not on PATH; the launcher works regardless." ;;
esac
