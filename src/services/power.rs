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
    use std::process::Command;
    use std::sync::Mutex;

    static CHILD: Mutex<Option<std::process::Child>> = Mutex::new(None);

    pub fn inhibit(active: bool) {
        let mut guard = CHILD.lock().unwrap_or_else(|e| e.into_inner());
        if active {
            if let Some(child) = guard.as_mut() {
                match child.try_wait() {
                    Ok(Some(_)) => {
                        guard.take();
                    }
                    Ok(None) => return,
                    Err(error) => {
                        eprintln!("systemd-inhibit status: {error}");
                        return;
                    }
                }
            }
            if guard.is_some() {
                return;
            }
            // Prefer systemd-inhibit; fall back to a no-op when unavailable.
            match Command::new("systemd-inhibit")
                .args([
                    "--what=idle:sleep",
                    "--who=lx-music-gtk",
                    "--why=Playing music",
                    "--mode=block",
                    "cat",
                ])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .spawn()
            {
                Ok(child) => *guard = Some(child),
                Err(e) => eprintln!("systemd-inhibit unavailable: {e}"),
            }
        } else if let Some(mut child) = guard.take() {
            drop(child.stdin.take());
            let _ = child.kill();
            let _ = child.wait();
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
    let thread = std::thread::Builder::new()
        .name("lx-power".into())
        .stack_size(crate::core::mem::WORKER_STACK)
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
