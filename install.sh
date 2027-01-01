#!/usr/bin/env bash
# Aero-Sync Universal Linux Installer
# Supports Arch/AUR, Debian/Ubuntu/Mint/Pop!_OS (.deb), Fedora/Nobara/Bazzite (.rpm),
# openSUSE, NixOS hint, Void, Alpine, Gentoo, and automatic verified source fallback.
set -euo pipefail

REPO="sathwik4444/aerosync"
API_URL="https://api.github.com/repos/${REPO}/releases/latest"
RAW_BASE="https://raw.githubusercontent.com/${REPO}/main"
INSTALL_PREFIX="${INSTALL_PREFIX:-/usr/local}"

MODE="install"
YES=0
FROM_SOURCE=0
NO_NATIVE_WAYLAND=0
WITH_UDEV=0
ENABLE_SERVICE=0
PURGE=0
REQUESTED_TAG=""

usage() {
    cat <<'EOF'
Aero-Sync Universal Linux Installer

Usage:
  install.sh [OPTIONS]

Options:
  -y, --yes               Run non-interactively (accept defaults)
      --version <TAG>     Install a specific release tag (e.g. v2.0.1)
      --from-source       Build from source via cargo instead of prebuilt packages
      --no-native-wayland Build without ext-image-copy-capture-v1 (Mutter+Portal only)
      --with-udev         Install optional ASUS TUF direct sysfs udev rule
      --enable            Enable and start systemd --user aero-sync service
      --uninstall         Remove aero-sync binary, service, and optional udev rule
      --purge             With --uninstall, also remove ~/.config/aero-sync and cache
  -h, --help              Show this help
EOF
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        -y|--yes) YES=1 ;;
        --version) REQUESTED_TAG="$2"; shift ;;
        --from-source) FROM_SOURCE=1 ;;
        --no-native-wayland) NO_NATIVE_WAYLAND=1 ;;
        --with-udev) WITH_UDEV=1 ;;
        --enable) ENABLE_SERVICE=1 ;;
        --uninstall) MODE="uninstall" ;;
        --purge) PURGE=1 ;;
        -h|--help) usage; exit 0 ;;
        *) echo "[ERROR] Unknown option: $1" >&2; usage; exit 1 ;;
    esac
    shift
done

info() { printf '\033[1;34m[INFO]\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m[WARN]\033[0m %s\n' "$*" >&2; }
err()  { printf '\033[1;31m[ERROR]\033[0m %s\n' "$*" >&2; }

need_cmd() {
    command -v "$1" >/dev/null 2>&1
}

download() {
    local url="$1" dest="$2"
    if need_cmd curl; then
        curl -fsSL "$url" -o "$dest"
    elif need_cmd wget; then
        wget -qO "$dest" "$url"
    else
        err "Neither curl nor wget is installed."
        exit 1
    fi
}

verify_sha256() {
    local sums_file="$1" target_file="$2"
    local base expected actual
    base="$(basename "$target_file")"
    expected="$(awk -v target="$base" '{f=$2; sub(/^\*/, "", f); if (f == target) {print $1; exit}}' "$sums_file")"
    if [ -z "$expected" ]; then
        err "Checksum entry for ${base} not found in SHA256SUMS.txt"
        return 1
    fi
    actual="$(sha256sum "$target_file" | awk '{print $1}')"
    if [ "$expected" != "$actual" ]; then
        err "SHA-256 mismatch for ${base}! Expected ${expected}, got ${actual}"
        return 1
    fi
    info "SHA-256 verified: ${base}"
}

detect_distro() {
    DISTRO_ID="unknown"
    DISTRO_LIKE=""
    if [ -r /etc/os-release ]; then
        # shellcheck disable=SC1091
        . /etc/os-release
        DISTRO_ID="${ID:-unknown}"
        DISTRO_LIKE="${ID_LIKE:-}"
    fi
}

