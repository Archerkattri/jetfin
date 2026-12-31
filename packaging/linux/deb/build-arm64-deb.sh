#!/usr/bin/env bash
# Builds a Linux arm64 Debian package (.deb) for 64-bit Raspberry Pi OS (Pi 4/5),
# Debian 13+ (trixie) arm64, and Ubuntu 24.04+ arm64.
#
# Unlike the x64 package (which bundles a pinned x64 libmpv archive), the arm64
# package declares `Depends: libmpv2` so Debian/Ubuntu arm64 and Raspberry Pi OS
# supply the distribution's native hardware-accelerated libmpv2 (including
# Raspberry Pi V4L2/DRM-PRIME decode on Pi 4/5).
#
# Usage:
#   packaging/linux/deb/build-arm64-deb.sh <version> <arm64-binary> <output-dir>

set -euo pipefail

if [[ $# -ne 3 ]]; then
  echo "usage: $0 <version> <arm64-binary> <output-dir>" >&2
  exit 2
fi

VERSION="$1"
DEB_VERSION="${VERSION//-/\~}"
BINARY="$2"
OUT_DIR="$3"

if [[ ! -f "$BINARY" ]]; then
  echo "error: arm64 binary not found: $BINARY" >&2
  exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$SCRIPT_DIR/../../.." && pwd)"

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

PKG_ROOT="$STAGE/kattri_${DEB_VERSION}-1_arm64"
mkdir -p \
  "$PKG_ROOT/DEBIAN" \
  "$PKG_ROOT/usr/bin" \
  "$PKG_ROOT/usr/share/applications" \
  "$PKG_ROOT/usr/share/icons/hicolor/scalable/apps" \
  "$PKG_ROOT/usr/share/man/man1" \
  "$PKG_ROOT/usr/share/doc/kattri"

install -m 0755 "$BINARY" "$PKG_ROOT/usr/bin/kattri"
if command -v aarch64-linux-gnu-strip >/dev/null 2>&1; then
  aarch64-linux-gnu-strip --strip-unneeded "$PKG_ROOT/usr/bin/kattri" || true
fi

install -m 0644 "$ROOT/packaging/linux/share/kattri.desktop" \
  "$PKG_ROOT/usr/share/applications/kattri.desktop"
install -m 0644 "$ROOT/packaging/linux/icons/kattri.svg" \
  "$PKG_ROOT/usr/share/icons/hicolor/scalable/apps/kattri.svg"
gzip -9n -c "$ROOT/packaging/linux/share/kattri.1" > "$PKG_ROOT/usr/share/man/man1/kattri.1.gz"
chmod 0644 "$PKG_ROOT/usr/share/man/man1/kattri.1.gz"

install -m 0644 "$ROOT/LICENSE" "$PKG_ROOT/usr/share/doc/kattri/LICENSE"
install -m 0644 "$ROOT/assets/fonts/OFL.txt" "$PKG_ROOT/usr/share/doc/kattri/OFL.txt"
install -m 0644 "$ROOT/NOTICE" "$PKG_ROOT/usr/share/doc/kattri/NOTICE"

cat > "$PKG_ROOT/usr/share/doc/kattri/copyright" <<'COPYRIGHT'
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: Jetfin
Source: https://github.com/Archerkattri/jetfin

Files: *
Copyright: 2026 Jetfin contributors
License: GPL-3.0-only
 On Debian systems, the complete text of the GNU General Public License version 3
 can be found in `/usr/share/common-licenses/GPL-3'.
COPYRIGHT
chmod 0644 "$PKG_ROOT/usr/share/doc/kattri/copyright"

INSTALLED_SIZE="$(du -sk "$PKG_ROOT/usr" | awk '{print $1}')"

cat > "$PKG_ROOT/DEBIAN/control" <<CONTROL
Package: kattri
Version: ${DEB_VERSION}-1
Architecture: arm64
Maintainer: Jetfin <krishiattriwork@gmail.com>
Installed-Size: ${INSTALLED_SIZE}
Section: video
Priority: optional
Homepage: https://github.com/Archerkattri/jetfin
Depends: libmpv2, libc6 (>= 2.38), libgcc-s1, libstdc++6, libudev1, libegl1, libgl1, libdrm2, libgbm1, libxkbcommon-x11-0, libx11-6, libasound2t64 | libasound2
Description: Native Rust desktop client for Jellyfin (ARM64 / Raspberry Pi)
 Jetfin is a native egui + libmpv client for Jellyfin media
 servers. This ARM64 Debian package targets 64-bit Raspberry Pi OS (Pi 4/5),
 Debian 13+ arm64, and Ubuntu 24.04+ arm64 using the system libmpv2 runtime.
CONTROL
chmod 0644 "$PKG_ROOT/DEBIAN/control"

mkdir -p "$OUT_DIR"
DEB_PATH="$OUT_DIR/kattri_${DEB_VERSION}-1_arm64.deb"
# Keep both tar members readable by the offline, cross-platform release verifier.
dpkg-deb --root-owner-group -Zgzip --uniform-compression --build "$PKG_ROOT" "$DEB_PATH" >/dev/null
(
  cd "$OUT_DIR"
  sha256sum "$(basename "$DEB_PATH")" > "$(basename "$DEB_PATH").sha256"
)
echo "$DEB_PATH"
