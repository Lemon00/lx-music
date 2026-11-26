//! Windows taskbar progress via `ITaskbarList3`.
//!
//! Driven by a short GTK timer so the button glow tracks playback even when
//! no `PlayerEvent` fires (steady progress between seeks).

#![cfg(target_os = "windows")]

use crate::application::state::AppState;
use gtk::glib;
use std::sync::Arc;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::{
    ITaskbarList3, TaskbarList, TBPF_NOPROGRESS, TBPF_NORMAL, TBPF_PAUSED,
};
use windows::Win32::UI::WindowsAndMessaging::IsWindow;

pub struct TaskbarProgress {
    source: Option<glib::SourceId>,
}

impl Drop for TaskbarProgress {
    fn drop(&mut self) {
        if let Some(source) = self.source.take() {
            source.remove();
        }
    }
}

impl TaskbarProgress {
    pub fn spawn(state: Arc<AppState>) -> Self {
        let state_ui = state;
        let mut hwnd = None;
        let mut taskbar = None::<ITaskbarList3>;
        let source = glib::timeout_add_local(std::time::Duration::from_millis(500), move || {
            if !state_ui.settings.read().show_task_progress {
                set_state(&mut taskbar, hwnd, ProgressKind::None);
                return glib::ControlFlow::Continue;
            }
            let hwnd_now = find_main_hwnd(&mut hwnd);
            if state_ui.player.is_playing() {
                let dur = state_ui.player.duration_ms().max(1);
                let pos = state_ui.player.position_ms().min(dur);
                set_state(&mut taskbar, hwnd_now, ProgressKind::Playing { pos, dur });
            } else if state_ui.player.is_loaded() {
                set_state(&mut taskbar, hwnd_now, ProgressKind::Paused);
            } else {
                set_state(&mut taskbar, hwnd_now, ProgressKind::None);
            }
            glib::ControlFlow::Continue
        });

        Self {
            source: Some(source),
        }
    }
}

#[derive(Clone, Copy)]
enum ProgressKind {
    None,
    Paused,
    Playing { pos: u64, dur: u64 },
}

fn find_main_hwnd(cached: &mut Option<HWND>) -> Option<HWND> {
    if let Some(hwnd) = *cached {
        if unsafe { IsWindow(hwnd).as_bool() } {
            return Some(hwnd);
        }
    }
    let hwnd = crate::ui::native_window::find_owned("LX Music");
    *cached = hwnd;
    hwnd
}

fn set_state(taskbar: &mut Option<ITaskbarList3>, hwnd: Option<HWND>, kind: ProgressKind) {
    let Some(hwnd) = hwnd else {
        return;
    };
    if taskbar.is_none() {
        *taskbar = unsafe {
            CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER)
        }
        .ok();
        if let Some(tb) = taskbar.as_ref() {
            unsafe {
                let _ = tb.HrInit();
            }
        }
    }
    let Some(taskbar) = taskbar.as_ref() else {
        return;
    };
    unsafe {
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