fetch_release_asset_url() {
    local pattern="$1" api_json="$2"
    if need_cmd python3; then
        python3 - "$pattern" "$api_json" <<'PY'
import json, re, sys
pat = re.compile(sys.argv[1])
with open(sys.argv[2]) as f:
    data = json.load(f)
for a in data.get("assets", []):
    name = a.get("name", "")
    if pat.match(name):
        print(a.get("browser_download_url", ""))
        break
PY
    else
        grep -oE '"browser_download_url":[[:space:]]*"[^"]+"' "$api_json" \
            | sed -E 's/.*"([^"]+)"$/\1/' \
            | grep -E "/${pattern}$" \
            | head -n1 || true
    fi
}

install_udev_rule() {
    local src="$1"
    info "Installing optional ASUS TUF direct sysfs udev rule..."
    sudo install -Dm644 "$src" /etc/udev/rules.d/99-aero-sync-leds.rules
    sudo udevadm control --reload-rules
    sudo udevadm trigger --subsystem-match=leds || true
    warn "Ensure your user is in the 'video' group (sudo usermod -aG video \$USER) for direct sysfs mode."
}

post_install() {
    echo ""
    info "Aero-Sync installation complete!"
    if [ "$ENABLE_SERVICE" -eq 1 ] && need_cmd systemctl; then
        systemctl --user daemon-reload || true
        systemctl --user enable --now aero-sync || warn "Could not start user service right now (run manually inside your Wayland session)."
    else
        echo "  Start once      : aero-sync"
        echo "  Check devices   : aero-sync --list-devices"
        echo "  Enable service  : systemctl --user enable --now aero-sync"
    fi
    if ! need_cmd asusctl; then
        echo ""
        warn "asusctl/asusd does not appear to be installed yet."
        echo "  Install asusctl/asusd from your distro repo or https://asus-linux.org/ so Aero-Sync can talk to your keyboard."
    fi
}

do_uninstall() {
    info "Stopping and disabling aero-sync user service (if active)..."
    if need_cmd systemctl; then
        systemctl --user disable --now aero-sync 2>/dev/null || true
    fi

    if need_cmd pacman && pacman -Qi aero-sync-git >/dev/null 2>&1; then
        info "Removing AUR package aero-sync-git..."
        sudo pacman -Rns --noconfirm aero-sync-git || sudo pacman -R --noconfirm aero-sync-git
    elif need_cmd dpkg && dpkg -s aero-sync >/dev/null 2>&1; then
        info "Removing Debian package aero-sync..."
        sudo apt-get remove -y aero-sync
    elif need_cmd rpm && rpm -q aero-sync >/dev/null 2>&1; then
        info "Removing RPM package aero-sync..."
        if need_cmd dnf; then
            sudo dnf remove -y aero-sync
        elif need_cmd zypper; then
            sudo zypper remove -y aero-sync
        else
            sudo rpm -e aero-sync
        fi
    fi

    for p in \
        "/usr/local/bin/aero-sync" \
        "$HOME/.local/bin/aero-sync" \
        "$HOME/.config/systemd/user/aero-sync.service" \
        "/usr/local/lib/systemd/user/aero-sync.service" \
        "/etc/udev/rules.d/99-aero-sync-leds.rules"; do
        if [ -e "$p" ]; then
            if [ -w "$(dirname "$p")" ]; then
                rm -f "$p"
            else
                sudo rm -f "$p"
            fi
        fi
    done

    if need_cmd systemctl; then
        systemctl --user daemon-reload || true
    fi

    if [ "$PURGE" -eq 1 ]; then
        rm -rf "${XDG_CONFIG_HOME:-$HOME/.config}/aero-sync" "${XDG_CACHE_HOME:-$HOME/.cache}/aero-sync"
        info "Removed config and cache directories."
    fi
    info "Aero-Sync uninstalled."
}

