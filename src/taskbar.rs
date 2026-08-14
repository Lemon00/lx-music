//! Windows taskbar progress via `ITaskbarList3`.
//!
//! Driven by a short GTK timer so the button glow tracks playback even when
//! no `PlayerEvent` fires (steady progress between seeks).

#![cfg(target_os = "windows")]

use crate::player::PlayerEvent;
use crate::state::AppState;
use gtk::glib;
use std::sync::Arc;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::{
    ITaskbarList3, TaskbarList, TBPF_NOPROGRESS, TBPF_NORMAL, TBPF_PAUSED,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, IsWindow};
use windows::core::w;

pub struct TaskbarProgress {
    _keep: (),
}

impl TaskbarProgress {
    pub fn spawn(state: Arc<AppState>, events: crossbeam_channel::Receiver<PlayerEvent>) -> Self {
        // Background thread only drains events so the channel doesn't fill;
        // actual COM calls happen on the GTK main loop (STA-friendly).
        let state_bg = state.clone();
        std::thread::Builder::new()
            .name("lx-taskbar-events".into())
            .spawn(move || {
                while events.recv().is_ok() {
                    // Wake the UI poller indirectly — progress is polled on a
                    // timer; events just keep the subscription alive.
                    let _ = state_bg.player.is_playing();
                }
            })
            .ok();

        let state_ui = state;
        glib::timeout_add_local(std::time::Duration::from_millis(500), move || {
            if !state_ui.settings.lock().show_task_progress {
                set_state(None, ProgressKind::None);
                return glib::ControlFlow::Continue;
            }
            let hwnd = find_main_hwnd();
            if state_ui.player.is_playing() {
                let dur = state_ui.player.duration_ms().max(1);
                let pos = state_ui.player.position_ms().min(dur);
                set_state(hwnd, ProgressKind::Playing { pos, dur });
            } else if state_ui.player.current().is_some() {
                set_state(hwnd, ProgressKind::Paused);
            } else {
                set_state(hwnd, ProgressKind::None);
            }
            glib::ControlFlow::Continue
        });

        Self { _keep: () }
    }
}

enum ProgressKind {
    None,
    Paused,
    Playing { pos: u64, dur: u64 },
}

fn find_main_hwnd() -> Option<HWND> {
    unsafe {
        let hwnd = FindWindowW(None, w!("LX Music")).ok().unwrap_or(HWND::default());
        if hwnd.0.is_null() || !IsWindow(hwnd).as_bool() {
            None
        } else {
            Some(hwnd)
        }
    }
}

fn set_state(hwnd: Option<HWND>, kind: ProgressKind) {
    let Some(hwnd) = hwnd else {
        return;
    };
    let Ok(taskbar) = (unsafe {
        CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER)
    }) else {
        return;
    };
    unsafe {
        let _ = taskbar.HrInit();
        match kind {
            ProgressKind::None => {
                let _ = taskbar.SetProgressState(hwnd, TBPF_NOPROGRESS);
            }
            ProgressKind::Paused => {
                let _ = taskbar.SetProgressState(hwnd, TBPF_PAUSED);
            }
            ProgressKind::Playing { pos, dur } => {
                let _ = taskbar.SetProgressState(hwnd, TBPF_NORMAL);
                let _ = taskbar.SetProgressValue(hwnd, pos, dur);
            }
        }
    }
}
