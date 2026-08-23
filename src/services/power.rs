//! Power-save inhibitor: keep the system awake while audio is playing.

use crate::player::PlayerEvent;
use crate::core::state::AppState;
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
                    "sleep",
                    "infinity",
                ])
                .spawn()
            {
                Ok(child) => *guard = Some(child),
                Err(e) => eprintln!("systemd-inhibit unavailable: {e}"),
            }
        } else if let Some(mut child) = guard.take() {
            let _ = child.kill();
        }
    }
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
mod stub {
    pub fn inhibit(_active: bool) {}
}

/// Poll the player event bus and toggle the inhibitor. Call once at startup
/// with a dedicated [`Player::subscribe`] receiver.
pub fn spawn(state: Arc<AppState>, events: crossbeam_channel::Receiver<PlayerEvent>) {
    if !state.settings.lock().power_save_blocker {
        return;
    }
    std::thread::Builder::new()
        .name("lx-power".into())
        .stack_size(crate::core::mem::WORKER_STACK)
        .spawn(move || {
            let mut inhibited = false;
            loop {
                match events.recv() {
                    Ok(PlayerEvent::Play) => {
                        if !inhibited {
                            platform_inhibit(true);
                            inhibited = true;
                        }
                    }
                    Ok(PlayerEvent::Pause) | Ok(PlayerEvent::Stop) | Ok(PlayerEvent::TrackEnded) => {
                        if inhibited && !state.player.is_playing() {
                            platform_inhibit(false);
                            inhibited = false;
                        }
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            if inhibited {
                platform_inhibit(false);
            }
        })
        .ok();
}

fn platform_inhibit(active: bool) {
    #[cfg(target_os = "windows")]
    win::inhibit(active);
    #[cfg(target_os = "linux")]
    linux::inhibit(active);
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    stub::inhibit(active);
}
