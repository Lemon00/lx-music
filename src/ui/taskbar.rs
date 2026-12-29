//! Windows taskbar progress via `ITaskbarList3`.
//!
//! Event-driven: runs a GTK timer only while playback is active and taskbar
//! progress is enabled by `EffectivePolicy`. Paused, stopped, or disabled
//! states perform a single state sync and keep zero active timers.

#![cfg(target_os = "windows")]

use crate::application::state::AppState;
use gtk::glib;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::{
    ITaskbarList3, TaskbarList, TBPF_NOPROGRESS, TBPF_NORMAL, TBPF_PAUSED,
};
use windows::Win32::UI::WindowsAndMessaging::IsWindow;

thread_local! {
    static TASKBAR_SYNC: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
}

struct TaskbarInner {
    hwnd: Option<HWND>,
    taskbar: Option<ITaskbarList3>,
    last_sent: Option<(isize, ProgressKind)>,
    timer: Option<(u64, glib::SourceId)>,
}

pub struct TaskbarProgress {
    inner: Rc<RefCell<TaskbarInner>>,
}

impl Drop for TaskbarProgress {
    fn drop(&mut self) {
        if let Some((_, source)) = self.inner.borrow_mut().timer.take() {
            source.remove();
        }
        TASKBAR_SYNC.with(|slot| slot.borrow_mut().take());
    }
}

pub fn sync() {
    TASKBAR_SYNC.with(|slot| {
        if let Some(cb) = slot.borrow().clone() {
            cb();
        }
    });
}

impl TaskbarProgress {
    pub fn spawn(state: Arc<AppState>) -> Self {
        let inner = Rc::new(RefCell::new(TaskbarInner {
            hwnd: None,
            taskbar: None,
            last_sent: None,
            timer: None,
        }));

        let apply_once = {
            let state = state.clone();
            let inner = inner.clone();
            Rc::new(move || -> (bool, u64) {
                let policy = state.policy();
                let playing = state.player.is_playing();
                let kind = if !policy.taskbar_progress || state.player.is_live() {
                    ProgressKind::None
                } else if playing {
                    let dur = state.player.duration_ms().max(1);
                    let pos = state.player.position_ms().min(dur);
                    ProgressKind::Playing { pos, dur }
                } else if state.player.is_loaded() {
                    ProgressKind::Paused
                } else {
                    ProgressKind::None
                };

                let mut guard = inner.borrow_mut();
                let hwnd_now = find_main_hwnd(&mut guard.hwnd);
                if let Some(hwnd) = hwnd_now {
                    let key = (hwnd.0 as isize, kind);
                    if guard.last_sent != Some(key) {
                        set_state(&mut guard.taskbar, Some(hwnd), kind);
                        guard.last_sent = Some(key);
                    }
                }
                (
                    matches!(kind, ProgressKind::Playing { .. }),
                    policy.ui_tick_ms,
                )
            })
        };

        let sync_fn = {
            let apply_once = apply_once.clone();
            let inner = inner.clone();
            Rc::new(move || {
                let (want_timer, tick_ms) = apply_once();
                if !want_timer {
                    if let Some((_, id)) = inner.borrow_mut().timer.take() {
                        id.remove();
                    }
                    return;
                }
                let needs_new = {
                    let mut guard = inner.borrow_mut();
                    match &guard.timer {
                        Some((ms, _)) if *ms == tick_ms => false,
                        Some(_) => {
                            if let Some((_, id)) = guard.timer.take() {
                                id.remove();
                            }
                            true
                        }
                        None => true,
                    }
                };
                if needs_new {
                    let apply_tick = apply_once.clone();
                    let inner_tick = Rc::downgrade(&inner);
                    let id = glib::timeout_add_local(
                        std::time::Duration::from_millis(tick_ms),
                        move || {
                            let Some(inner_strong) = inner_tick.upgrade() else {
                                return glib::ControlFlow::Break;
                            };
                            let (keep, _) = apply_tick();
                            if !keep {
                                inner_strong.borrow_mut().timer = None;
                                return glib::ControlFlow::Break;
                            }
                            glib::ControlFlow::Continue
                        },
                    );
                    inner.borrow_mut().timer = Some((tick_ms, id));
                }
            }) as Rc<dyn Fn()>
        };

        TASKBAR_SYNC.with(|slot| *slot.borrow_mut() = Some(sync_fn.clone()));
        sync_fn();

        Self { inner }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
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
