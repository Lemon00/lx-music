//! Cross-thread wakeups for the GTK main loop without polling.

use glib::MainContext;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiWake {
    Page,
    /// User-visible list / library mutations — refresh the current page.
    Data,
    /// Download-list only; ignored unless the Download page is visible.
    Download,
    DownloadProgress,
    Toast,
    Search,
    Lyric,
    Settings,
}

#[derive(Default)]
struct DispatchState {
    handler: Option<fn(UiWake)>,
    pending: u8,
    generation: u64,
}

impl DispatchState {
    fn replace(&mut self, handler: Option<fn(UiWake)>) {
        self.generation = self.generation.wrapping_add(1);
        self.pending = 0;
        self.handler = handler;
    }

    fn claim(&mut self, ev: UiWake) -> Option<u64> {
        self.handler?;
        if let Some(bit) = coalesce_bit(ev) {
            if self.pending & bit != 0 {
                return None;
            }
            self.pending |= bit;
        }
        Some(self.generation)
    }

    fn take(&mut self, ev: UiWake, generation: u64) -> Option<fn(UiWake)> {
        if self.generation != generation {
            return None;
        }
        if let Some(bit) = coalesce_bit(ev) {
            self.pending &= !bit;
        }
        self.handler
    }
}

static DISPATCH: parking_lot::Mutex<DispatchState> = parking_lot::Mutex::new(DispatchState {
    handler: None,
    pending: 0,
    generation: 0,
});

const BIT_DATA: u8 = 1;
const BIT_SEARCH: u8 = 2;
const BIT_LYRIC: u8 = 4;
const BIT_SETTINGS: u8 = 8;
const BIT_DOWNLOAD: u8 = 16;

fn coalesce_bit(ev: UiWake) -> Option<u8> {
    match ev {
        UiWake::Data => Some(BIT_DATA),
        UiWake::Download => Some(BIT_DOWNLOAD),
        UiWake::DownloadProgress => Some(32),
        UiWake::Search => Some(BIT_SEARCH),
        UiWake::Lyric => Some(BIT_LYRIC),
        UiWake::Settings => Some(BIT_SETTINGS),
        UiWake::Page | UiWake::Toast => None,
    }
}

pub fn set_handler(handler: fn(UiWake)) {
    DISPATCH.lock().replace(Some(handler));
}

pub fn emit(ev: UiWake) {
    let Some(generation) = DISPATCH.lock().claim(ev) else {
        return;
    };
    let dispatch = move || {
        // Release the lock before calling a handler that can emit another event.
        let handler = DISPATCH.lock().take(ev, generation);
        if let Some(handler) = handler {
            handler(ev);
        }
    };
    if coalesce_bit(ev).is_none() && MainContext::default().is_owner() {
        dispatch();
    } else {
        glib::idle_add_once(dispatch);
    }
}

pub fn clear_handler() {
    DISPATCH.lock().replace(None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_callback_cannot_claim_or_clear_replacement_pending_bit() {
        let mut state = DispatchState::default();
        state.replace(Some(|_| {}));
        let old = state.claim(UiWake::Data).unwrap();
        assert!(state.claim(UiWake::Data).is_none());
        state.replace(Some(|_| {}));
        let current = state.claim(UiWake::Data).unwrap();
        assert!(state.take(UiWake::Data, old).is_none());
        assert!(state.claim(UiWake::Data).is_none());
        assert!(state.take(UiWake::Data, current).is_some());
        assert!(state.claim(UiWake::Data).is_some());
        state.replace(None);
        assert!(state.claim(UiWake::Toast).is_none());
    }
}
