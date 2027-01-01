//! Safe Rust wrapper around native `ext-image-copy-capture-v1` + DMA-BUF/EGL/GLES2 C bridge.

use anyhow::{anyhow, Result};
use std::ffi::CString;
use std::os::raw::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use tokio::sync::watch;

use crate::color::{extract_dominant_oklab, ColorParams, PixelFormat};
use crate::events::SharedState;

use super::SharedTarget;

#[link(name = "aero_sync_wl", kind = "static")]
extern "C" {
    fn aero_wl_is_supported() -> c_int;

    fn aero_wl_capture_loop(
        stop_fd: c_int,
        bat_min_ms: c_int,
        ac_min_ms: c_int,
        on_bat: *const u8,
        preferred_output: *const c_char,
        cb: extern "C" fn(bgrx_32x18: *const u8, ctx: *mut c_void),
        ctx: *mut c_void,
    ) -> c_int;
}

struct StopEventFd(c_int);

impl StopEventFd {
    fn new() -> Result<Self> {
        let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if fd < 0 {
            return Err(anyhow!("Failed to create eventfd"));
        }
        Ok(Self(fd))
    }

    fn as_raw_fd(&self) -> c_int {
        self.0
    }

    fn signal(&self) {
        let val: u64 = 1;
        unsafe {
            let _ = libc::write(self.0, &val as *const u64 as *const c_void, 8);
        }
    }
}

impl Drop for StopEventFd {
    fn drop(&mut self) {
        if self.0 >= 0 {
            unsafe {
                libc::close(self.0);
            }
        }
    }
}

pub fn is_supported() -> bool {
    if std::env::var("WAYLAND_DISPLAY")
        .map(|s| s.is_empty())
        .unwrap_or(true)
    {
        return false;
    }
    unsafe { aero_wl_is_supported() == 1 }
}

struct CaptureCtx {
    target: Arc<SharedTarget>,
    state: Arc<SharedState>,
    bat_flag: Arc<AtomicU8>,
    params: ColorParams,
}

extern "C" fn on_frame(bgrx_32x18: *const u8, ctx_ptr: *mut c_void) {
    if bgrx_32x18.is_null() || ctx_ptr.is_null() {
        return;
    }
    let ctx = unsafe { &*(ctx_ptr as *const CaptureCtx) };
    ctx.bat_flag.store(
        u8::from(ctx.state.on_battery.load(Ordering::Relaxed)),
        Ordering::Relaxed,
    );
    let raw = unsafe { std::slice::from_raw_parts(bgrx_32x18, 32 * 18 * 4) };
    let lab = extract_dominant_oklab(raw, 32, 18, 32 * 4, PixelFormat::Bgrx, ctx.params);
    ctx.target.push_sample(lab);
}

pub async fn run_capture(
    shared_state: Arc<SharedState>,
    target: Arc<SharedTarget>,
    params: ColorParams,
    preferred_output: Option<String>,
    fps_ac: u32,
    fps_bat: u32,
    mut cancel_rx: watch::Receiver<bool>,
) -> Result<()> {
    let stop_fd = Arc::new(StopEventFd::new()?);
    let bat_flag = Arc::new(AtomicU8::new(u8::from(
        shared_state.on_battery.load(Ordering::Relaxed),
    )));

    let ac_min_ms = (1000 / fps_ac.max(1)).max(16) as c_int;
    let bat_min_ms = (1000 / fps_bat.max(1)).max(20) as c_int;
    let output_c = preferred_output
        .as_deref()
        .and_then(|s| CString::new(s).ok());

    let ctx = Box::new(CaptureCtx {
        target,
        state: shared_state,
        bat_flag: Arc::clone(&bat_flag),
        params,
    });
    let ctx_raw = Box::into_raw(ctx) as usize;
    let stop_fd_raw = stop_fd.as_raw_fd();
    let bat_ptr = Arc::as_ptr(&bat_flag) as *const u8 as usize;

    let (done_tx, mut done_rx) = tokio::sync::oneshot::channel::<c_int>();
    let join = std::thread::Builder::new()
        .name("aero-sync-wl".to_string())
        .spawn(move || {
            let out_ptr = output_c
                .as_ref()
                .map(|c| c.as_ptr())
                .unwrap_or(std::ptr::null());
            let rc = unsafe {
                aero_wl_capture_loop(
                    stop_fd_raw,
                    bat_min_ms,
                    ac_min_ms,
                    bat_ptr as *const u8,
                    out_ptr,
                    on_frame,
                    ctx_raw as *mut c_void,
                )
            };
            unsafe {
                drop(Box::from_raw(ctx_raw as *mut CaptureCtx));
            }
            let _ = done_tx.send(rc);
            rc
        })?;

    let rc = tokio::select! {
        res = &mut done_rx => res.unwrap_or(-1),
        _ = cancel_rx.changed() => {
            stop_fd.signal();
            tokio::task::spawn_blocking(move || join.join().ok().unwrap_or(0))
                .await
                .unwrap_or(0)
        }
    };

    if rc < 0 && !*cancel_rx.borrow() {
        return Err(anyhow!("Native Wayland capture exited with code {}", rc));
    }
    Ok(())
}
