//! Shared event-driven GStreamer pipeline for Mutter and XDG Portal PipeWire streams:
//! - Zero `videorate` (no timestamp judder / frame buffering lag)
//! - Pre-scale `PadProbeType::BUFFER` rate limiter (drops excess 144Hz buffers before VA-API)
//! - Live pipeline probe + automatic fallback: VA-API DMA-BUF (`vapostproc`) -> Software (`videoscale`)
//! - Dynamic `caps` parsing + arbitrary row-stride handling
//! - Zero-wakeup `AppSinkCallbacks::new_sample` + bus error watcher

use anyhow::{anyhow, Result};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

use crate::color::{extract_dominant_oklab, ColorParams, PixelFormat};
use crate::events::SharedState;

use super::SharedTarget;

fn now_millis() -> u64 {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let base = EPOCH.get_or_init(Instant::now);
    base.elapsed().as_millis() as u64
}

pub fn check_gst_elements() -> Vec<(&'static str, bool)> {
    if gst::init().is_err() {
        return Vec::new();
    }
    ["pipewiresrc", "vapostproc", "videoscale", "videoconvert", "appsink"]
        .into_iter()
        .map(|el| (el, gst::ElementFactory::find(el).is_some()))
        .collect()
}

fn build_pipeline_candidates(
    pw_fd: Option<i32>,
    stream_node: u32,
    max_rate: u32,
) -> Vec<(&'static str, String)> {
    let src_part = match pw_fd {
        Some(fd) => format!("pipewiresrc name=pwsrc fd={} path={} max-buffers=1", fd, stream_node),
        None => format!("pipewiresrc name=pwsrc path={} max-buffers=1", stream_node),
    };

    let mut candidates = Vec::new();
    if gst::ElementFactory::find("vapostproc").is_some() {
        candidates.push((
            "VA-API DMA-BUF (vapostproc)",
            format!(
                "{} ! video/x-raw(memory:DMABuf),framerate=[0/1,{}/1];video/x-raw,framerate=[0/1,{}/1] \
                 ! vapostproc ! video/x-raw,width=32,height=18,format=BGRx \
                 ! appsink name=sink sync=false drop=true max-buffers=1",
                src_part, max_rate, max_rate
            ),
        ));
    }
    candidates.push((
        "Software (videoscale)",
        format!(
            "{} ! videoscale ! video/x-raw,width=32,height=18 ! videoconvert \
             ! video/x-raw,format=BGRx ! appsink name=sink sync=false drop=true max-buffers=1",
            src_part
        ),
    ));
    candidates
}

fn parse_sample_geometry(sample: &gst::Sample) -> Option<(usize, usize, PixelFormat)> {
    let caps = sample.caps()?;
    let s = caps.structure(0)?;
    let width = s.get::<i32>("width").ok()? as usize;
    let height = s.get::<i32>("height").ok()? as usize;
    let fmt_name = s.get::<&str>("format").ok()?;
    let format = PixelFormat::from_gst_name(fmt_name)?;
    if width == 0 || height == 0 {
        return None;
    }
    Some((width, height, format))
}

