//! Configuration loading (`$XDG_CONFIG_HOME/aero-sync/config.json`) + CLI definitions.

use anyhow::{Context, Result};
use clap::{Parser, ValueEnum};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

use crate::color::ColorParams;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum CaptureBackend {
    Auto,
    Wayland,
    Mutter,
    Portal,
}

impl Default for CaptureBackend {
    fn default() -> Self {
        Self::Auto
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum ExitMode {
    Restore,
    Off,
    Keep,
}

impl Default for ExitMode {
    fn default() -> Self {
        Self::Restore
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FileConfig {
    pub backend: CaptureBackend,
    pub output: Option<String>,
    pub aura_path: Option<String>,
    pub fps_ac: u32,
    pub fps_bat: u32,
    pub saturation: f32,
    pub center_weight: f32,
    pub black_floor: f32,
    pub hysteresis: f32,
    pub direct_sysfs: bool,
    pub pause_on_lock: bool,
    pub pause_on_sleep: bool,
    pub pause_on_zero_brightness: bool,
    pub exit_mode: ExitMode,
}

impl Default for FileConfig {
    fn default() -> Self {
        Self {
            backend: CaptureBackend::Auto,
            output: None,
            aura_path: None,
            fps_ac: 30,
            fps_bat: 25,
            saturation: 1.38,
            center_weight: 0.9,
            black_floor: 0.115,
            hysteresis: 0.015,
            direct_sysfs: true,
            pause_on_lock: true,
            pause_on_sleep: true,
            pause_on_zero_brightness: true,
            exit_mode: ExitMode::Restore,
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "aero-sync",
    version,
    about = "Low-latency Wayland screen-to-keyboard RGB synchronization for ASUS Aura laptops"
)]
pub struct Cli {
    /// Path to a JSON config file (defaults to $XDG_CONFIG_HOME/aero-sync/config.json)
    #[arg(long)]
    pub config: Option<PathBuf>,

    /// Capture backend selection
    #[arg(long, value_enum)]
    pub backend: Option<CaptureBackend>,

    /// Preferred output connector (e.g. eDP-1, DP-1) for Wayland/Mutter capture
    #[arg(long)]
    pub output: Option<String>,

    /// Explicit asusd Aura D-Bus object path (e.g. /xyz/ljones/aura/tuf)
    #[arg(long)]
    pub aura_path: Option<String>,

    /// Maximum hardware RGB update rate on AC power (safe default: 30, max 60)
    #[arg(long)]
    pub fps_ac: Option<u32>,

    /// Maximum hardware RGB update rate on battery power (safe default: 25, max 60)
    #[arg(long)]
    pub fps_bat: Option<u32>,

    /// Oklab chroma saturation multiplier (0.2 - 2.5, default: 1.38)
    #[arg(long)]
    pub saturation: Option<f32>,

    /// Spatial center emphasis weight (0.0 - 3.0, default: 0.9)
    #[arg(long)]
    pub center_weight: Option<f32>,

    /// Oklab black-floor luminance cutoff (0.0 - 0.5, default: 0.115)
    #[arg(long)]
    pub black_floor: Option<f32>,

    /// Perceptual deadband deltaE threshold (0.001 - 0.1, default: 0.015)
    #[arg(long)]
    pub hysteresis: Option<f32>,

    /// Disable direct TUF sysfs kbd_rgb_mode fast path and always use asusd D-Bus
    #[arg(long)]
    pub no_direct_sysfs: bool,

    /// Behavior when aero-sync exits
    #[arg(long, value_enum)]
    pub exit_mode: Option<ExitMode>,

    /// Run capture and color engine without writing to keyboard LEDs (prints hex updates)
    #[arg(long)]
    pub dry_run: bool,

    /// Print verbose diagnostic output
    #[arg(short, long)]
    pub verbose: bool,

    /// List detected Aura controllers, sysfs capability, and capture backends then exit
    #[arg(long)]
    pub list_devices: bool,

    /// Write a static #RRGGBB test color for 3 seconds (then restore) and exit
    #[arg(long, value_name = "HEX")]
    pub test_color: Option<String>,

    /// Print default JSON configuration to stdout and exit
    #[arg(long)]
    pub print_default_config: bool,
}

#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    pub backend: CaptureBackend,
    pub output: Option<String>,
    pub aura_path: Option<String>,
    pub fps_ac: u32,
    pub fps_bat: u32,
    pub color: ColorParams,
    pub direct_sysfs: bool,
    pub pause_on_lock: bool,
    pub pause_on_sleep: bool,
    pub pause_on_zero_brightness: bool,
    pub exit_mode: ExitMode,
    pub dry_run: bool,
    pub verbose: bool,
}

pub fn default_config_path() -> PathBuf {
    let base = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
            PathBuf::from(home).join(".config")
        });
    base.join("aero-sync").join("config.json")
}

pub fn default_cache_dir() -> PathBuf {
    let base = std::env::var("XDG_CACHE_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
            PathBuf::from(home).join(".cache")
        });
    base.join("aero-sync")
}

fn load_file_config(path: &Path, explicit: bool) -> Result<FileConfig> {
    if !path.exists() {
        if explicit {
            return Err(anyhow::anyhow!("Config file not found: {}", path.display()));
        }
        return Ok(FileConfig::default());
    }
    let raw = fs::read_to_string(path)
        .with_context(|| format!("Failed to read config file {}", path.display()))?;
    let cfg: FileConfig = serde_json::from_str(&raw)
        .with_context(|| format!("Invalid JSON in config file {}", path.display()))?;
    Ok(cfg)
}

impl RuntimeConfig {
    pub fn from_cli(cli: &Cli) -> Result<Self> {
        let cfg_path = cli.config.clone().unwrap_or_else(default_config_path);
        let file = load_file_config(&cfg_path, cli.config.is_some())?;

        let fps_ac = cli.fps_ac.unwrap_or(file.fps_ac).clamp(1, 60);
        let fps_bat = cli.fps_bat.unwrap_or(file.fps_bat).clamp(1, 60);

        Ok(Self {
            backend: cli.backend.unwrap_or(file.backend),
            output: cli.output.clone().or(file.output),
            aura_path: cli.aura_path.clone().or(file.aura_path),
            fps_ac,
            fps_bat,
            color: ColorParams {
                saturation: cli.saturation.unwrap_or(file.saturation).clamp(0.2, 2.5),
                center_weight: cli.center_weight.unwrap_or(file.center_weight).clamp(0.0, 3.0),
                black_floor: cli.black_floor.unwrap_or(file.black_floor).clamp(0.0, 0.5),
                hysteresis: cli.hysteresis.unwrap_or(file.hysteresis).clamp(0.001, 0.1),
            },
            direct_sysfs: if cli.no_direct_sysfs { false } else { file.direct_sysfs },
            pause_on_lock: file.pause_on_lock,
            pause_on_sleep: file.pause_on_sleep,
            pause_on_zero_brightness: file.pause_on_zero_brightness,
            exit_mode: cli.exit_mode.unwrap_or(file.exit_mode),
            dry_run: cli.dry_run,
            verbose: cli.verbose,
        })
    }
}
