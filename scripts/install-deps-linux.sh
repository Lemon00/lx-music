#!/usr/bin/env bash
# Install GTK4 / ALSA / libxdo development packages needed to compile lx-music-gtk.
# Do not install GTK3: linking both GTK3 and GTK4 makes gtk_init bind to GTK3 and SIGSEGV.
set -euo pipefail

if [[ "$(id -u)" -eq 0 ]]; then
  SUDO=()
else
  SUDO=(sudo)
fi

if command -v apt-get >/dev/null 2>&1; then
  "${SUDO[@]}" apt-get update
  "${SUDO[@]}" apt-get install -y \
    build-essential pkg-config \
    libgtk-4-dev libglib2.0-dev libpango1.0-dev libcairo2-dev \
    libgraphene-1.0-dev libgdk-pixbuf-2.0-dev libasound2-dev \
    libxdo-dev
elif command -v dnf >/dev/null 2>&1; then
  "${SUDO[@]}" dnf install -y \
    gcc gtk4-devel glib2-devel pango-devel cairo-devel \
    graphene-devel gdk-pixbuf2-devel alsa-lib-devel \
    libxdo-devel pkgconf
else
  echo "未识别的发行版：请手动安装 GTK4 开发包。" >&2
  exit 1
fi

if pkg-config --atleast-version=4.12 gtk4; then
  echo "GTK4 $(pkg-config --modversion gtk4)"
else
  echo "软件包已装，但 pkg-config 仍缺少 GTK4 4.12+。" >&2
  exit 1
fi