print_source_deps_hint() {
    case "$DISTRO_ID $DISTRO_LIKE" in
        *arch*|*manjaro*|*endeavouros*|*cachyos*|*garuda*)
            echo "  sudo pacman -S --needed base-devel rust cargo pkgconf git asusctl gstreamer gst-plugins-base gst-plugins-good gst-plugin-pipewire gst-plugin-va wayland wayland-protocols mesa libdrm libglvnd"
            ;;
        *ubuntu*|*debian*|*pop*|*linuxmint*|*zorin*)
            echo "  sudo apt-get install -y build-essential cargo rustc pkg-config git libglib2.0-dev libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-pipewire gstreamer1.0-vaapi xdg-desktop-portal"
            ;;
        *fedora*|*nobara*|*rhel*|*centos*|*rocky*|*almalinux*)
            echo "  sudo dnf install -y cargo rust gcc binutils pkgconf-pkg-config git gstreamer1-devel gstreamer1-plugins-base-devel gstreamer1-plugins-good pipewire-gstreamer glib2-devel wayland-devel wayland-protocols-devel mesa-libgbm-devel libdrm-devel mesa-libEGL-devel mesa-libGLES-devel"
            ;;
        *opensuse*|*suse*)
            echo "  sudo zypper install -y cargo rust gcc binutils pkg-config git gstreamer-devel gstreamer-plugins-base-devel gstreamer-plugins-good gstreamer-plugin-pipewire glib2-devel wayland-devel wayland-protocols-devel Mesa-libEGL-devel Mesa-libGLESv2-devel libgbm-devel libdrm-devel"
            ;;
        *void*)
            echo "  sudo xbps-install -S rust cargo gcc pkg-config git gstreamer1-devel gst-plugins-base1-devel gst-plugins-good1 pipewire glib-devel wayland-devel wayland-protocols MesaLib-devel libdrm-devel"
            ;;
        *alpine*)
            echo "  sudo apk add cargo rust gcc musl-dev pkgconfig git gstreamer-dev gst-plugins-base-dev gst-plugins-good pipewire glib-dev wayland-dev wayland-protocols mesa-dev libdrm-dev"
            ;;
        *gentoo*)
            echo "  emerge dev-lang/rust media-libs/gstreamer media-libs/gst-plugins-base media-libs/gst-plugins-good media-video/pipewire dev-libs/wayland dev-libs/wayland-protocols media-libs/mesa x11-libs/libdrm"
            ;;
        *)
            echo "  Install: rust, cargo, pkg-config, gstreamer, gst-plugins-base, gst-plugins-good, gst-plugin-pipewire (plus wayland, wayland-protocols>=1.41, mesa/gbm, libdrm, EGL/GLES2 for native Wayland capture)."
            ;;
    esac
}

install_from_source() {
    local work="$1"
    if ! need_cmd cargo; then
        err "cargo not found. Install dependencies first:"
        print_source_deps_hint
        exit 1
    fi

    local src_dir
    if [ -f "./Cargo.toml" ] && grep -q 'name = "aero-sync"' ./Cargo.toml; then
        src_dir="$PWD"
        info "Building from local checkout: ${src_dir}"
    else
        info "Cloning https://github.com/${REPO}.git ..."
        if ! need_cmd git; then
            err "git is required to build from source."
            exit 1
        fi
        src_dir="$work/aerosync"
        git clone --depth 1 "https://github.com/${REPO}.git" "$src_dir"
    fi

    local build_args=(build --locked --release)
    if [ "$NO_NATIVE_WAYLAND" -eq 1 ]; then
        build_args+=(--no-default-features)
    elif [ ! -f /usr/share/wayland-protocols/staging/ext-image-copy-capture/ext-image-copy-capture-v1.xml ]; then
        warn "System wayland-protocols lacks ext-image-copy-capture-v1; building with --no-default-features (Mutter + Portal)."
        build_args+=(--no-default-features)
    fi

    info "Running: cargo ${build_args[*]}"
    (cd "$src_dir" && cargo "${build_args[@]}")

    info "Installing binary to ${INSTALL_PREFIX}/bin/aero-sync ..."
    sudo install -Dm755 "$src_dir/target/release/aero-sync" "${INSTALL_PREFIX}/bin/aero-sync"
    install -Dm644 "$src_dir/aero-sync.service" "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/aero-sync.service"
    if [ "$WITH_UDEV" -eq 1 ]; then
        install_udev_rule "$src_dir/contrib/99-aero-sync-leds.rules"
    fi
}

