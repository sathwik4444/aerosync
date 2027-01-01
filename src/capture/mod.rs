//! Shared capture primitives and automatic backend selection.

pub mod gst_pipeline;
pub mod mutter;
pub mod portal;
#[cfg(feature = "wayland-native")]
pub mod wayland;

use anyhow::Result;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{watch, Notify};

use crate::color::{ColorParams, Oklab, TemporalColorFilter};
use crate::config::CaptureBackend;
use crate::events::SharedState;

pub struct SharedTarget {
    oklab: Mutex<Oklab>,
    filter: Mutex<TemporalColorFilter>,
    has_first_frame: AtomicBool,
    hysteresis: f32,
    pub notify: Arc<Notify>,
}

impl SharedTarget {
    pub fn new(hysteresis: f32) -> Self {
        Self {
            oklab: Mutex::new(Oklab::default()),
            filter: Mutex::new(TemporalColorFilter::default()),
            has_first_frame: AtomicBool::new(false),
            hysteresis: hysteresis.clamp(0.001, 0.1),
            notify: Arc::new(Notify::new()),
        }
    }

    pub fn push_sample(&self, next: Oklab) {
        let smoothed = {
            let mut fg = match self.filter.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            fg.apply(next)
        };

        let mut tgt = match self.oklab.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let changed = tgt.delta_e(smoothed) > self.hysteresis;
        if changed || !self.has_first_frame.load(Ordering::Acquire) {
            *tgt = smoothed;
            self.has_first_frame.store(true, Ordering::Release);
            self.notify.notify_one();
        }
    }

    pub fn has_frame(&self) -> bool {
        self.has_first_frame.load(Ordering::Acquire)
    }

    pub fn load(&self) -> Oklab {
        match self.oklab.lock() {
            Ok(g) => *g,
            Err(p) => *p.into_inner(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveBackend {
    Wayland,
    Mutter,
    Portal,
}

impl ActiveBackend {
    pub fn label(self) -> &'static str {
        match self {
            Self::Wayland => "Wayland ext-image-copy-capture",
            Self::Mutter => "GNOME Mutter ScreenCast",
            Self::Portal => "XDG Desktop Portal",
        }
    }
}

pub struct BackendProbe {
    pub wayland_native_compiled: bool,
    pub wayland_supported: bool,
    pub mutter_available: bool,
    pub portal_available: bool,
}

pub async fn probe_backends() -> BackendProbe {
    #[cfg(feature = "wayland-native")]
    let (wl_compiled, wl_ok) = (true, wayland::is_supported());
    #[cfg(not(feature = "wayland-native"))]
    let (wl_compiled, wl_ok) = (false, false);

    let mutter_ok = mutter::is_available().await;
    let portal_ok = portal::is_available().await;

    BackendProbe {
        wayland_native_compiled: wl_compiled,
        wayland_supported: wl_ok,
        mutter_available: mutter_ok,
        portal_available: portal_ok,
    }
}

pub async fn select_backend(requested: CaptureBackend) -> ActiveBackend {
    match requested {
        CaptureBackend::Wayland => ActiveBackend::Wayland,
        CaptureBackend::Mutter => ActiveBackend::Mutter,
        CaptureBackend::Portal => ActiveBackend::Portal,
        CaptureBackend::Auto => {
            #[cfg(feature = "wayland-native")]
            if wayland::is_supported() {
                return ActiveBackend::Wayland;
            }
            if mutter::is_available().await {
                return ActiveBackend::Mutter;
            }
            ActiveBackend::Portal
        }
    }
}

/// Runs the selected capture backend, feeding Oklab samples into `target` until `cancel_rx` fires
/// or the capture stream stops.
pub async fn run_backend(
    backend: ActiveBackend,
    shared_state: Arc<SharedState>,
    target: Arc<SharedTarget>,
    color_params: ColorParams,
    preferred_output: Option<String>,
    fps_ac: u32,
    fps_bat: u32,
    cancel_rx: watch::Receiver<bool>,
) -> Result<()> {
    match backend {
        ActiveBackend::Wayland => {
            #[cfg(feature = "wayland-native")]
            {
                wayland::run_capture(
                    shared_state,
                    target,
                    color_params,
                    preferred_output,
                    fps_ac,
                    fps_bat,
                    cancel_rx,
                )
                .await
            }
            #[cfg(not(feature = "wayland-native"))]
            {
                Err(anyhow::anyhow!(
                    "Binary was built without the `wayland-native` feature; use --backend auto/mutter/portal"
                ))
            }
        }
        ActiveBackend::Mutter => {
            mutter::run_capture(
                shared_state,
                target,
                color_params,
                preferred_output,
                fps_ac,
                fps_bat,
                cancel_rx,
            )
            .await
        }
        ActiveBackend::Portal => {
            portal::run_capture(
                shared_state,
                target,
                color_params,
                fps_ac,
                fps_bat,
                cancel_rx,
            )
            .await
        }
    }
}
