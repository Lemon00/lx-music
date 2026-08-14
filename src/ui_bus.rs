//! Cross-thread wakeups for the GTK main loop without polling.

use glib::MainContext;

#[derive(Clone, Copy, Debug)]
pub enum UiWake {
    Page,
    /// State changed; refresh the visible page without rebuilding the stack.
    Data,
    Toast,
    Search,
    Lyric,
    Settings,
}

static HANDLER: parking_lot::Mutex<Option<fn(UiWake)>> = parking_lot::Mutex::new(None);

pub fn set_handler(handler: fn(UiWake)) {
    *HANDLER.lock() = Some(handler);
}

pub fn emit(ev: UiWake) {
    let Some(handler) = *HANDLER.lock() else {
        return;
    };
    if MainContext::default().is_owner() {
        handler(ev);
        return;
    }
    let _ = glib::idle_add_once(move || handler(ev));
}
