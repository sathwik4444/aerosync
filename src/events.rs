//! Zero-polling D-Bus lifecycle state & listeners:
//! - UPower `OnBattery` (adaptive FPS/cadence)
//! - `xyz.ljones.Aura` `Brightness` (pauses capture at 0% backlight -> 0% CPU/GPU)
//! - `org.freedesktop.login1.Manager` `PrepareForSleep` (pauses before suspend, resumes on wake)
//! - `org.freedesktop.login1.Session` `LockedHint`/`Lock`/`Unlock` + `org.gnome.ScreenSaver`

use futures_util::StreamExt;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{watch, Notify};
use tokio::time::sleep;
use zbus::{proxy, Connection};
use zvariant::OwnedObjectPath;

use crate::aura::AsusAuraProxy;
use crate::config::RuntimeConfig;

pub const PAUSE_LOCKED: u8 = 1 << 0;
pub const PAUSE_SLEEPING: u8 = 1 << 1;
pub const PAUSE_BACKLIGHT_ZERO: u8 = 1 << 2;

pub struct SharedState {
    pub on_battery: AtomicBool,
    pub pause_mask: AtomicU8,
    pub state_notify: Notify,
    pub shutdown_tx: watch::Sender<bool>,
    pub shutdown_rx: watch::Receiver<bool>,
    pub verbose: bool,
}

impl SharedState {
    pub fn new(verbose: bool) -> Arc<Self> {
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        Arc::new(Self {
            on_battery: AtomicBool::new(false),
            pause_mask: AtomicU8::new(0),
            state_notify: Notify::new(),
            shutdown_tx,
            shutdown_rx,
            verbose,
        })
    }

    pub fn set_pause_bit(&self, bit: u8, active: bool) {
        let prev = if active {
            self.pause_mask.fetch_or(bit, Ordering::SeqCst)
        } else {
            self.pause_mask.fetch_and(!bit, Ordering::SeqCst)
        };
        if (prev & bit != 0) != active {
            self.state_notify.notify_waiters();
        }
    }

    pub fn is_paused(&self) -> bool {
        self.pause_mask.load(Ordering::Acquire) != 0
    }

    pub fn pause_reason(&self) -> &'static str {
        let mask = self.pause_mask.load(Ordering::Acquire);
        if (mask & PAUSE_SLEEPING) != 0 {
            "system sleep"
        } else if (mask & PAUSE_LOCKED) != 0 {
            "screen locked"
        } else if (mask & PAUSE_BACKLIGHT_ZERO) != 0 {
            "keyboard backlight off"
        } else {
            "active"
        }
    }

    pub fn trigger_shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
        self.state_notify.notify_waiters();
    }
}

#[proxy(
    default_service = "org.freedesktop.UPower",
    default_path = "/org/freedesktop/UPower",
    interface = "org.freedesktop.UPower"
)]
trait UPower {
    #[zbus(property)]
    fn on_battery(&self) -> zbus::Result<bool>;
}

#[proxy(
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1",
    interface = "org.freedesktop.login1.Manager"
)]
trait Login1Manager {
    #[zbus(signal)]
    fn prepare_for_sleep(&self, start: bool) -> zbus::Result<()>;

    #[allow(clippy::type_complexity)]
    fn list_sessions(&self) -> zbus::Result<Vec<(String, u32, String, String, OwnedObjectPath)>>;
}

#[proxy(
    default_service = "org.freedesktop.login1",
    interface = "org.freedesktop.login1.Session"
)]
trait Login1Session {
    #[zbus(property)]
    fn locked_hint(&self) -> zbus::Result<bool>;

    #[zbus(signal)]
    fn lock(&self) -> zbus::Result<()>;

    #[zbus(signal)]
    fn unlock(&self) -> zbus::Result<()>;
}

#[proxy(
    default_service = "org.gnome.ScreenSaver",
    default_path = "/org/gnome/ScreenSaver",
    interface = "org.gnome.ScreenSaver"
)]
trait ScreenSaver {
    fn get_active(&self) -> zbus::Result<bool>;

    #[zbus(signal)]
    fn active_changed(&self, new_value: bool) -> zbus::Result<()>;
}

