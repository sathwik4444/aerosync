#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -lt 3 ]; then
    echo "Usage: $0 <version> <binary-path> <output-dir>" >&2
    exit 1
fi

VERSION="$1"
BIN_PATH="$2"
OUT_DIR="$3"
ARCH="${DEB_ARCH:-amd64}"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

PKG_NAME="aero-sync"
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

STAGE="$WORK_DIR/${PKG_NAME}_${VERSION}_${ARCH}"
mkdir -p "$STAGE/DEBIAN"
mkdir -p "$STAGE/usr/bin"
mkdir -p "$STAGE/usr/lib/systemd/user"
mkdir -p "$STAGE/usr/share/doc/${PKG_NAME}"
mkdir -p "$STAGE/usr/share/licenses/${PKG_NAME}"

install -m 755 "$BIN_PATH" "$STAGE/usr/bin/aero-sync"
install -m 644 "$REPO_ROOT/aero-sync.service" "$STAGE/usr/lib/systemd/user/aero-sync.service"
install -m 644 "$REPO_ROOT/contrib/99-aero-sync-leds.rules" "$STAGE/usr/share/doc/${PKG_NAME}/99-aero-sync-leds.rules"
install -m 644 "$REPO_ROOT/README.md" "$STAGE/usr/share/doc/${PKG_NAME}/README.md"
install -m 644 "$REPO_ROOT/LICENSE" "$STAGE/usr/share/licenses/${PKG_NAME}/LICENSE"

INSTALLED_SIZE="$(du -sk "$STAGE/usr" | cut -f1)"

cat > "$STAGE/DEBIAN/control" <<EOF
Package: ${PKG_NAME}
Version: ${VERSION}
Section: utils
Priority: optional
Architecture: ${ARCH}
Installed-Size: ${INSTALLED_SIZE}
Maintainer: Sathwik Inteti <sathwik4444@gmail.com>
Homepage: https://github.com/sathwik4444/aerosync
Depends: libgstreamer1.0-0, gstreamer1.0-plugins-base, gstreamer1.0-plugins-good, gstreamer1.0-pipewire, libglib2.0-0
Recommends: asusctl, gstreamer1.0-vaapi, xdg-desktop-portal
Replaces: aero-sync-git
Conflicts: aero-sync-git
Description: Low-latency Wayland screen-to-keyboard RGB sync for ASUS Aura laptops
 Synchronizes ASUS TUF/ROG keyboard lighting with on-screen colors using
 exact Oklab perceptual color extraction, gamut-preserving chroma mapping,
 and a critically damped spring with 0 Hz idle CPU usage.
EOF

mkdir -p "$OUT_DIR"
dpkg-deb --build --root-owner-group "$STAGE" "$OUT_DIR/${PKG_NAME}_${VERSION}_${ARCH}.deb"
echo "Built $OUT_DIR/${PKG_NAME}_${VERSION}_${ARCH}.deb"