install_from_tarball() {
    local work="$1" api_json="$2" kind="$3"
    local url sums_url asset sums_file tar_dir
    url="$(fetch_release_asset_url "aero-sync-.*-x86_64-linux-${kind}\\.tar\\.gz" "$api_json")"
    sums_url="$(fetch_release_asset_url "SHA256SUMS\\.txt" "$api_json")"
    if [ -z "$url" ] || [ -z "$sums_url" ]; then
        warn "Prebuilt ${kind} tarball not found in release; falling back to source build."
        install_from_source "$work"
        return
    fi

    asset="$work/$(basename "$url")"
    sums_file="$work/SHA256SUMS.txt"
    info "Downloading $(basename "$url") ..."
    download "$url" "$asset"
    download "$sums_url" "$sums_file"
    verify_sha256 "$sums_file" "$asset"

    tar -xzf "$asset" -C "$work"
    tar_dir="$work/$(basename "$asset" .tar.gz)"
    sudo install -Dm755 "$tar_dir/aero-sync" "${INSTALL_PREFIX}/bin/aero-sync"
    install -Dm644 "$tar_dir/aero-sync.service" "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/aero-sync.service"
    if [ "$WITH_UDEV" -eq 1 ]; then
        install_udev_rule "$tar_dir/contrib/99-aero-sync-leds.rules"
    fi
}

if [ "$MODE" = "uninstall" ]; then
    do_uninstall
    exit 0
fi

detect_distro
ARCH="$(uname -m)"
info "Detected distro: ${DISTRO_ID} (arch: ${ARCH})"

if [ "$DISTRO_ID" = "nixos" ]; then
    info "On NixOS, run directly via flake:"
    echo "  nix run github:${REPO}"
    echo "  or add github:${REPO} to your flake.nix inputs."
    exit 0
fi

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

if [ "$FROM_SOURCE" -eq 1 ] || [ "$ARCH" != "x86_64" ]; then
    if [ "$ARCH" != "x86_64" ]; then
        info "Non-x86_64 architecture (${ARCH}); building from source."
    fi
    install_from_source "$WORK"
    post_install
    exit 0
fi

# Fetch release metadata (supports optional --version <tag>)
if [ -n "$REQUESTED_TAG" ]; then
    API_URL="https://api.github.com/repos/${REPO}/releases/tags/${REQUESTED_TAG}"
fi
API_JSON="$WORK/release.json"
HAVE_RELEASE=0
if download "$API_URL" "$API_JSON" 2>/dev/null; then
    HAVE_RELEASE=1
fi

