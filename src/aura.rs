//! Universal ASUS Aura hardware abstraction:
//! - Dynamic D-Bus discovery under `/xyz/ljones/aura/*` (supports TUF, ROG, USB-PID nodes)
//! - Optional zero-D-Bus direct sysfs `kbd_rgb_mode` writer (`cmd=1` non-persistent) for TUF
//! - Automatic permanent fallback to `asusd` D-Bus if sysfs is not writable or errors
//! - Original LED state snapshot & restore on shutdown

use anyhow::{Context, Result};
use std::fs::{File, OpenOptions};
use std::io::{Cursor, Seek, SeekFrom, Write};
use std::path::Path;
use zbus::{proxy, Connection};

use crate::config::ExitMode;

pub const SYSFS_KBD_RGB_MODE: &str = "/sys/class/leds/asus::kbd_backlight/kbd_rgb_mode";

pub type LedModeData = (u32, u32, (u8, u8, u8), (u8, u8, u8), String, String);

#[proxy(
    default_service = "xyz.ljones.Asusd",
    interface = "xyz.ljones.Aura"
)]
pub trait AsusAura {
    #[zbus(property)]
    fn device_type(&self) -> zbus::Result<u32>;

    #[zbus(property)]
    fn brightness(&self) -> zbus::Result<u32>;

    #[zbus(property)]
    fn set_brightness(&self, value: u32) -> zbus::Result<()>;

    #[zbus(property)]
    fn led_mode_data(&self) -> zbus::Result<LedModeData>;

    #[zbus(property)]
    fn set_led_mode_data(&self, value: LedModeData) -> zbus::Result<()>;

    #[zbus(property)]
    fn supported_basic_modes(&self) -> zbus::Result<Vec<u32>>;

    #[zbus(property)]
    fn supported_basic_zones(&self) -> zbus::Result<Vec<u32>>;

    #[zbus(property)]
    fn supported_brightness(&self) -> zbus::Result<Vec<u32>>;
}

#[proxy(
    default_service = "xyz.ljones.Asusd",
    default_path = "/xyz/ljones/aura",
    interface = "org.freedesktop.DBus.Introspectable"
)]
trait Introspectable {
    fn introspect(&self) -> zbus::Result<String>;
}

#[derive(Debug, Clone)]
pub struct AuraDeviceInfo {
    pub path: String,
    pub device_type: Option<u32>,
    pub brightness: Option<u32>,
    pub supported_zones: Vec<u32>,
    pub direct_sysfs_writable: bool,
}

fn parse_child_nodes(xml: &str) -> Vec<String> {
    let mut nodes = Vec::new();
    let mut rest = xml;
    while let Some(pos) = rest.find("<node name=\"") {
        let after = &rest[pos + 12..];
        if let Some(end) = after.find('"') {
            let name = &after[..end];
            if !name.is_empty() && !name.contains('/') {
                nodes.push(name.to_string());
            }
            rest = &after[end + 1..];
        } else {
            break;
        }
    }
    nodes
}

pub fn sysfs_kbd_rgb_writable() -> bool {
    if !Path::new(SYSFS_KBD_RGB_MODE).exists() {
        return false;
    }
    OpenOptions::new().write(true).open(SYSFS_KBD_RGB_MODE).is_ok()
}

/// Discovers all Aura controllers exposed by `asusd` (works across TUF, ROG, and USB-PID paths).
pub async fn discover_aura_paths(conn: &Connection) -> Vec<String> {
    let mut paths = Vec::new();

    if let Ok(intro) = IntrospectableProxy::new(conn).await {
        if let Ok(xml) = intro.introspect().await {
            for child in parse_child_nodes(&xml) {
                let p = format!("/xyz/ljones/aura/{}", child);
                if !paths.contains(&p) {
                    paths.push(p);
                }
            }
        }
    }

    for fallback in [
        "/xyz/ljones/aura/tuf",
        "/xyz/ljones/aura/rog",
        "/xyz/ljones/aura/aura",
    ] {
        let s = fallback.to_string();
        if !paths.contains(&s) {
            paths.push(s);
        }
    }

    let mut valid = Vec::new();
    for path in paths {
        if let Ok(builder) = AsusAuraProxy::builder(conn).path(path.clone()) {
            if let Ok(proxy) = builder.build().await {
                if proxy.brightness().await.is_ok() {
                    valid.push(path);
                }
            }
        }
    }
    valid
}