pub fn spawn_listeners(
    state: Arc<SharedState>,
    sys_conn: Connection,
    aura_path: Option<String>,
    cfg: &RuntimeConfig,
) {
    tokio::spawn(run_upower_listener(Arc::clone(&state), sys_conn.clone()));

    if cfg.pause_on_zero_brightness {
        if let Some(path) = aura_path {
            tokio::spawn(run_brightness_listener(Arc::clone(&state), sys_conn.clone(), path));
        }
    }

    if cfg.pause_on_sleep {
        tokio::spawn(run_sleep_listener(Arc::clone(&state), sys_conn.clone()));
    }

    if cfg.pause_on_lock {
        tokio::spawn(run_lock_listener(Arc::clone(&state), sys_conn));
    }
}

async fn run_upower_listener(state: Arc<SharedState>, conn: Connection) {
    let mut shutdown = state.shutdown_rx.clone();
    loop {
        if *shutdown.borrow() {
            return;
        }
        if let Ok(proxy) = UPowerProxy::new(&conn).await {
            if let Ok(on_bat) = proxy.on_battery().await {
                let prev = state.on_battery.swap(on_bat, Ordering::SeqCst);
                if prev != on_bat {
                    state.state_notify.notify_waiters();
                }
            }
            let mut stream = proxy.receive_on_battery_changed().await;
            loop {
                tokio::select! {
                    _ = shutdown.changed() => return,
                    ev = stream.next() => match ev {
                        Some(chg) => {
                            if let Ok(val) = chg.get().await {
                                let prev = state.on_battery.swap(val, Ordering::SeqCst);
                                if prev != val {
                                    println!(
                                        "[INFO] Power source switched to {}",
                                        if val { "battery" } else { "AC" }
                                    );
                                    state.state_notify.notify_waiters();
                                }
                            }
                        }
                        None => break,
                    }
                }
            }
        }
        tokio::select! {
            _ = shutdown.changed() => return,
            _ = sleep(Duration::from_secs(5)) => {}
        }
    }
}

async fn run_brightness_listener(state: Arc<SharedState>, conn: Connection, aura_path: String) {
    let mut shutdown = state.shutdown_rx.clone();
    loop {
        if *shutdown.borrow() {
            return;
        }
        if let Ok(builder) = AsusAuraProxy::builder(&conn).path(aura_path.clone()) {
            if let Ok(proxy) = builder.build().await {
                if let Ok(b) = proxy.brightness().await {
                    state.set_pause_bit(PAUSE_BACKLIGHT_ZERO, b == 0);
                }
                let mut stream = proxy.receive_brightness_changed().await;
                loop {
                    tokio::select! {
                        _ = shutdown.changed() => return,
                        ev = stream.next() => match ev {
                            Some(chg) => {
                                if let Ok(val) = chg.get().await {
                                    if val == 0 {
                                        println!("[INFO] Keyboard backlight at 0 — pausing capture");
                                    } else if state.pause_mask.load(Ordering::Acquire) & PAUSE_BACKLIGHT_ZERO != 0 {
                                        println!("[INFO] Keyboard backlight restored ({}) — resuming", val);
                                    }
                                    state.set_pause_bit(PAUSE_BACKLIGHT_ZERO, val == 0);
                                }
                            }
                            None => break,
                        }
                    }
                }
            }
        }
        tokio::select! {
            _ = shutdown.changed() => return,
            _ = sleep(Duration::from_secs(5)) => {}
        }
    }
}

async fn run_sleep_listener(state: Arc<SharedState>, conn: Connection) {
    let mut shutdown = state.shutdown_rx.clone();
    loop {
        if *shutdown.borrow() {
            return;
        }
        if let Ok(proxy) = Login1ManagerProxy::new(&conn).await {
            if let Ok(mut stream) = proxy.receive_prepare_for_sleep().await {
                loop {
                    tokio::select! {
                        _ = shutdown.changed() => return,
                        sig = stream.next() => match sig {
                            Some(s) => {
                                if let Ok(args) = s.args() {
                                    if args.start {
                                        println!("[INFO] System suspending — pausing capture");
                                        state.set_pause_bit(PAUSE_SLEEPING, true);
                                    } else {
                                        println!("[INFO] System resumed — settling before restart");
                                        sleep(Duration::from_millis(800)).await;
                                        state.set_pause_bit(PAUSE_SLEEPING, false);
                                    }
                                }
                            }
                            None => break,
                        }
                    }
                }
            }
        }
        tokio::select! {
            _ = shutdown.changed() => return,
            _ = sleep(Duration::from_secs(5)) => {}
        }
    }
}

