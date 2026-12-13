#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${1:-$ROOT/dist/linux}"
BIN_NAME="lx-music"

if [[ "$(uname -s)" != Linux || "$(uname -m)" != x86_64 ]]; then
  echo "This package script requires native x86_64 Linux." >&2
  exit 1
fi

# Only allow wiping/writing under $ROOT/dist — refuse /, $HOME, repo root, etc.
# Resolve first; do NOT mkdir the candidate outside dist before the check.
if [[ -L "$ROOT/dist" ]]; then
  echo "refusing symlinked dist directory" >&2
  exit 1
fi
mkdir -p "$ROOT/dist"
DIST_ROOT="$(cd "$ROOT/dist" && pwd -P)"
case "$OUT_DIR" in
  /*) ;;
  *) OUT_DIR="$ROOT/$OUT_DIR" ;;
esac
if ! command -v realpath >/dev/null 2>&1; then
  echo "realpath required to validate OUT_DIR safely" >&2
  exit 1
fi
OUT_ABS="$(realpath -m "$OUT_DIR")"
case "$OUT_ABS" in
  "$DIST_ROOT"/*) ;;
  *)
    echo "refusing OUT_DIR='$OUT_DIR' (resolved $OUT_ABS); must stay under $DIST_ROOT" >&2
    exit 1
    ;;
esac
OUT_DIR="$OUT_ABS"

cd "$ROOT"

if ! command -v pkg-config >/dev/null 2>&1; then
  echo "pkg-config not found" >&2
  exit 1
fi
if ! pkg-config --atleast-version=4.12 gtk4; then
  echo "gtk4 >= 4.12 not found. Ubuntu 24.04+ / Debian 13 / Mint 22:" >&2
  echo "  sudo apt-get install -y build-essential pkg-config libgtk-4-dev libglib2.0-dev libpango1.0-dev libcairo2-dev libgraphene-1.0-dev libgdk-pixbuf-2.0-dev libasound2-dev libxdo-dev" >&2
  echo "Fedora:" >&2
  echo "  sudo dnf install -y gtk4-devel glib2-devel pango-devel cairo-devel graphene-devel gdk-pixbuf2-devel gcc" >&2
  exit 1
fi

echo "==> cargo build --release"
cargo build --release --locked

BUILT="$ROOT/target/release/$BIN_NAME"
if [[ ! -x "$BUILT" ]]; then
  echo "missing $BUILT" >&2
  exit 1
fi

INSTALL_DIR="$OUT_DIR"
OUT_DIR="$(mktemp -d "$DIST_ROOT/.linux-package.XXXXXX")"
TEMP_ARCHIVE=""
trap 'rm -rf -- "$OUT_DIR"; if [[ -n "$TEMP_ARCHIVE" ]]; then rm -f -- "$TEMP_ARCHIVE"; fi' EXIT
cp "$BUILT" "$OUT_DIR/$BIN_NAME"
chmod +x "$OUT_DIR/$BIN_NAME"

mkdir -p "$OUT_DIR/share/icons"
cp -a "$ROOT/resources/icons/." "$OUT_DIR/share/icons/"
cp "$ROOT/scripts/install-linux-desktop.py" "$OUT_DIR/install-desktop.py"

cat > "$OUT_DIR/lx-music.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=LX Music
Comment=LX Music desktop remake
Exec=lx-music
Icon=org.lxmusic.gtk
Terminal=false
Categories=AudioVideo;Audio;Player;
StartupWMClass=org.lxmusic.gtk
EOF
cp "$OUT_DIR/lx-music.desktop" "$OUT_DIR/org.lxmusic.gtk.desktop"

cat > "$OUT_DIR/README.txt" <<EOF
LX Music (Linux)
Run: ./lx-music
Register application menu and icon: python3 ./install-desktop.py
Register after moving the package to its permanent location. No sudo required.
The raw ELF executable may show a generic icon in file managers; use the menu entry.
Needs GTK4 4.12+, ALSA and libxdo runtime libraries on the target system.
Portable data: create a portable/ folder next to the binary.
EOF

mkdir -p "$OUT_DIR/portable"
mkdir -p "$ROOT/dist"
ARCHIVE="$ROOT/dist/lx-music-linux-x64.tar.gz"
TEMP_ARCHIVE="$(mktemp "$DIST_ROOT/.linux-archive.XXXXXX")"
tar -C "$OUT_DIR" -czf "$TEMP_ARCHIVE" .
mkdir -p "$INSTALL_DIR"
cp -a "$OUT_DIR/." "$INSTALL_DIR/"
mv -f -- "$TEMP_ARCHIVE" "$ARCHIVE"
TEMP_ARCHIVE=""
echo "Linux package: $ARCHIVE"
echo "Folder: $INSTALL_DIR"