case "$DISTRO_ID $DISTRO_LIKE" in
    *arch*|*manjaro*|*endeavouros*|*cachyos*|*garuda*|*artix*)
        if need_cmd yay; then
            info "Installing aero-sync-git from AUR via yay..."
            if [ "$YES" -eq 1 ]; then
                yay -S --noconfirm aero-sync-git
            else
                yay -S aero-sync-git
            fi
        elif need_cmd paru; then
            info "Installing aero-sync-git from AUR via paru..."
            if [ "$YES" -eq 1 ]; then
                paru -S --noconfirm aero-sync-git
            else
                paru -S aero-sync-git
            fi
        elif [ "$HAVE_RELEASE" -eq 1 ]; then
            install_from_tarball "$WORK" "$API_JSON" "wayland"
        else
            install_from_source "$WORK"
        fi
        if [ "$WITH_UDEV" -eq 1 ] && [ -f /usr/share/doc/aero-sync-git/99-aero-sync-leds.rules ]; then
            install_udev_rule /usr/share/doc/aero-sync-git/99-aero-sync-leds.rules
        fi
        ;;
    *ubuntu*|*debian*|*pop*|*linuxmint*|*zorin*|*elementary*|*kali*)
        if [ "$HAVE_RELEASE" -eq 1 ]; then
            DEB_URL="$(fetch_release_asset_url 'aero-sync_.*_amd64\.deb' "$API_JSON")"
            SUMS_URL="$(fetch_release_asset_url 'SHA256SUMS\.txt' "$API_JSON")"
            if [ -n "$DEB_URL" ] && [ -n "$SUMS_URL" ]; then
                DEB_FILE="$WORK/$(basename "$DEB_URL")"
                SUMS_FILE="$WORK/SHA256SUMS.txt"
                info "Downloading $(basename "$DEB_URL") ..."
                download "$DEB_URL" "$DEB_FILE"
                download "$SUMS_URL" "$SUMS_FILE"
                verify_sha256 "$SUMS_FILE" "$DEB_FILE"
                info "Installing .deb package..."
                sudo apt-get install -y "$DEB_FILE"
                if [ "$WITH_UDEV" -eq 1 ] && [ -f /usr/share/doc/aero-sync/99-aero-sync-leds.rules ]; then
                    install_udev_rule /usr/share/doc/aero-sync/99-aero-sync-leds.rules
                fi
                post_install
                exit 0
            fi
        fi
        warn "Could not download .deb release; falling back to source build."
        install_from_source "$WORK"
        ;;
    *fedora*|*nobara*|*bazzite*|*rhel*|*centos*|*rocky*|*almalinux*|*opensuse*|*suse*)
        if [ "$HAVE_RELEASE" -eq 1 ]; then
            RPM_URL="$(fetch_release_asset_url 'aero-sync-.*\.x86_64\.rpm' "$API_JSON")"
            SUMS_URL="$(fetch_release_asset_url 'SHA256SUMS\.txt' "$API_JSON")"
            if [ -n "$RPM_URL" ] && [ -n "$SUMS_URL" ]; then
                RPM_FILE="$WORK/$(basename "$RPM_URL")"
                SUMS_FILE="$WORK/SHA256SUMS.txt"
                info "Downloading $(basename "$RPM_URL") ..."
                download "$RPM_URL" "$RPM_FILE"
                download "$SUMS_URL" "$SUMS_FILE"
                verify_sha256 "$SUMS_FILE" "$RPM_FILE"
                if need_cmd rpm-ostree; then
                    info "Detected immutable RPM system (rpm-ostree)."
                    echo "  Run: sudo rpm-ostree install ${RPM_FILE}"
                    exit 0
                elif need_cmd dnf; then
                    info "Installing .rpm package via dnf..."
                    sudo dnf install -y "$RPM_FILE"
                elif need_cmd zypper; then
                    info "Installing .rpm package via zypper..."
                    sudo zypper install -y --allow-unsigned-rpm "$RPM_FILE"
                else
                    sudo rpm -Uvh "$RPM_FILE"
                fi
                if [ "$WITH_UDEV" -eq 1 ] && [ -f /usr/share/doc/aero-sync/99-aero-sync-leds.rules ]; then
                    install_udev_rule /usr/share/doc/aero-sync/99-aero-sync-leds.rules
                fi
                post_install
                exit 0
            fi
        fi
        warn "Could not download .rpm release; falling back to source build."
        install_from_source "$WORK"
        ;;
    *)
        if [ "$HAVE_RELEASE" -eq 1 ]; then
            if [ -f /usr/share/wayland-protocols/staging/ext-image-copy-capture/ext-image-copy-capture-v1.xml ]; then
                install_from_tarball "$WORK" "$API_JSON" "wayland"
            else
                install_from_tarball "$WORK" "$API_JSON" "portal"
            fi
        else
            install_from_source "$WORK"
        fi
        ;;
esac

post_install