fn try_launch_pipeline(
    desc: &str,
    shared_state: &Arc<SharedState>,
    target: &Arc<SharedTarget>,
    params: ColorParams,
    fps_ac: u32,
    fps_bat: u32,
) -> Result<gst::Pipeline> {
    let elem = gst::parse::launch(desc)?;
    let pipeline = elem
        .dynamic_cast::<gst::Pipeline>()
        .map_err(|_| anyhow!("Parsed GStreamer element is not a Pipeline"))?;

    let ac_gap_ms = (1000 / fps_ac.max(1)).max(16) as u64;
    let bat_gap_ms = (1000 / fps_bat.max(1)).max(20) as u64;

    if let Some(pwsrc) = pipeline.by_name("pwsrc") {
        if let Some(src_pad) = pwsrc.static_pad("src") {
            let probe_last_ms = Arc::new(AtomicU64::new(0));
            let probe_state = Arc::clone(shared_state);
            src_pad.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
                let now = now_millis();
                let min_gap = if probe_state.on_battery.load(Ordering::Relaxed) {
                    bat_gap_ms
                } else {
                    ac_gap_ms
                };
                let prev = probe_last_ms.load(Ordering::Relaxed);
                if now.saturating_sub(prev) < min_gap {
                    return gst::PadProbeReturn::Drop;
                }
                probe_last_ms.store(now, Ordering::Relaxed);
                gst::PadProbeReturn::Ok
            });
        }
    }

    let sink = pipeline
        .by_name("sink")
        .ok_or_else(|| anyhow!("Pipeline missing appsink 'sink'"))?
        .dynamic_cast::<gst_app::AppSink>()
        .map_err(|_| anyhow!("Element 'sink' is not an AppSink"))?;

    let cb_target = Arc::clone(target);
    let cb_state = Arc::clone(shared_state);
    let cb_last_ms = Arc::new(AtomicU64::new(0));

    sink.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |appsink| {
                let sample = appsink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let now = now_millis();
                let min_gap = if cb_state.on_battery.load(Ordering::Relaxed) {
                    bat_gap_ms
                } else {
                    ac_gap_ms
                };
                let prev = cb_last_ms.load(Ordering::Relaxed);
                if now.saturating_sub(prev) < min_gap {
                    return Ok(gst::FlowSuccess::Ok);
                }
                cb_last_ms.store(now, Ordering::Relaxed);

                let Some((w, h, fmt)) = parse_sample_geometry(&sample) else {
                    return Ok(gst::FlowSuccess::Ok);
                };
                if let Some(buffer) = sample.buffer() {
                    if let Ok(map) = buffer.map_readable() {
                        let raw = map.as_slice();
                        let min_stride = w * fmt.bpp();
                        if raw.len() >= min_stride * h && raw.len() % h == 0 {
                            let stride = raw.len() / h;
                            let lab = extract_dominant_oklab(raw, w, h, stride, fmt, params);
                            cb_target.push_sample(lab);
                        }
                    }
                }
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );

    if pipeline.set_state(gst::State::Playing).is_err() {
        let _ = pipeline.set_state(gst::State::Null);
        return Err(anyhow!("Failed to transition GStreamer pipeline to Playing"));
    }

    // Brief live check to catch immediate negotiation errors (e.g. broken VA-API driver).
    let (res, _cur, _pend) = pipeline.state(Some(gst::ClockTime::from_mseconds(800)));
    if res.is_err() {
        let _ = pipeline.set_state(gst::State::Null);
        return Err(anyhow!("GStreamer pipeline failed state negotiation"));
    }
    if let Some(bus) = pipeline.bus() {
        if let Some(msg) = bus.pop_filtered(&[gst::MessageType::Error]) {
            let err_text = match msg.view() {
                gst::MessageView::Error(e) => format!("{} ({:?})", e.error(), e.debug()),
                _ => "unknown GStreamer error".to_string(),
            };
            let _ = pipeline.set_state(gst::State::Null);
            return Err(anyhow!("{}", err_text));
        }
    }

    Ok(pipeline)
}

pub fn start_pipewire_pipeline(
    pw_fd: Option<i32>,
    stream_node: u32,
    shared_state: &Arc<SharedState>,
    target: &Arc<SharedTarget>,
    params: ColorParams,
    fps_ac: u32,
    fps_bat: u32,
) -> Result<gst::Pipeline> {
    gst::init()?;
    let max_rate = if shared_state.on_battery.load(Ordering::Relaxed) {
        fps_bat.max(fps_ac)
    } else {
        fps_ac.max(fps_bat)
    }
    .clamp(15, 60);

    let mut last_err = None;
    for (label, desc) in build_pipeline_candidates(pw_fd, stream_node, max_rate) {
        match try_launch_pipeline(&desc, shared_state, target, params, fps_ac, fps_bat) {
            Ok(pipeline) => {
                println!("[INFO] Capture acceleration: {}", label);
                return Ok(pipeline);
            }
            Err(e) => {
                eprintln!("[WARN] GStreamer backend '{}' unavailable: {}", label, e);
                last_err = Some(e);
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow!("All GStreamer capture pipelines failed")))
}

/// Waits until either `cancel_rx` fires or the GStreamer bus reports EOS/Error.
pub async fn wait_pipeline_or_cancel(
    pipeline: &gst::Pipeline,
    cancel_rx: &mut watch::Receiver<bool>,
) -> Result<()> {
    let bus = pipeline.bus();
    loop {
        if *cancel_rx.borrow() {
            return Ok(());
        }
        if let Some(ref b) = bus {
            if let Some(msg) = b.pop_filtered(&[gst::MessageType::Error, gst::MessageType::Eos]) {
                match msg.view() {
                    gst::MessageView::Error(e) => {
                        return Err(anyhow!("GStreamer stream error: {}", e.error()));
                    }
                    gst::MessageView::Eos(_) => {
                        return Err(anyhow!("GStreamer stream ended (EOS)"));
                    }
                    _ => {}
                }
            }
        }
        tokio::select! {
            _ = cancel_rx.changed() => return Ok(()),
            _ = tokio::time::sleep(Duration::from_millis(250)) => {}
        }
    }
}
