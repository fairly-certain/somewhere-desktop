#!/usr/bin/env bash
# Build and install somewhere-desktop binary, hicolor icons, and .desktop launcher on Linux.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DESKTOP_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"

PROFILE="${PROFILE:-release}"
BIN_DIR="${HOME}/.local/bin"
ICON_ROOT="${HOME}/.local/share/icons/hicolor"
APP_DIR="${HOME}/.local/share/applications"

CARGO_FLAGS=(--release)
TARGET_SUBDIR="release"
if [[ "$PROFILE" == "dev" || "$PROFILE" == "debug" ]]; then
  CARGO_FLAGS=()
  TARGET_SUBDIR="debug"
fi

echo "Building somewhere-desktop ($PROFILE, plugged-in-live)..."
cargo build --manifest-path "$DESKTOP_DIR/Cargo.toml" --features plugged-in-live "${CARGO_FLAGS[@]}"

mkdir -p "$BIN_DIR" "$APP_DIR"
install -m 0755 "$DESKTOP_DIR/target/$TARGET_SUBDIR/somewhere-desktop" "$BIN_DIR/somewhere-desktop"

for size in 16 32 48 64 128 256 512; do
  src="$DESKTOP_DIR/assets/icons/png/icon_${size}.png"
  if [[ -f "$src" ]]; then
    mkdir -p "$ICON_ROOT/${size}x${size}/apps"
    install -m 0644 "$src" "$ICON_ROOT/${size}x${size}/apps/somewhere-desktop.png"
  fi
done
if [[ -f "$DESKTOP_DIR/assets/brand/somewhere-icon-fullbleed.svg" ]]; then
  mkdir -p "$ICON_ROOT/scalable/apps"
  install -m 0644 "$DESKTOP_DIR/assets/brand/somewhere-icon-fullbleed.svg" "$ICON_ROOT/scalable/apps/somewhere-desktop.svg"
fi

cat >"$APP_DIR/somewhere-desktop.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Somewhere
Comment=Manage isolated development machines, unified ingress, and multi-VPN tunnels
Exec=$BIN_DIR/somewhere-desktop
Icon=somewhere-desktop
Terminal=false
Categories=Development;System;Network;
StartupWMClass=somewhere-desktop
EOF

if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -f -t "$ICON_ROOT" >/dev/null 2>&1 || true
fi

echo "Installed $BIN_DIR/somewhere-desktop, hicolor icons, and $APP_DIR/somewhere-desktop.desktop"
