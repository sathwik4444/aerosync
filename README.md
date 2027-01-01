# Aero-Sync

![Arch Linux](https://img.shields.io/badge/Arch%20Linux-1793D1?style=for-the-badge&logo=arch-linux&logoColor=white)
![Ubuntu/Debian](https://img.shields.io/badge/Debian%20%2F%20Ubuntu-A81D33?style=for-the-badge&logo=debian&logoColor=white)
![Fedora](https://img.shields.io/badge/Fedora-51A2DA?style=for-the-badge&logo=fedora&logoColor=white)
![NixOS](https://img.shields.io/badge/NixOS-5277C3?style=for-the-badge&logo=nixos&logoColor=white)
![Rust](https://img.shields.io/badge/Rust-000000?style=for-the-badge&logo=rust&logoColor=white)
![AUR Package](https://img.shields.io/aur/version/aero-sync-git?style=for-the-badge&color=blue&label=AUR)
![License](https://img.shields.io/github/license/sathwik4444/aerosync?style=for-the-badge&color=green)

Low-latency, battery-friendly Wayland screen-to-keyboard RGB synchronization for ASUS TUF and ROG laptops running `asusd`.

Aero-Sync v2 extracts dominant screen colors in **exact Björn Ottosson Oklab** perceptual space with gamut-preserving chroma mapping, drives keyboard lighting through a **critically damped second-order spring** (true **0 Hz CPU idle** once settled), and automatically selects the lowest-overhead capture backend available on your compositor.

---

## Quick Install (All Linux Distros)

### One-Command Universal Installer

Auto-detects your distro, downloads the matching verified package from [GitHub Releases](https://github.com/sathwik4444/aerosync/releases) (checking `SHA256SUMS.txt`), or falls back cleanly to building from source:

```bash
curl -fsSL https://raw.githubusercontent.com/sathwik4444/aerosync/main/install.sh | bash
```

Pass flags after `bash -s --` (for example `--enable`, `--with-udev`, `--from-source`, `--no-native-wayland`, or `--uninstall`):

```bash
curl -fsSL https://raw.githubusercontent.com/sathwik4444/aerosync/main/install.sh | bash -s -- --enable
```

---

## Install by Distribution

| Distribution | Method | Status |
| :--- | :--- | :--- |
| **Arch / EndeavourOS / CachyOS / Manjaro** | AUR (`aero-sync-git`) | Live |
| **Ubuntu / Debian / Pop!_OS / Linux Mint** | `.deb` package (GitHub Releases) | Automated via CI |
| **Fedora / Nobara / Bazzite / RHEL-like** | `.rpm` package (GitHub Releases) | Automated via CI |
| **openSUSE Tumbleweed / Leap** | `.rpm` package or source build | Automated via CI |
| **NixOS / Nix** | Flake (`nix run github:sathwik4444/aerosync`) | Included (`flake.nix`) |
| **Void / Alpine / Gentoo / Other Linux** | Prebuilt tarball or `cargo build --release` | Supported |

### Arch Linux (AUR)

```bash
yay -S aero-sync-git
# or
paru -S aero-sync-git
systemctl --user enable --now aero-sync
```

AUR package: https://aur.archlinux.org/packages/aero-sync-git

### Ubuntu / Debian / Pop!_OS / Linux Mint (`.deb`)

Download `aero-sync_<version>_amd64.deb` and `SHA256SUMS.txt` from [GitHub Releases](https://github.com/sathwik4444/aerosync/releases/latest), verify the checksum, and install:

```bash
sha256sum -c --ignore-missing SHA256SUMS.txt
sudo apt install ./aero-sync_*_amd64.deb
systemctl --user enable --now aero-sync
```

> Note: `asusctl` is listed under `Recommends` so `apt install` succeeds even before you add the ASUS Linux repo/package. Install `asusctl`/`asusd` from https://asus-linux.org/ to control keyboard hardware.

### Fedora / Nobara / Bazzite (`.rpm`)

Download `aero-sync-<version>-1.*.x86_64.rpm` and `SHA256SUMS.txt` from [GitHub Releases](https://github.com/sathwik4444/aerosync/releases/latest):

```bash
sha256sum -c --ignore-missing SHA256SUMS.txt
sudo dnf install ./aero-sync-*.x86_64.rpm
# On immutable Fedora/Bazzite:
# sudo rpm-ostree install ./aero-sync-*.x86_64.rpm
systemctl --user enable --now aero-sync
```

> Fedora users can install `asusctl` from the `lukenukem/asus-linux` Copr. A ready-to-use RPM spec is also included at [`packaging/rpm/aero-sync.spec`](packaging/rpm/aero-sync.spec).

### openSUSE Tumbleweed / Leap

```bash
sudo zypper install --allow-unsigned-rpm ./aero-sync-*.x86_64.rpm
systemctl --user enable --now aero-sync
```

*(Or use the universal installer with `--from-source` for native Wayland support linked against openSUSE's libraries.)*

### NixOS / Nix (Flake)

Run directly or add `github:sathwik4444/aerosync` to your flake inputs:

```bash
nix run github:sathwik4444/aerosync
```

*(Flake included at [`flake.nix`](flake.nix); community testing feedback welcome.)*

### Prebuilt Tarballs (Any `x86_64` Linux)

[GitHub Releases](https://github.com/sathwik4444/aerosync/releases/latest) provides two tarballs:

- `aero-sync-<tag>-x86_64-linux-wayland.tar.gz` — full build (`wayland` + `mutter` + `portal`, built on Arch Linux)
- `aero-sync-<tag>-x86_64-linux-portal.tar.gz` — portable build (`mutter` + `portal`, built on Ubuntu 24.04)

```bash
tar -xzf aero-sync-*.tar.gz
cd aero-sync-*/
sudo install -Dm755 aero-sync /usr/local/bin/aero-sync
install -Dm644 aero-sync.service ~/.config/systemd/user/aero-sync.service
systemctl --user daemon-reload && systemctl --user enable --now aero-sync
```

---

## Build from Source

### Dependencies by Distro

- **Arch Linux:**
  ```bash
  sudo pacman -S --needed base-devel rust cargo pkgconf git asusctl \
    gstreamer gst-plugins-base gst-plugins-good gst-plugin-pipewire gst-plugin-va \
    wayland wayland-protocols mesa libdrm libglvnd
  ```
- **Ubuntu / Debian / Pop!_OS / Mint:**
  ```bash
  sudo apt-get install -y build-essential cargo rustc pkg-config git \
    libglib2.0-dev libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
    gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-pipewire \
    gstreamer1.0-vaapi xdg-desktop-portal
  ```
- **Fedora / Nobara:**
  ```bash
  sudo dnf install -y cargo rust gcc binutils pkgconf-pkg-config git \
    gstreamer1-devel gstreamer1-plugins-base-devel gstreamer1-plugins-good \
    pipewire-gstreamer glib2-devel wayland-devel wayland-protocols-devel \
    mesa-libgbm-devel libdrm-devel mesa-libEGL-devel mesa-libGLES-devel
  ```
- **openSUSE:**
  ```bash
  sudo zypper install -y cargo rust gcc binutils pkg-config git \
    gstreamer-devel gstreamer-plugins-base-devel gstreamer-plugins-good \
    gstreamer-plugin-pipewire glib2-devel wayland-devel wayland-protocols-devel \
    Mesa-libEGL-devel Mesa-libGLESv2-devel libgbm-devel libdrm-devel
  ```
- **Void Linux:**
  ```bash
  sudo xbps-install -S rust cargo gcc pkg-config git gstreamer1-devel \
    gst-plugins-base1-devel gst-plugins-good1 pipewire glib-devel \
    wayland-devel wayland-protocols MesaLib-devel libdrm-devel
  ```
- **Alpine Linux:**
  ```bash
  sudo apk add cargo rust gcc musl-dev pkgconfig git gstreamer-dev \
    gst-plugins-base-dev gst-plugins-good pipewire glib-dev \
    wayland-dev wayland-protocols mesa-dev libdrm-dev
  ```
- **Gentoo:**
  ```bash
  emerge dev-lang/rust media-libs/gstreamer media-libs/gst-plugins-base \
    media-libs/gst-plugins-good media-video/pipewire dev-libs/wayland \
    dev-libs/wayland-protocols media-libs/mesa x11-libs/libdrm
  ```

### Compile & Install

```bash
git clone https://github.com/sathwik4444/aerosync.git
cd aerosync

# Full build (native Wayland ext-image-copy-capture-v1 + Mutter + Portal):
cargo build --locked --release

# Or if your distro ships wayland-protocols < 1.41 (Mutter + Portal only):
cargo build --locked --release --no-default-features

sudo install -Dm755 target/release/aero-sync /usr/local/bin/aero-sync
install -Dm644 aero-sync.service ~/.config/systemd/user/aero-sync.service
systemctl --user daemon-reload && systemctl --user enable --now aero-sync
```

*(Note on third-party stores: publishing to `crates.io`, Fedora Copr, Ubuntu PPA, and official distro repositories requires separate maintainer accounts/submissions and is not automated yet. Packaging files are kept ready in `packaging/`.)*

---

## Features

- **Triple-Backend Automatic Capture** (zero popups where supported):
  1. **Native Wayland `ext-image-copy-capture-v1`** (Hyprland, Sway, niri, river, labwc, and other supporting compositors) — zero portal popup, zero PipeWire/GStreamer runtime overhead, 2-pass **DMA-BUF EGL/GLES2** `128×72 → 32×18` stratified bilinear downscaler with safe async buffer creation and `wl_shm` fallback.
  2. **GNOME Mutter ScreenCast D-Bus** — zero portal popup on GNOME Wayland using zero-copy VA-API DMA-BUF (`vapostproc`) with pre-scale buffer rate limiting and software fallback.
  3. **XDG Desktop Portal (`ashpd`)** — universal Wayland fallback (KDE Plasma, sandboxed environments, etc.) with persistent restore tokens (`0600`), automatic stale-token recovery, and clean session teardown.
- **Exact Oklab Color Engine**:
  - Compile-once sRGB linearization LUT + exact linear-sRGB ↔ Oklab transforms.
  - Hue-preserving gamut mapping (reduces chroma at constant hue and lightness instead of clipping RGB channels independently).
  - Spatial center weighting + chroma salience + black-floor fade (keeps vivid accents on dark IDEs, terminals, and movies while dropping pitch-black frames to `(0, 0, 0)`).
  - 2-frame single-frame white-flash damper + adaptive temporal EMA + perceptual hysteresis deadband (`deltaE > 0.015`).
- **Critically Damped Oklab Spring ($\zeta = 1.0$)**:
  - Real monotonic `dt`, 3 substeps for unconditional stability, adaptive natural frequency ($\omega_n \in [11, 34]\text{ rad/s}$) — smooth on subtle shifts, instant on scene cuts, **no overshoot**, and **0 Hz wakeup** when settled.
- **Universal ASUS Aura & EC Safety**:
  - Dynamic D-Bus introspection under `/xyz/ljones/aura/*` (supports TUF `/tuf` as well as ROG USB-PID nodes like `/19b6`, `/1866`, etc.).
  - Optional zero-D-Bus direct sysfs `kbd_rgb_mode` fast path (`cmd=1`, non-persistent RAM write) on ASUS TUF with automatic permanent fallback to `asusd` D-Bus.
  - EC-safe write pacing (default **30 Hz AC / 25 Hz battery**) with automatic **250 ms backoff** if any hardware write takes `> 10 ms`.
  - Saves your previous Aura mode/color on startup and restores it cleanly on `SIGINT` or `SIGTERM` (configurable via `--exit-mode`).
- **Lifecycle Aware**:
  - Automatically adapts FPS on AC vs battery via `UPower`.
  - Pauses capture completely (**0% CPU/GPU**) when keyboard backlight is `0`, screen is locked (`logind` / `ScreenSaver`), or system is suspending (`PrepareForSleep`).
- **Measured on ASUS TUF Gaming F15 FX507VV (Hyprland Wayland)**:
  - Binary size: **2.9 MB** (`1.3 MB` `.pkg.tar.zst`)
  - Runtime footprint: **`~1.4%` CPU** active startup, **0 Hz idle** once settled, **`~52 MB` RSS** (EGL/DMA-BUF)
  - Direct sysfs write latency: **`0.34–1.29 ms`** (`0` EC stalls over 2,656 logged updates)

---

## Usage & CLI

```bash
# Run with automatic backend detection
aero-sync

# Inspect detected Aura controllers, sysfs fast path, backends, and GStreamer plugins
aero-sync --list-devices

# Preview extracted RGB hex values without touching keyboard LEDs
aero-sync --dry-run

# Test keyboard hardware lighting for 3 seconds (then restore)
aero-sync --test-color "#00D8FF"

# Force a specific backend and target monitor
aero-sync --backend wayland --output eDP-1

# Tune saturation, FPS caps, and exit behavior
aero-sync --saturation 1.5 --fps-ac 30 --fps-bat 20 --exit-mode restore

# Generate a starter config file
mkdir -p ~/.config/aero-sync
aero-sync --print-default-config > ~/.config/aero-sync/config.json
```

### Exit Modes (`--exit-mode`)

- `restore` (default): restores the Aura mode and color active before Aero-Sync started.
- `off`: fades keyboard RGB smoothly to black (`#000000`).
- `keep`: leaves the last synchronized color active.

### Configuration File

Default location: `$XDG_CONFIG_HOME/aero-sync/config.json` (usually `~/.config/aero-sync/config.json`). CLI flags override file settings.

```json
{
  "backend": "auto",
  "output": null,
  "aura_path": null,
  "fps_ac": 30,
  "fps_bat": 25,
  "saturation": 1.38,
  "center_weight": 0.9,
  "black_floor": 0.115,
  "hysteresis": 0.015,
  "direct_sysfs": true,
  "pause_on_lock": true,
  "pause_on_sleep": true,
  "pause_on_zero_brightness": true,
  "exit_mode": "restore"
}
```

---

## Capture Backend Comparison

| Backend | Compositors | Portal Popup | Runtime Deps | Idle Overhead |
| :--- | :--- | :---: | :--- | :--- |
| `wayland` | Hyprland, Sway, niri, river, labwc, etc. | No | `wayland`, `gbm`, `libdrm`, `EGL/GLES2` (`wl_shm` fallback) | Zero idle redraws + 0 Hz spring |
| `mutter` | GNOME Shell (Wayland) | No | PipeWire + GStreamer (`vapostproc` optional) | Event-driven `AppSink` + 0 Hz spring |
| `portal` | KDE Plasma, sandboxed & fallback Wayland | Once (persisted) | `xdg-desktop-portal` + PipeWire + GStreamer | Event-driven `AppSink` + 0 Hz spring |

---

## Optional: Direct Sysfs Fast Path (ASUS TUF)

On ASUS TUF laptops, `kbd_rgb_mode` is root-owned by default, so Aero-Sync talks through `asusd` D-Bus automatically. If you want zero-D-Bus non-persistent (`cmd=1`) updates via the `video` group, install the optional rule in [`contrib/99-aero-sync-leds.rules`](contrib/99-aero-sync-leds.rules):

```bash
sudo install -Dm644 contrib/99-aero-sync-leds.rules /etc/udev/rules.d/99-aero-sync-leds.rules
sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=leds
```

Pass `--no-direct-sysfs` or set `"direct_sysfs": false` to force `asusd` D-Bus at any time.

---

## Uninstall

```bash
curl -fsSL https://raw.githubusercontent.com/sathwik4444/aerosync/main/install.sh | bash -s -- --uninstall
# Add --purge to also remove ~/.config/aero-sync and ~/.cache/aero-sync
```

---

## Supported Devices

### Tested

- ASUS TUF Gaming F15 FX507VV (single-zone RGB, Arch Linux + Hyprland & GNOME Wayland)

### Experimental / Community Reports Welcome

- ASUS ROG series (discovered dynamically via `/xyz/ljones/aura/<usb_pid>`)
- 4-zone and per-key RGB keyboards (currently synced as uniform static color via `LedModeData`)

---

## Troubleshooting

- **No Aura controller found**: Verify `asusd` is running (`systemctl status asusd`) and run `aero-sync --list-devices`.
- **Hyprland crash during lock/unlock with `render:direct_scanout = 1`**: Aero-Sync pauses capture on `logind` lock/unlock automatically; if your Hyprland build hits `CHyprOpenGLImpl::begin` aborts during transitions, set `render:direct_scanout = 0` in your Hyprland config.
- **Portal prompt appears repeatedly**: Check that `xdg-desktop-portal` and your compositor's portal backend (`xdg-desktop-portal-gtk`, `xdg-desktop-portal-kde`, `xdg-desktop-portal-hyprland`, etc.) are installed and running.
- **Want to verify without an ASUS laptop**: Run `aero-sync --dry-run` to inspect live Oklab color extraction on your desktop.

---

## License

Distributed under the [MIT License](LICENSE).

## Acknowledgments

- [Björn Ottosson](https://bottosson.github.io/posts/oklab/) for the Oklab perceptual color space
- [ASUS Linux](https://asus-linux.org/) (`asusctl` / `asusd`)
- Wayland Protocols (`ext-image-copy-capture-v1`, `linux-dmabuf-v1`)
- GStreamer, ASHPD, zbus, and the Arch Linux community
