//! XDG Desktop Portal ScreenCast backend (universal Wayland fallback via `ashpd`).
//! Supports persistent restore tokens (`0600`), automatic stale-token retry, and clean teardown.

use anyhow::{Context, Result};
use ashpd::desktop::screencast::{
    CursorMode, OpenPipeWireRemoteOptions, Screencast, SelectSourcesOptions, SourceType,
    StartCastOptions,
};
use ashpd::desktop::PersistMode;
use gstreamer::prelude::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::AsRawFd;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::watch;

use crate::color::ColorParams;
use crate::config::default_cache_dir;
use crate::events::SharedState;

use super::gst_pipeline::{start_pipewire_pipeline, wait_pipeline_or_cancel};
use super::SharedTarget;

pub async fn is_available() -> bool {
    let Ok(conn) = zbus::Connection::session().await else {
        return false;
    };
    let Ok(dbus) = zbus::fdo::DBusProxy::new(&conn).await else {
        return false;
    };
    dbus.name_has_owner("org.freedesktop.portal.Desktop".try_into().unwrap())
        .await
        .unwrap_or(false)
}

fn token_path() -> PathBuf {
    default_cache_dir().join("restore_token")
}

fn legacy_token_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home).join(".cache").join("aero_sync_token")
}

fn read_restore_token() -> Option<String> {
    let p = token_path();
    let raw = fs::read_to_string(&p)
        .or_else(|_| fs::read_to_string(legacy_token_path()))
        .ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn write_restore_token(token: &str) {
    let p = token_path();
    if let Some(parent) = p.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if fs::write(&p, token).is_ok() {
        let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o600));
    }
}

fn clear_restore_token() {
    let _ = fs::remove_file(token_path());
}

async fn open_portal_stream(
    screencast: &Screencast,
    token: Option<&str>,
) -> Result<(
    ashpd::desktop::Session<Screencast>,
    u32,
    std::os::unix::io::OwnedFd,
)> {
    let session = screencast.create_session(Default::default()).await?;

    let mut select_opts = SelectSourcesOptions::default()
        .set_cursor_mode(CursorMode::Hidden)
        .set_sources(Some(SourceType::Monitor.into()))
        .set_persist_mode(PersistMode::ExplicitlyRevoked);

    if let Some(t) = token {
        select_opts = select_opts.set_restore_token(Some(t));
    }

    screencast.select_sources(&session, select_opts).await?;
    let start_resp = screencast
        .start(&session, None, StartCastOptions::default())
        .await?;
    let start_data = start_resp.response()?;

    if let Some(new_tok) = start_data.restore_token() {
        write_restore_token(new_tok);
    }

    let stream_node = start_data
        .streams()
        .first()
        .context("Portal returned no screen-cast stream")?
        .pipe_wire_node_id();
    let pw_fd = screencast
        .open_pipe_wire_remote(&session, OpenPipeWireRemoteOptions::default())
        .await?;

    Ok((session, stream_node, pw_fd))
}

pub async fn run_capture(
    shared_state: Arc<SharedState>,
    target: Arc<SharedTarget>,
    params: ColorParams,
    fps_ac: u32,
    fps_bat: u32,
    mut cancel_rx: watch::Receiver<bool>,
) -> Result<()> {
    let screencast = Screencast::new().await?;
    let saved_tok = read_restore_token();

    let (session, stream_node, pw_fd) = match open_portal_stream(&screencast, saved_tok.as_deref()).await {
        Ok(res) => res,
        Err(first_err) if saved_tok.is_some() => {
            eprintln!(
                "[WARN] Portal restore token failed ({}); clearing token and retrying once",
                first_err
            );
            clear_restore_token();
            open_portal_stream(&screencast, None).await?
        }
        Err(e) => return Err(e),
    };

    let pipeline = match start_pipewire_pipeline(
        Some(pw_fd.as_raw_fd()),
        stream_node,
        &shared_state,
        &target,
        params,
        fps_ac,
        fps_bat,
    ) {
        Ok(p) => p,
        Err(e) => {
            let _ = session.close().await;
            return Err(e);
        }
    };

    let run_res = wait_pipeline_or_cancel(&pipeline, &mut cancel_rx).await;

    let _ = pipeline.set_state(gstreamer::State::Null);
    drop(pw_fd);
    let _ = session.close().await;
    run_res
}
