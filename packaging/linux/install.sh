#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
BIN_SRC="$ROOT_DIR/target/release/rhea"
if [ -x "$ROOT_DIR/rhea" ]; then
    BIN_SRC="$ROOT_DIR/rhea"
fi
BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}"
APP_DIR="$DATA_DIR/applications"
ICON_DIR="$DATA_DIR/icons/hicolor/scalable/apps"

if [ ! -x "$BIN_SRC" ] || [ "${1:-}" = "--rebuild" ]; then
    echo "Building rhea (release)..."
    cargo build --release -p rhea-app --manifest-path "$ROOT_DIR/Cargo.toml"
fi

mkdir -p "$BIN_DIR" "$APP_DIR" "$ICON_DIR"
install -Dm755 "$BIN_SRC" "$BIN_DIR/rhea"
install -Dm644 "$ROOT_DIR/packaging/linux/rhea.desktop" "$APP_DIR/rhea.desktop"
install -Dm644 "$ROOT_DIR/assets/icon.svg" "$ICON_DIR/rhea.svg"

command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -f -t "$DATA_DIR/icons/hicolor" >/dev/null 2>&1 || true

echo "Installed $BIN_DIR/rhea, $APP_DIR/rhea.desktop, $ICON_DIR/rhea.svg"
