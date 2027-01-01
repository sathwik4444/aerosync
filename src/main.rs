//! Aero-Sync v2.0 — Low-latency Wayland screen-to-keyboard RGB synchronization for ASUS Aura laptops.

mod aura;
mod capture;
mod color;
mod config;
mod engine;
mod events;

use anyhow::{Context, Result};
use clap::Parser;
use std::sync::Arc;
use std::time::Duration;
use tokio::signal::unix::{signal, SignalKind};
use zbus::Connection;

use aura::{probe_aura_devices, sysfs_kbd_rgb_writable, AuraController};
use capture::gst_pipeline::check_gst_elements;
use capture::probe_backends;
use color::parse_hex_color;
use config::{default_config_path, Cli, FileConfig, RuntimeConfig};
use events::SharedState;

fn ensure_wayland_env() {
    if std::env::var("WAYLAND_DISPLAY")
        .map(|v| !v.is_empty())
        .unwrap_or(false)
    {
        return;
    }
    let rdir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| {
        let uid = unsafe { libc::getuid() };
        format!("/run/user/{}", uid)
    });
    if let Ok(entries) = std::fs::read_dir(&rdir) {
        let mut sockets: Vec<String> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                if name.starts_with("wayland-") && !name.ends_with(".lock") {
                    Some(name)
                } else {
                    None
                }
            })
            .collect();
        sockets.sort();
        if let Some(first) = sockets.first() {
            std::env::set_var("WAYLAND_DISPLAY", first);
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    ensure_wayland_env();
    let cli = Cli::parse();

    if cli.print_default_config {
        let json = serde_json::to_string_pretty(&FileConfig::default())?;
        println!("{}", json);
        return Ok(());
    }

    let cfg = RuntimeConfig::from_cli(&cli)?;

    if cli.list_devices {
        return run_list_devices().await;
    }

    if let Some(hex) = cli.test_color.as_deref() {
        return run_test_color(&cfg, hex).await;
    }

    println!("Aero-Sync v{} — ASUS Aura Oklab RGB Sync", env!("CARGO_PKG_VERSION"));
    if cfg.verbose {
        println!("[INFO] Config path: {}", default_config_path().display());
        println!(
            "[INFO] FPS caps: {} Hz (AC) / {} Hz (battery) | sat={:.2} center={:.2} floor={:.3} hyst={:.3}",
            cfg.fps_ac,
            cfg.fps_bat,
            cfg.color.saturation,
            cfg.color.center_weight,
            cfg.color.black_floor,
            cfg.color.hysteresis
        );
    }

    let shared_state = SharedState::new(cfg.verbose);

    let (aura, sys_conn_opt, aura_path_opt) = if cfg.dry_run {
        println!("[INFO] Dry-run mode enabled — keyboard LEDs will not be modified");
        let sys_conn = Connection::system().await.ok();
        (None, sys_conn, None)
    } else {
        let sys_conn = Connection::system()
            .await
            .context("Failed to connect to system D-Bus")?;
        let ctrl = AuraController::connect(
            &sys_conn,
            cfg.aura_path.as_deref(),
            cfg.direct_sysfs,
        )
        .await?;
        println!(
            "[INFO] Aura controller: {} ({})",
            ctrl.path(),
            if ctrl.is_direct_sysfs() {
                "direct sysfs kbd_rgb_mode + D-Bus fallback"
            } else {
                "asusd D-Bus"
            }
        );
        let p = ctrl.path().to_string();
        (Some(ctrl), Some(sys_conn), Some(p))
    };

    if let Some(sys_conn) = sys_conn_opt {
        events::spawn_listeners(Arc::clone(&shared_state), sys_conn, aura_path_opt, &cfg);
    }

    let sig_state = Arc::clone(&shared_state);
    tokio::spawn(async move {
        let mut sigterm = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                println!("\n[INFO] SIGINT received — shutting down cleanly");
            }
            _ = async {
                if let Some(ref mut s) = sigterm {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                println!("\n[INFO] SIGTERM received — shutting down cleanly");
            }
        }
        sig_state.trigger_shutdown();
    });

    engine::run_engine(cfg, shared_state, aura).await
}

async fn run_list_devices() -> Result<()> {
    println!("Aero-Sync v{} Diagnostics", env!("CARGO_PKG_VERSION"));
    println!("Config file: {}", default_config_path().display());

    println!("\n[ASUS Aura Controllers]");
    match Connection::system().await {
        Ok(conn) => {
            let devices = probe_aura_devices(&conn).await;
            if devices.is_empty() {
                println!("  (none found — ensure asusd is running)");
            } else {
                for d in devices {
                    println!(
                        "  {} | type={:?} brightness={:?} zones={:?} direct_sysfs={}",
                        d.path,
                        d.device_type,
                        d.brightness,
                        d.supported_zones,
                        if d.direct_sysfs_writable { "yes" } else { "no" }
                    );
                }
            }
        }
        Err(e) => println!("  (system D-Bus unavailable: {})", e),
    }
    println!(
        "  sysfs {}: {}",
        aura::SYSFS_KBD_RGB_MODE,
        if sysfs_kbd_rgb_writable() {
            "writable (fast path available)"
        } else {
            "not writable (will use asusd D-Bus)"
        }
    );

    println!("\n[Capture Backends]");
    let p = probe_backends().await;
    println!(
        "  1. Wayland ext-image-copy-capture : {}",
        if !p.wayland_native_compiled {
            "not compiled (--no-default-features)"
        } else if p.wayland_supported {
            "available"
        } else {
            "unsupported by compositor"
        }
    );
    println!(
        "  2. GNOME Mutter ScreenCast        : {}",
        if p.mutter_available { "available" } else { "not running" }
    );
    println!(
        "  3. XDG Desktop Portal             : {}",
        if p.portal_available { "available" } else { "not running" }
    );

    println!("\n[GStreamer Elements]");
    let els = check_gst_elements();
    if els.is_empty() {
        println!("  (failed to initialize GStreamer)");
    } else {
        for (name, ok) in els {
            println!("  {:<14} : {}", name, if ok { "ok" } else { "missing" });
        }
    }

    Ok(())
}

async fn run_test_color(cfg: &RuntimeConfig, hex: &str) -> Result<()> {
    let rgb = parse_hex_color(hex)
        .with_context(|| format!("Invalid hex color '{}'; expected #RRGGBB", hex))?;
    let conn = Connection::system()
        .await
        .context("Failed to connect to system D-Bus")?;
    let mut aura = AuraController::connect(&conn, cfg.aura_path.as_deref(), cfg.direct_sysfs).await?;
    println!(
        "[INFO] Sending #{:02X}{:02X}{:02X} to {} ({}) for 3s...",
        rgb.0,
        rgb.1,
        rgb.2,
        aura.path(),
        if aura.is_direct_sysfs() { "sysfs" } else { "dbus" }
    );
    let _ = aura.set_rgb(rgb).await?;
    tokio::time::sleep(Duration::from_secs(3)).await;
    aura.restore_on_exit(cfg.exit_mode).await;
    println!("[INFO] Done (exit_mode={:?})", cfg.exit_mode);
    Ok(())
}
