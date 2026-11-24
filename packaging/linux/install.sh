#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
BIN_SRC="$ROOT_DIR/target/release/karec"
BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}"
APP_DIR="$DATA_DIR/applications"
ICON_DIR="$DATA_DIR/icons/hicolor/scalable/apps"

if [ ! -x "$BIN_SRC" ] || [ "${1:-}" = "--rebuild" ]; then
    echo "Building karec (release)..."
    cargo build --release -p karec-app --manifest-path "$ROOT_DIR/Cargo.toml"
fi

mkdir -p "$BIN_DIR" "$APP_DIR" "$ICON_DIR"
install -Dm755 "$BIN_SRC" "$BIN_DIR/karec"
install -Dm644 "$ROOT_DIR/packaging/linux/karec.desktop" "$APP_DIR/karec.desktop"
install -Dm644 "$ROOT_DIR/assets/icon.svg" "$ICON_DIR/karec.svg"

command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -f -t "$DATA_DIR/icons/hicolor" >/dev/null 2>&1 || true

echo "Installed $BIN_DIR/karec, $APP_DIR/karec.desktop, $ICON_DIR/karec.svg"
