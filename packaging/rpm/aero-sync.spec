%{!?pkg_version: %define pkg_version 2.0.1}
%{!?wayland_native: %define wayland_native 1}

Name:           aero-sync
Version:        %{pkg_version}
Release:        1%{?dist}
Summary:        Low-latency Wayland screen-to-keyboard RGB synchronization for ASUS Aura laptops
License:        MIT
URL:            https://github.com/sathwik4444/aerosync
Source0:        %{url}/archive/refs/tags/v%{version}/%{name}-%{version}.tar.gz

BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  gcc
BuildRequires:  binutils
BuildRequires:  pkgconf-pkg-config
BuildRequires:  gstreamer1-devel
BuildRequires:  gstreamer1-plugins-base-devel
BuildRequires:  glib2-devel
%if %{wayland_native}
BuildRequires:  wayland-devel
BuildRequires:  wayland-protocols-devel
BuildRequires:  mesa-libgbm-devel
BuildRequires:  libdrm-devel
BuildRequires:  mesa-libEGL-devel
BuildRequires:  mesa-libGLES-devel
%endif

Requires:       gstreamer1
Requires:       gstreamer1-plugins-base
Requires:       gstreamer1-plugins-good
Requires:       pipewire-gstreamer
Requires:       glib2
Recommends:     asusctl
Recommends:     gstreamer1-vaapi
Recommends:     xdg-desktop-portal

# Binary is already stripped by Cargo profile.release
%global debug_package %{nil}

%description
Aero-Sync synchronizes ASUS TUF and ROG laptop keyboard RGB lighting with
on-screen colors in real time on Wayland using exact Oklab perceptual color
processing, gamut-preserving chroma mapping, a critically damped spring
(0 Hz idle wakeups when settled), EC-safe rate limiting with stall backoff,
and automatic backend selection (native ext-image-copy-capture-v1, GNOME
Mutter ScreenCast, and XDG Desktop Portal).

%prep
%autosetup -n %{name}-%{version}

%build
export CARGO_TARGET_DIR=target
%if %{wayland_native}
cargo build --locked --release --all-features
%else
cargo build --locked --release --no-default-features
%endif

%check
export CARGO_TARGET_DIR=target
%if %{wayland_native}
cargo test --locked --release --all-features
%else
cargo test --locked --release --no-default-features
%endif

%install
install -Dm755 target/release/aero-sync %{buildroot}%{_bindir}/aero-sync
install -Dm644 aero-sync.service %{buildroot}%{_userunitdir}/aero-sync.service
install -Dm644 contrib/99-aero-sync-leds.rules %{buildroot}%{_docdir}/%{name}/99-aero-sync-leds.rules

%files
%license LICENSE
%doc README.md
%{_bindir}/aero-sync
%{_userunitdir}/aero-sync.service
%{_docdir}/%{name}/99-aero-sync-leds.rules

%changelog
* Sat Jan 02 2027 Sathwik Inteti <sathwik4444@gmail.com> - 2.0.1-1
- Universal Linux packaging release (AUR, .deb, .rpm, tarballs, Nix flake, installer)
* Sat Jan 02 2027 Sathwik Inteti <sathwik4444@gmail.com> - 2.0.0-1
- Native Wayland ext-image-copy-capture-v1 DMA-BUF backend, exact Oklab spring, universal Aura discovery
