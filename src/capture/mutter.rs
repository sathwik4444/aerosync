//! GNOME Mutter ScreenCast D-Bus backend (zero portal popup on GNOME Wayland).

use anyhow::{anyhow, Result};
use futures_util::StreamExt;
use gstreamer::prelude::*;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use zbus::{proxy, Connection};
use zvariant::{OwnedObjectPath, OwnedValue, Value};

use crate::color::ColorParams;
use crate::events::SharedState;

use super::gst_pipeline::{start_pipewire_pipeline, wait_pipeline_or_cancel};
use super::SharedTarget;

type RawPhysicalMonitor = (
    (String, String, String, String),
    Vec<(String, i32, i32, f64, f64, Vec<f64>, HashMap<String, OwnedValue>)>,
    HashMap<String, OwnedValue>,
);

type RawLogicalMonitor = (
    i32,
    i32,
    f64,
    u32,
    bool,
    Vec<(String, String, String, String)>,
    HashMap<String, OwnedValue>,
);

#[proxy(
    default_service = "org.gnome.Mutter.ScreenCast",
    default_path = "/org/gnome/Mutter/ScreenCast",
    interface = "org.gnome.Mutter.ScreenCast"
)]
trait MutterScreenCast {
    fn create_session(&self, properties: HashMap<&str, Value<'_>>) -> zbus::Result<OwnedObjectPath>;
}

#[proxy(
    default_service = "org.gnome.Mutter.ScreenCast",
    interface = "org.gnome.Mutter.ScreenCast.Session"
)]
trait MutterSession {
    fn record_monitor(
        &self,
        connector: &str,
        properties: HashMap<&str, Value<'_>>,
    ) -> zbus::Result<OwnedObjectPath>;
    fn start(&self) -> zbus::Result<()>;
    fn stop(&self) -> zbus::Result<()>;
}

#[proxy(
    default_service = "org.gnome.Mutter.ScreenCast",
    interface = "org.gnome.Mutter.ScreenCast.Stream"
)]
trait MutterStream {
    #[zbus(signal)]
    fn pipe_wire_stream_added(&self, node_id: u32) -> zbus::Result<()>;
}

#[proxy(
    default_service = "org.gnome.Mutter.DisplayConfig",
    default_path = "/org/gnome/Mutter/DisplayConfig",
    interface = "org.gnome.Mutter.DisplayConfig"
)]
trait MutterDisplayConfig {
    fn get_current_state(
        &self,
    ) -> zbus::Result<(
        u32,
        Vec<RawPhysicalMonitor>,
        Vec<RawLogicalMonitor>,
        HashMap<String, OwnedValue>,
    )>;
}

pub async fn is_available() -> bool {
    let Ok(conn) = Connection::session().await else {
        return false;
    };
    let Ok(dbus) = zbus::fdo::DBusProxy::new(&conn).await else {
        return false;
    };
    dbus.name_has_owner("org.gnome.Mutter.ScreenCast".try_into().unwrap())
        .await
        .unwrap_or(false)
}

async fn prioritized_connectors(conn: &Connection, preferred: Option<&str>) -> Vec<String> {
    let mut list: Vec<(bool, bool, String)> = Vec::new();
    if let Ok(dc) = MutterDisplayConfigProxy::new(conn).await {
        if let Ok((_serial, physical, logical, _props)) = dc.get_current_state().await {
            let mut primary_set = std::collections::HashSet::new();
            for (_, _, _, _, primary, attached, _) in logical {
                if primary {
                    for (c, _, _, _) in attached {
                        primary_set.insert(c);
                    }
                }
            }
            for ((connector, _, _, _), _, _) in physical {
                let is_primary = primary_set.contains(&connector);
                let is_edp = connector.starts_with("eDP");
                list.push((is_primary, is_edp, connector));
            }
        }
    }
    list.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
    let mut out: Vec<String> = list.into_iter().map(|(_, _, c)| c).collect();
    if let Some(pref) = preferred {
        if let Some(pos) = out.iter().position(|c| c == pref) {
            let p = out.remove(pos);
            out.insert(0, p);
        } else {
            out.insert(0, pref.to_string());
        }
    }
    if out.is_empty() {
        out.push("eDP-1".to_string());
    }
    out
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
    let conn = Connection::session().await?;
    let screencast = MutterScreenCastProxy::new(&conn).await?;
    let session_path = screencast.create_session(HashMap::new()).await?;
    let session = MutterSessionProxy::builder(&conn)
        .path(session_path)?
        .build()
        .await?;

    let mut stream_path = None;
    for attempt in 0..4 {
        if *cancel_rx.borrow() {
            let _ = session.stop().await;
            return Ok(());
        }
        for connector in prioritized_connectors(&conn, preferred_output.as_deref()).await {
            let mut props = HashMap::new();
            props.insert("cursor-mode", Value::from(0u32));
            if let Ok(path) = session.record_monitor(&connector, props).await {
                println!("[INFO] Locked Mutter ScreenCast onto {}", connector);
                stream_path = Some(path);
                break;
            }
        }
        if stream_path.is_some() {
            break;
        }
        if attempt < 3 {
            tokio::select! {
                _ = cancel_rx.changed() => { let _ = session.stop().await; return Ok(()); }
                _ = tokio::time::sleep(Duration::from_millis(300)) => {}
            }
        }
    }

    let Some(stream_path) = stream_path else {
        let _ = session.stop().await;
        return Err(anyhow!("No active monitor accepted Mutter ScreenCast"));
    };

    let stream = MutterStreamProxy::builder(&conn)
        .path(stream_path)?
        .build()
        .await?;
    let mut stream_added = stream.receive_pipe_wire_stream_added().await?;
    session.start().await?;

    let node_id = tokio::select! {
        _ = cancel_rx.changed() => {
            let _ = session.stop().await;
            return Ok(());
        }
        res = tokio::time::timeout(Duration::from_secs(3), stream_added.next()) => {
            match res {
                Ok(Some(msg)) => msg.args().ok().map(|a| a.node_id),
                _ => None,
            }
        }
    };

    let Some(stream_node) = node_id else {
        let _ = session.stop().await;
        return Err(anyhow!("Timed out waiting for Mutter PipeWire stream node"));
    };

    let pipeline = match start_pipewire_pipeline(
        None,
        stream_node,
        &shared_state,
        &target,
        params,
        fps_ac,
        fps_bat,
    ) {
        Ok(p) => p,
        Err(e) => {
            let _ = session.stop().await;
            return Err(e);
        }
    };

    let run_res = wait_pipeline_or_cancel(&pipeline, &mut cancel_rx).await;

    // Strict teardown order: stop Mutter session FIRST, then stop GStreamer pipeline.
    let _ = session.stop().await;
    let _ = pipeline.set_state(gstreamer::State::Null);
    run_res
}
