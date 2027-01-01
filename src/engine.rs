//! Unified Aero-Sync supervisor and critically damped Oklab spring engine.
//! - True 0 Hz idle wakeup when screen color has settled
//! - EC-safe write pacing (default 30 Hz AC / 25 Hz Bat) + >10ms stall backoff
//! - Automatic pause/resume on lock, suspend, or 0% keyboard backlight
//! - Graceful fade & original Aura mode restoration on exit

use anyhow::Result;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tokio::time;

use crate::aura::AuraController;
use crate::capture::{run_backend, select_backend, ActiveBackend, SharedTarget};
use crate::color::{Oklab, OklabSpring};
use crate::config::{CaptureBackend, ExitMode, RuntimeConfig};
use crate::events::SharedState;

pub async fn run_engine(
    cfg: RuntimeConfig,
    shared_state: Arc<SharedState>,
    mut aura: Option<AuraController>,
) -> Result<()> {
    let mut shutdown_rx = shared_state.shutdown_rx.clone();
    let mut consecutive_failures = 0u32;
    let mut portal_forced = false;

    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        if shared_state.is_paused() {
            println!("[INFO] Paused ({})", shared_state.pause_reason());
            while shared_state.is_paused() && !*shutdown_rx.borrow() {
                tokio::select! {
                    _ = shutdown_rx.changed() => break,
                    _ = shared_state.state_notify.notified() => {}
                }
            }
            if *shutdown_rx.borrow() {
                break;
            }
        }

        let backend = if portal_forced {
            ActiveBackend::Portal
        } else {
            select_backend(cfg.backend).await
        };
        println!("[INFO] Active capture backend: {}", backend.label());

        let target = Arc::new(SharedTarget::new(cfg.color.hysteresis));
        let (cap_cancel_tx, cap_cancel_rx) = watch::channel(false);
        let (cap_done_tx, mut cap_done_rx) = tokio::sync::oneshot::channel::<Result<()>>();

        let cap_state = Arc::clone(&shared_state);
        let cap_target = Arc::clone(&target);
        let cap_params = cfg.color;
        let cap_output = cfg.output.clone();
        let cap_fps_ac = cfg.fps_ac;
        let cap_fps_bat = cfg.fps_bat;

        let cap_task = tokio::spawn(async move {
            let res = run_backend(
                backend,
                cap_state,
                cap_target,
                cap_params,
                cap_output,
                cap_fps_ac,
                cap_fps_bat,
                cap_cancel_rx,
            )
            .await;
            let _ = cap_done_tx.send(res);
        });

        let session_end = run_spring_session(
            &cfg,
            &shared_state,
            &mut aura,
            &target,
            &mut cap_done_rx,
            &mut shutdown_rx,
        )
        .await;

        let _ = cap_cancel_tx.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(3), cap_task).await;

        match session_end {
            SessionEnd::Shutdown => break,
            SessionEnd::Paused => {
                consecutive_failures = 0;
                continue;
            }
            SessionEnd::BackendEnded(Ok(())) => {
                consecutive_failures = 0;
                tokio::select! {
                    _ = shutdown_rx.changed() => break,
                    _ = time::sleep(Duration::from_secs(1)) => {}
                }
            }
            SessionEnd::BackendEnded(Err(e)) => {
                eprintln!("[WARN] Capture backend '{}' stopped: {}", backend.label(), e);
                // If auto-selected Wayland/Mutter fails twice, fall back to Portal cleanly.
                consecutive_failures += 1;
                if matches!(cfg.backend, CaptureBackend::Auto)
                    && backend != ActiveBackend::Portal
                    && consecutive_failures >= 2
                {
                    println!("[INFO] Falling back to XDG Desktop Portal backend");
                    portal_forced = true;
                    consecutive_failures = 0;
                    continue;
                }
                let backoff = Duration::from_secs((2 * consecutive_failures).min(30) as u64);
                eprintln!("[INFO] Retrying capture in {}s...", backoff.as_secs());
                tokio::select! {
                    _ = shutdown_rx.changed() => break,
                    _ = shared_state.state_notify.notified() => {}
                    _ = time::sleep(backoff) => {}
                }
            }
        }
    }

    if let Some(ref mut ctrl) = aura {
        if cfg.exit_mode != ExitMode::Keep {
            println!("[INFO] Restoring keyboard lighting ({:?})", cfg.exit_mode);
        }
        ctrl.restore_on_exit(cfg.exit_mode).await;
    }

    Ok(())
}

enum SessionEnd {
    Shutdown,
    Paused,
    BackendEnded(Result<()>),
}