pub async fn probe_aura_devices(conn: &Connection) -> Vec<AuraDeviceInfo> {
    let paths = discover_aura_paths(conn).await;
    let sysfs_ok = sysfs_kbd_rgb_writable();
    let mut out = Vec::new();
    for path in paths {
        if let Ok(builder) = AsusAuraProxy::builder(conn).path(path.clone()) {
            if let Ok(proxy) = builder.build().await {
                let is_tuf = path.ends_with("/tuf");
                out.push(AuraDeviceInfo {
                    path,
                    device_type: proxy.device_type().await.ok(),
                    brightness: proxy.brightness().await.ok(),
                    supported_zones: proxy.supported_basic_zones().await.unwrap_or_default(),
                    direct_sysfs_writable: is_tuf && sysfs_ok,
                });
            }
        }
    }
    out
}

pub fn format_kbd_rgb_cmd(r: u8, g: u8, b: u8, buf: &mut [u8; 32]) -> usize {
    let mut cur = Cursor::new(&mut buf[..]);
    let _ = write!(cur, "1 0 {} {} {} 0\n", r, g, b);
    cur.position() as usize
}

struct DirectKbdRgbWriter {
    file: File,
}

impl DirectKbdRgbWriter {
    fn open() -> Option<Self> {
        let file = OpenOptions::new().write(true).open(SYSFS_KBD_RGB_MODE).ok()?;
        Some(Self { file })
    }

    fn write_rgb(&mut self, r: u8, g: u8, b: u8) -> std::io::Result<()> {
        let mut buf = [0u8; 32];
        let n = format_kbd_rgb_cmd(r, g, b, &mut buf);
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&buf[..n])
    }
}

pub struct AuraController {
    proxy: AsusAuraProxy<'static>,
    path: String,
    saved_mode: Option<LedModeData>,
    direct_writer: Option<DirectKbdRgbWriter>,
}

impl AuraController {
    pub async fn connect(
        conn: &Connection,
        explicit_path: Option<&str>,
        allow_direct_sysfs: bool,
    ) -> Result<Self> {
        let target_path = if let Some(p) = explicit_path {
            p.to_string()
        } else {
            discover_aura_paths(conn)
                .await
                .into_iter()
                .next()
                .context(
                    "No compatible ASUS Aura controller found on D-Bus (is asusd running?)",
                )?
        };

        let proxy = AsusAuraProxy::builder(conn)
            .path(target_path.clone())?
            .build()
            .await
            .with_context(|| format!("Failed to bind Aura proxy at {}", target_path))?;

        let _ = proxy
            .brightness()
            .await
            .with_context(|| format!("Aura controller at {} is unresponsive", target_path))?;

        let saved_mode = proxy.led_mode_data().await.ok();
        let direct_writer = if allow_direct_sysfs && target_path.ends_with("/tuf") {
            DirectKbdRgbWriter::open()
        } else {
            None
        };

        Ok(Self {
            proxy,
            path: target_path,
            saved_mode,
            direct_writer,
        })
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn is_direct_sysfs(&self) -> bool {
        self.direct_writer.is_some()
    }

    /// Writes a static RGB color. Returns `true` if sent via direct sysfs.
    pub async fn set_rgb(&mut self, rgb: (u8, u8, u8)) -> Result<bool> {
        if let Some(ref mut writer) = self.direct_writer {
            if writer.write_rgb(rgb.0, rgb.1, rgb.2).is_ok() {
                return Ok(true);
            }
            eprintln!("[WARN] Direct sysfs kbd_rgb_mode write failed; falling back to asusd D-Bus");
            self.direct_writer = None;
        }
        self.proxy
            .set_led_mode_data((0, 0, rgb, rgb, "Med".to_string(), "Right".to_string()))
            .await?;
        Ok(false)
    }

    pub async fn restore_on_exit(&mut self, exit_mode: ExitMode) {
        match exit_mode {
            ExitMode::Keep => {}
            ExitMode::Off => {
                let _ = self.set_rgb((0, 0, 0)).await;
            }
            ExitMode::Restore => {
                if let Some(saved) = self.saved_mode.clone() {
                    let _ = self.proxy.set_led_mode_data(saved).await;
                } else {
                    let _ = self.set_rgb((0, 0, 0)).await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_introspection_child_nodes() {
        let xml = r#"
<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
<node name="/xyz/ljones/aura">
  <interface name="org.freedesktop.DBus.Properties"/>
  <node name="19b6"/>
  <node name="tuf"/>
</node>"#;
        assert_eq!(parse_child_nodes(xml), vec!["19b6", "tuf"]);
    }

    #[test]
    fn formats_non_persistent_kbd_rgb_cmd() {
        let mut buf = [0u8; 32];
        let n = format_kbd_rgb_cmd(255, 128, 7, &mut buf);
        assert_eq!(&buf[..n], b"1 0 255 128 7 0\n");
    }
}
