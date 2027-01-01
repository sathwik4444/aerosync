# Aero-Sync

![Arch Linux](https://img.shields.io/badge/Arch%20Linux-1793D1?style=for-the-badge&logo=arch-linux&logoColor=white)
![Rust](https://img.shields.io/badge/Rust-000000?style=for-the-badge&logo=rust&logoColor=white)
![AUR Package](https://img.shields.io/aur/version/aero-sync-git?style=for-the-badge&color=blue&label=AUR)
![License](https://img.shields.io/github/license/sathwik4444/aerosync?style=for-the-badge&color=green)

Low-latency, battery-friendly Wayland screen-to-keyboard RGB synchronization for ASUS TUF and ROG laptops running `asusd`.

Aero-Sync v2.0 extracts dominant screen colors in **exact Björn Ottosson Oklab** perceptual space with gamut-preserving chroma mapping, drives keyboard lighting through a **critically damped second-order spring** (true **0 Hz CPU idle** once settled), and automatically selects the lowest-overhead capture backend available on your compositor.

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
- **Diagnostics & Configuration**:
  - Built-in `--list-devices`, `--dry-run`, `--test-color #RRGGBB`, `--print-default-config`, CLI flags, and optional JSON config file.

---

## Quick Install (Arch Linux)

```bash
yay -S aero-sync-git
```

AUR package: https://aur.archlinux.org/packages/aero-sync-git

Enable and start the user service:

```bash
systemctl --user enable --now aero-sync
```

Check status and logs:

```bash
systemctl --user status aero-sync
journalctl --user -u aero-sync -f
```

---

## Manual Build (Arch, Fedora, Ubuntu, Debian, etc.)

### Dependencies

- **Required (all builds)**: `rustc` / `cargo`, `pkg-config`, `asusctl` / `asusd`, `gstreamer`, `gst-plugins-base`, `gst-plugins-good`, `gst-plugin-pipewire`
- **Recommended (native Wayland backend, enabled by default)**: `wayland`, `wayland-protocols` (`>= 1.41`), `mesa` / `libgbm`, `libdrm`, `libglvnd` (EGL/GLES2), C compiler (`cc`/`gcc`)
- **Optional**: `gst-plugin-va` (Intel/AMD VA-API zero-copy acceleration for Mutter/Portal backends), `xdg-desktop-portal` (universal Wayland fallback)

### Build with default features (native Wayland + Mutter + Portal)

```bash
git clone https://github.com/sathwik4444/aerosync.git
cd aerosync
cargo build --release
sudo install -Dm755 target/release/aero-sync /usr/local/bin/aero-sync
install -Dm644 aero-sync.service ~/.config/systemd/user/aero-sync.service
systemctl --user daemon-reload
```

### Build without native Wayland bridge (Mutter + Portal only)

If your distribution ships older `wayland-protocols` (`< 1.41`):

```bash
cargo build --release --no-default-features
```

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

On ASUS TUF laptops, `kbd_rgb_mode` is root-owned by default, so Aero-Sync talks through `asusd` D-Bus automatically. If you want zero-D-Bus non-persistent (`cmd=1`) updates via the `video` group, install the optional rule in `contrib/99-aero-sync-leds.rules`:

```bash
sudo install -Dm644 contrib/99-aero-sync-leds.rules /etc/udev/rules.d/99-aero-sync-leds.rules
sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=leds
```

Pass `--no-direct-sysfs` or set `"direct_sysfs": false` to force `asusd` D-Bus at any time.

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
- **Portal prompt appears repeatedly**: Check that `xdg-desktop-portal` and your compositor's portal backend (e.g. `xdg-desktop-portal-gtk` / `xdg-desktop-portal-kde` / `xdg-desktop-portal-hyprland`) are installed and running.
- **Want to verify without an ASUS laptop**: Run `aero-sync --dry-run` to inspect live Oklab color extraction on your desktop.

---

## License

Distributed under the [MIT License](LICENSE).

## Acknowledgments

- [Björn Ottosson](https://bottosson.github.io/posts/oklab/) for the Oklab perceptual color space
- [ASUS Linux](https://asus-linux.org/) (`asusctl` / `asusd`)
- Wayland Protocols (`ext-image-copy-capture-v1`, `linux-dmabuf-v1`)
- GStreamer, ASHPD, zbus, and the Arch Linux community