async fn run_spring_session(
    cfg: &RuntimeConfig,
    shared_state: &Arc<SharedState>,
    aura: &mut Option<AuraController>,
    target: &Arc<SharedTarget>,
    cap_done_rx: &mut tokio::sync::oneshot::Receiver<Result<()>>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> SessionEnd {
    let mut spring = OklabSpring::new(Oklab::from_srgb(0, 120, 200));
    let mut last_rgb = (255u8, 255u8, 255u8);
    let mut wrote_once = false;
    let mut last_hw_write = Instant::now() - Duration::from_secs(1);
    let mut last_step_at = Instant::now();
    let mut just_woke = true;
    let mut ec_backoff_until: Option<Instant> = None;
    let boot_time = Instant::now();

    let end = loop {
        if *shutdown_rx.borrow() {
            break SessionEnd::Shutdown;
        }
        if shared_state.is_paused() {
            break SessionEnd::Paused;
        }

        let tick_start = Instant::now();
        let has_frame = target.has_frame();
        let elapsed_boot = boot_time.elapsed();

        let (goal_lab, anim_active) = if !has_frame && elapsed_boot < Duration::from_millis(650) {
            let p = (elapsed_boot.as_millis() as f32 / 650.0).clamp(0.0, 1.0);
            let ease = 1.0 - (1.0 - p).powi(3);
            let pulse = (p * std::f32::consts::PI).sin();
            let bloom = Oklab::from_srgb(
                (20.0 + 90.0 * pulse) as u8,
                (110.0 + 120.0 * ease) as u8,
                245,
            );
            (bloom, true)
        } else {
            (target.load(), false)
        };

        let dist_to_goal = spring.cur.delta_e(goal_lab);
        let on_bat = shared_state.on_battery.load(Ordering::Relaxed);
        let active_fps = if on_bat { cfg.fps_bat } else { cfg.fps_ac }.clamp(1, 60) as f32;
        let tail_fps = (active_fps * 0.8).max(12.0).min(active_fps);

        let dt_secs = if just_woke {
            just_woke = false;
            1.0 / active_fps
        } else {
            tick_start.duration_since(last_step_at).as_secs_f32()
        };
        last_step_at = tick_start;
        let moving = spring.step(goal_lab, dt_secs);

        let step_hz = if dist_to_goal > 0.015 || anim_active {
            active_fps
        } else {
            tail_fps
        };

        let out = spring.cur.to_srgb();
        let changed = !wrote_once || out != last_rgb;
        let ec_ready = ec_backoff_until.map(|t| tick_start >= t).unwrap_or(true);
        let min_write_gap = Duration::from_secs_f32(1.0 / step_hz);

        if ec_ready
            && ((changed && tick_start.duration_since(last_hw_write) >= min_write_gap)
                || (!moving && changed))
        {
            if cfg.dry_run {
                println!(
                    "[DRY-RUN] #{:02X}{:02X}{:02X} ({}, {}, {})",
                    out.0, out.1, out.2, out.0, out.1, out.2
                );
            } else if let Some(ref mut ctrl) = aura {
                let w_start = Instant::now();
                match ctrl.set_rgb(out).await {
                    Ok(direct) => {
                        let w_dur = w_start.elapsed();
                        if shared_state.verbose {
                            println!(
                                "[DBG] rgb=#{:02X}{:02X}{:02X} via={} took={:.2}ms",
                                out.0,
                                out.1,
                                out.2,
                                if direct { "sysfs" } else { "dbus" },
                                w_dur.as_secs_f64() * 1000.0
                            );
                        }
                        if w_dur > Duration::from_millis(10) {
                            eprintln!(
                                "[WARN] Hardware RGB write took {}ms; backing off 250ms (EC safety)",
                                w_dur.as_millis()
                            );
                            ec_backoff_until = Some(Instant::now() + Duration::from_millis(250));
                        } else {
                            ec_backoff_until = None;
                        }
                    }
                    Err(e) => {
                        eprintln!("[WARN] Aura write error: {}", e);
                        ec_backoff_until = Some(Instant::now() + Duration::from_millis(250));
                    }
                }
            }
            last_rgb = out;
            wrote_once = true;
            last_hw_write = tick_start;
        }

        if moving || anim_active {
            let interval = Duration::from_secs_f32(1.0 / step_hz).saturating_sub(tick_start.elapsed());
            tokio::select! {
                _ = shutdown_rx.changed() => break SessionEnd::Shutdown,
                _ = shared_state.state_notify.notified() => {
                    if shared_state.is_paused() { break SessionEnd::Paused; }
                }
                res = &mut *cap_done_rx => {
                    let ended = res.unwrap_or_else(|_| Err(anyhow::anyhow!("capture task dropped")));
                    break SessionEnd::BackendEnded(ended);
                }
                _ = target.notify.notified() => {},
                _ = time::sleep(interval) => {},
            }
        } else {
            // Settled: sleep at 0 Hz until a new screen color arrives or state changes.
            tokio::select! {
                _ = shutdown_rx.changed() => break SessionEnd::Shutdown,
                _ = shared_state.state_notify.notified() => {
                    if shared_state.is_paused() { break SessionEnd::Paused; }
                }
                res = &mut *cap_done_rx => {
                    let ended = res.unwrap_or_else(|_| Err(anyhow::anyhow!("capture task dropped")));
                    break SessionEnd::BackendEnded(ended);
                }
                _ = target.notify.notified() => {},
            }
            just_woke = true;
        }
    };

    if matches!(end, SessionEnd::Paused | SessionEnd::Shutdown) && !cfg.dry_run {
        // Soft fade down only when exiting to Off or pausing (restore happens in run_engine).
        if matches!(end, SessionEnd::Paused) || cfg.exit_mode == ExitMode::Off {
            if let Some(ref mut ctrl) = aura {
                for step in 1..=6 {
                    let t = 1.0 - (step as f32 / 6.0);
                    let f = (
                        (last_rgb.0 as f32 * t) as u8,
                        (last_rgb.1 as f32 * t) as u8,
                        (last_rgb.2 as f32 * t) as u8,
                    );
                    let _ = ctrl.set_rgb(f).await;
                    time::sleep(Duration::from_millis(20)).await;
                }
            }
        }
    }

    end
}
