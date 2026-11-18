//! Cross-thread wakeups for the GTK main loop without polling.

use glib::MainContext;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiWake {
    Page,
    /// User-visible list / library mutations — refresh the current page.
    Data,
    /// Download-list only; ignored unless the Download page is visible.
    Download,
    Toast,
    Search,
    Lyric,
    Settings,
}

static HANDLER: parking_lot::Mutex<Option<fn(UiWake)>> = parking_lot::Mutex::new(None);
static PENDING: AtomicU8 = AtomicU8::new(0);

const BIT_DATA: u8 = 1;
const BIT_SEARCH: u8 = 2;
const BIT_LYRIC: u8 = 4;
const BIT_SETTINGS: u8 = 8;
const BIT_DOWNLOAD: u8 = 16;

fn coalesce_bit(ev: UiWake) -> Option<u8> {
    match ev {
        UiWake::Data => Some(BIT_DATA),
        UiWake::Download => Some(BIT_DOWNLOAD),
        UiWake::Search => Some(BIT_SEARCH),
        UiWake::Lyric => Some(BIT_LYRIC),
        UiWake::Settings => Some(BIT_SETTINGS),
        UiWake::Page | UiWake::Toast => None,
    }
}

pub fn set_handler(handler: fn(UiWake)) {
    *HANDLER.lock() = Some(handler);
}

pub fn emit(ev: UiWake) {
    let Some(handler) = *HANDLER.lock() else {
        return;
    };
    if let Some(bit) = coalesce_bit(ev) {
        let prev = PENDING.fetch_or(bit, Ordering::Relaxed);
        if prev & bit != 0 {
            return;
        }
        let _ = glib::idle_add_once(move || {
            PENDING.fetch_and(!bit, Ordering::Relaxed);
            handler(ev);
        });
        return;
    }
    if MainContext::default().is_owner() {
        handler(ev);
        return;
    }
    let _ = glib::idle_add_once(move || handler(ev));
}
