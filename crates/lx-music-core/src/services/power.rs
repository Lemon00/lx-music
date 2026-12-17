//! Power-save inhibitor: keep the system awake while audio is playing.

use crate::core::runtime_settings::RuntimeSettings;
use crate::player::Player;
use crate::player::PlayerEvent;
use std::sync::Arc;

#[cfg(target_os = "windows")]
mod win {
    use windows::Win32::System::Power::{
        SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
    };

    pub fn inhibit(active: bool) {
        unsafe {
            if active {
                let _ = SetThreadExecutionState(
                    ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED,
                );
            } else {
                let _ = SetThreadExecutionState(ES_CONTINUOUS);
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use mpris_server::zbus::{zvariant::OwnedFd, Connection};
    use std::sync::Mutex;
    use std::time::Duration;

    const DBUS_TIMEOUT: Duration = Duration::from_secs(2);

    enum ActiveLock {
        GnomeSession { conn: Connection, cookie: u32 },
        ScreenSaver { conn: Connection, cookie: u32 },
        Login1 { _fd: OwnedFd },
    }

    struct LinuxInhibitor {
        lock: ActiveLock,
        rt: tokio::runtime::Runtime,
    }

    static STATE: Mutex<Option<LinuxInhibitor>> = Mutex::new(None);

    async fn call_inhibit<B, R>(
        conn: &Connection,
        dest: &str,
        path: &str,
        iface: &str,
        body: &B,
    ) -> Option<R>
    where
        B: serde::ser::Serialize + mpris_server::zbus::zvariant::DynamicType,
        R: for<'de> serde::de::Deserialize<'de> + mpris_server::zbus::zvariant::Type,
    {
        let reply = tokio::time::timeout(
            DBUS_TIMEOUT,
            conn.call_method(Some(dest), path, Some(iface), "Inhibit", body),
        )
        .await
        .ok()?
        .ok()?;
        reply.body().deserialize().ok()
    }

    async fn acquire_lock() -> Option<ActiveLock> {
        if let Ok(Ok(conn)) = tokio::time::timeout(DBUS_TIMEOUT, Connection::session()).await {
            // GNOME/Cinnamon/MATE session inhibit: 4 (suspend) | 8 (idle).
            if let Some(cookie) = call_inhibit::<_, u32>(
                &conn,
                "org.gnome.SessionManager",
                "/org/gnome/SessionManager",
                "org.gnome.SessionManager",
                &("org.lxmusic.gtk", 0u32, "Playing music", 12u32),
            )
            .await
            {
                return Some(ActiveLock::GnomeSession { conn, cookie });
            }

            if let Some(cookie) = call_inhibit::<_, u32>(
                &conn,
                "org.freedesktop.ScreenSaver",
                "/org/freedesktop/ScreenSaver",
                "org.freedesktop.ScreenSaver",
                &("lx-music-gtk", "Playing music"),
            )
            .await
            {
                return Some(ActiveLock::ScreenSaver { conn, cookie });
            }
        }

        // Fall back to logind without interactive Polkit authorization so
        // playback never pops up a system password prompt.
        if let Ok(Ok(conn)) = tokio::time::timeout(DBUS_TIMEOUT, Connection::system()).await {
            for what in ["idle:sleep", "idle"] {
                if let Some(fd) = call_inhibit::<_, OwnedFd>(
                    &conn,
                    "org.freedesktop.login1",
                    "/org/freedesktop/login1",
                    "org.freedesktop.login1.Manager",
                    &(what, "lx-music-gtk", "Playing music", "block"),
                )
                .await
                {
                    return Some(ActiveLock::Login1 { _fd: fd });
                }
            }
        }

        None
    }

    pub fn inhibit(active: bool) {
        let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
        if active {
            if guard.is_some() {
                return;
            }
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            if let Some(lock) = rt.block_on(acquire_lock()) {
                *guard = Some(LinuxInhibitor { rt, lock });
            }
        } else if let Some(LinuxInhibitor { rt, lock }) = guard.take() {
            match lock {
                ActiveLock::GnomeSession { conn, cookie } => {
                    let _ = rt.block_on(tokio::time::timeout(
                        DBUS_TIMEOUT,
                        conn.call_method(
                            Some("org.gnome.SessionManager"),
                            "/org/gnome/SessionManager",
                            Some("org.gnome.SessionManager"),
                            "Uninhibit",
                            &(cookie,),
                        ),
                    ));
                    drop(conn);
                }
                ActiveLock::ScreenSaver { conn, cookie } => {
                    let _ = rt.block_on(tokio::time::timeout(
                        DBUS_TIMEOUT,
                        conn.call_method(
                            Some("org.freedesktop.ScreenSaver"),
                            "/org/freedesktop/ScreenSaver",
                            Some("org.freedesktop.ScreenSaver"),
                            "UnInhibit",
                            &(cookie,),
                        ),
                    ));
                    drop(conn);
                }
                ActiveLock::Login1 { _fd } => drop(_fd),
            }
        }
    }
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
mod stub {
    pub fn inhibit(_active: bool) {}
}

/// Poll the player event bus and toggle the inhibitor. Call once at startup
/// with a dedicated [`Player::subscribe`] receiver.
pub struct PowerService {
    stop: crossbeam_channel::Sender<()>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for PowerService {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn spawn(
    player: Arc<Player>,
    settings: Arc<RuntimeSettings>,
    events: crossbeam_channel::Receiver<PlayerEvent>,
) -> Option<PowerService> {
    if !settings.read().power_save_blocker {
        return None;
    }
    let (stop, stopped) = crossbeam_channel::bounded(1);
    let player = Arc::downgrade(&player);
    let stack_size = if cfg!(target_os = "linux") {
        crate::core::mem::JS_THREAD_STACK
    } else {
        crate::core::mem::WORKER_STACK
    };
    let thread = std::thread::Builder::new()
        .name("lx-power".into())
        .stack_size(stack_size)
        .spawn(move || {
            let mut inhibited = false;
            loop {
                let Some(player) = player.upgrade() else {
                    break;
                };
                let wanted = settings.read().power_save_blocker && player.is_playing();
                if wanted != inhibited {
                    platform_inhibit(wanted);
                    inhibited = wanted;
                }
                drop(player);
                // Derive the next inhibitor state from current playback, including
                // LoadFailed and track replacement, rather than a stale event.
                crossbeam_channel::select! {
                    recv(stopped) -> _ => break,
                    recv(events) -> event => if event.is_err() { break; },
                }
            }
            if inhibited {
                platform_inhibit(false);
            }
        })
        .map_err(|error| eprintln!("power: cannot start worker: {error}"))
        .ok()?;
    Some(PowerService {
        stop,
        thread: Some(thread),
    })
}

fn platform_inhibit(active: bool) {
    #[cfg(target_os = "windows")]
    win::inhibit(active);
    #[cfg(target_os = "linux")]
    linux::inhibit(active);
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    stub::inhibit(active);
}
