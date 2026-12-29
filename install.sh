#!/usr/bin/env bash
# One-step setup: install build/runtime deps, build, and install
# mhfu-hpbar-wl to ~/.local/bin with a desktop entry and default config.
# Usage: ./install.sh [--launch] [--uninstall]
set -euo pipefail
cd "$(dirname "$0")"

BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
APP_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
CONFIG_DIR="$HOME/.config/mhfu-hpbar"
BIN="$BIN_DIR/mhfu-hpbar-wl"
DESKTOP="$APP_DIR/mhfu-hpbar.desktop"

uninstall() {
    rm -f "$BIN" "$DESKTOP"
    echo "Removed $BIN and $DESKTOP (config kept at $CONFIG_DIR)"
    exit 0
}
for a in "$@"; do [ "$a" = "--uninstall" ] && uninstall; done

# --- 1. System dependencies (best effort, per distro) -------------------
need=""
command -v cargo >/dev/null || need="$need rust"
pkg-config --exists gtk4 2>/dev/null || need="$need gtk4"
{ pkg-config --exists gtk4-layer-shell-1 2>/dev/null || pkg-config --exists gtk4-layer-shell-0 2>/dev/null || [ -f /usr/include/gtk4-layer-shell/gtk4-layer-shell.h ]; } || need="$need gtk4-layer-shell"
if [ -n "$need" ]; then
    echo "Missing:$need — installing..."
    if command -v pacman >/dev/null; then
        sudo pacman -S --needed --noconfirm base-devel rust gtk4 gtk4-layer-shell
    elif command -v apt-get >/dev/null; then
        sudo apt-get update -qq
        sudo apt-get install -y cargo libgtk-4-dev libgtk4-layer-shell-dev pkg-config
    elif command -v dnf >/dev/null; then
        sudo dnf install -y cargo gtk4-devel gtk-layer-shell-devel pkgconf-pkg-config
    else
        echo "ERROR: no supported package manager (pacman/apt/dnf) found." >&2
        echo "Install manually: Rust (cargo), GTK4 dev, gtk4-layer-shell dev, pkg-config." >&2
        exit 1
    fi
fi
command -v cargo >/dev/null || { echo "ERROR: cargo still not on PATH (restart your shell?)." >&2; exit 1; }

# --- 2. Build & install ---------------------------------------------------
echo "Building (release)..."
cargo build --release --locked 2>/dev/null || cargo build --release
mkdir -p "$BIN_DIR" "$APP_DIR" "$CONFIG_DIR"
install -m755 target/release/mhfu-hpbar-wl "$BIN"

cat > "$DESKTOP" <<EOF
[Desktop Entry]
Type=Application
Name=MHFU HP Bar
Comment=Live Monster Hunter Freedom Unite HP overlay for PPSSPP
Exec=$BIN
Icon=utilities-system-monitor
Terminal=false
Categories=Utility;Game;
StartupWMClass=dev.mhfu.hpbar
EOF

# Seed defaults only if the user has none yet (app also creates this itself).
[ -f "$CONFIG_DIR/config.txt" ] || printf 'poll_secs=1\nthreshold=400\nshow_small=true\n' > "$CONFIG_DIR/config.txt"

command -v update-desktop-database >/dev/null && update-desktop-database "$APP_DIR" 2>/dev/null || true

cat <<EOF

Done!
  Binary : $BIN
  Menu   : "MHFU HP Bar" in your applications
  Config : $CONFIG_DIR/config.txt
  Uninstall: ./install.sh --uninstall

To use: start PPSSPP with the remote debugger enabled (port 45593),
enter a quest in MHFU (ULUS10391), then run:  mhfu-hpbar-wl
(Right-click the overlay, or run mhfu-hpbar-wl --settings, for settings.)
EOF

case ":$PATH:" in
    *":$BIN_DIR:"*) ;;
    *) echo "NOTE: $BIN_DIR is not on your PATH — add it (e.g. export PATH=\"$BIN_DIR:\$PATH\" in ~/.profile), or launch from your applications menu." ;;
esac

if [ "${WAYLAND_DISPLAY:-}" = "" ]; then
    echo "NOTE: WAYLAND_DISPLAY is unset — this overlay needs a Wayland session with wlr-layer-shell."
fi

for a in "$@"; do
    if [ "$a" = "--launch" ]; then exec "$BIN" ${LAUNCH_ARGS:-}; fi
done