async fn run_lock_listener(state: Arc<SharedState>, sys_conn: Connection) {
    let s_login = Arc::clone(&state);
    tokio::spawn(async move {
        let mut shutdown = s_login.shutdown_rx.clone();
        let uid = unsafe { libc::getuid() };
        loop {
            if *shutdown.borrow() {
                return;
            }
            let sess_path = match Login1ManagerProxy::new(&sys_conn).await {
                Ok(mgr) => mgr
                    .list_sessions()
                    .await
                    .ok()
                    .and_then(|v| {
                        v.into_iter()
                            .find(|(_, u, _, seat, _)| *u == uid && !seat.is_empty())
                    })
                    .map(|(_, _, _, _, p)| p),
                Err(_) => None,
            };

            if let Some(path) = sess_path {
                if let Ok(builder) = Login1SessionProxy::builder(&sys_conn).path(path) {
                    if let Ok(sess) = builder.build().await {
                        if let Ok(locked) = sess.locked_hint().await {
                            s_login.set_pause_bit(PAUSE_LOCKED, locked);
                        }
                        let mut hint_stream = sess.receive_locked_hint_changed().await;
                        let Ok(mut lock_sig) = sess.receive_lock().await else {
                            continue;
                        };
                        let Ok(mut unlock_sig) = sess.receive_unlock().await else {
                            continue;
                        };
                        loop {
                            tokio::select! {
                                _ = shutdown.changed() => return,
                                ev = hint_stream.next() => match ev {
                                    Some(chg) => {
                                        if let Ok(locked) = chg.get().await {
                                            apply_lock_change(&s_login, locked);
                                        }
                                    }
                                    None => break,
                                },
                                sig = lock_sig.next() => {
                                    if sig.is_none() { break; }
                                    apply_lock_change(&s_login, true);
                                },
                                sig = unlock_sig.next() => {
                                    if sig.is_none() { break; }
                                    apply_lock_change(&s_login, false);
                                }
                            }
                        }
                    }
                }
            }
            tokio::select! {
                _ = shutdown.changed() => return,
                _ = sleep(Duration::from_secs(5)) => {}
            }
        }
    });

    // Also observe GNOME ScreenSaver when present (covers Mutter sessions without LockedHint updates).
    let s_gs = Arc::clone(&state);
    tokio::spawn(async move {
        let mut shutdown = s_gs.shutdown_rx.clone();
        loop {
            if *shutdown.borrow() {
                return;
            }
            if let Ok(sess_conn) = Connection::session().await {
                if let Ok(proxy) = ScreenSaverProxy::new(&sess_conn).await {
                    if let Ok(active) = proxy.get_active().await {
                        if active {
                            s_gs.set_pause_bit(PAUSE_LOCKED, true);
                        }
                    }
                    if let Ok(mut stream) = proxy.receive_active_changed().await {
                        loop {
                            tokio::select! {
                                _ = shutdown.changed() => return,
                                sig = stream.next() => match sig {
                                    Some(s) => {
                                        if let Ok(args) = s.args() {
                                            apply_lock_change(&s_gs, args.new_value);
                                        }
                                    }
                                    None => break,
                                }
                            }
                        }
                    } else {
                        // ScreenSaver service not active on non-GNOME desktops; stop polling tightly.
                        tokio::select! {
                            _ = shutdown.changed() => return,
                            _ = sleep(Duration::from_secs(60)) => continue,
                        }
                    }
                }
            }
            tokio::select! {
                _ = shutdown.changed() => return,
                _ = sleep(Duration::from_secs(60)) => {}
            }
        }
    });
}

fn apply_lock_change(state: &Arc<SharedState>, locked: bool) {
    if locked {
        if state.pause_mask.load(Ordering::Acquire) & PAUSE_LOCKED == 0 {
            println!("[INFO] Screen locked — pausing capture");
        }
        state.set_pause_bit(PAUSE_LOCKED, true);
    } else {
        let s = Arc::clone(state);
        tokio::spawn(async move {
            sleep(Duration::from_millis(450)).await;
            if !*s.shutdown_rx.borrow() {
                if s.pause_mask.load(Ordering::Acquire) & PAUSE_LOCKED != 0 {
                    println!("[INFO] Screen unlocked — resuming capture");
                }
                s.set_pause_bit(PAUSE_LOCKED, false);
            }
        });
    }
}
