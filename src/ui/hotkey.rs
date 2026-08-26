//! Local + global hotkey registration.
//!
//! Local shortcuts use GTK `ShortcutController` on the main window.
//! Global shortcuts use `global-hotkey` and are disabled on Wayland
//! (compositors reject global grabs for security).

use crate::core::state::AppState;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use gtk::prelude::*;
use gtk::{glib, ApplicationWindow, Shortcut, ShortcutAction, ShortcutController, ShortcutTrigger};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;

pub struct HotKeyManager {
    global: Mutex<Option<GlobalHotKeyManager>>,
    /// Map of global-hotkey id → action name.
    global_ids: Mutex<HashMap<u32, String>>,
}

impl HotKeyManager {
    pub fn new() -> Self {
        Self {
            global: Mutex::new(None),
            global_ids: Mutex::new(HashMap::new()),
        }
    }

    pub fn attach_local(&self, window: &ApplicationWindow, state: &Arc<AppState>) {
        if !state.settings.lock().hotkey_local_enable {
            return;
        }
        let controller = ShortcutController::new();
        controller.set_scope(gtk::ShortcutScope::Local);
        let bindings = state.settings.lock().hotkey_local.clone();
        for (name, accel) in bindings {
            if accel.trim().is_empty() {
                continue;
            }
            let Some(trigger) = ShortcutTrigger::parse_string(&normalize_gtk_accel(&accel)) else {
                continue;
            };
            let state_c = state.clone();
            let action_name = name.clone();
            let action = ShortcutAction::parse_string("activate").unwrap_or_else(|| {
                // Fallback: custom callback via ClosureAction isn't always available;
                // use a named action on the window instead.
                ShortcutAction::parse_string("nothing").unwrap()
            });
            let _ = action;
            let shortcut = Shortcut::builder()
                .trigger(&trigger)
                .action(&gtk::CallbackAction::new(move |_, _| {
                    dispatch_action(&state_c, &action_name);
                    glib::Propagation::Stop
                }))
                .build();
            controller.add_shortcut(shortcut);
        }
        window.add_controller(controller);
    }

    pub fn start_global(&self, state: Arc<AppState>) {
        if !state.settings.lock().hotkey_global_enable {
            return;
        }
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            state.toast("Wayland 下全局快捷键不可用，已自动禁用");
            return;
        }
        let Ok(manager) = GlobalHotKeyManager::new() else {
            eprintln!("global hotkey manager unavailable");
            return;
        };
        let mut ids = HashMap::new();
        for (name, accel) in state.settings.lock().hotkey_global.clone() {
            if accel.trim().is_empty() {
                continue;
            }
            if let Some(hotkey) = parse_global_accel(&accel) {
                if manager.register(hotkey).is_ok() {
                    ids.insert(hotkey.id(), name);
                }
            }
        }
        *self.global_ids.lock() = ids;
        *self.global.lock() = Some(manager);

        let state_c = state.clone();
        let id_map = self.global_ids.lock().clone();
        // Block off the GTK loop: wake the UI only when a hotkey actually fires.
        let _ = std::thread::Builder::new()
            .name("lx-hotkey".into())
            .stack_size(crate::core::mem::WORKER_STACK)
            .spawn(move || {
                let rx = GlobalHotKeyEvent::receiver();
                while let Ok(event) = rx.recv() {
                    if event.state != HotKeyState::Pressed {
                        continue;
                    }
                    let Some(name) = id_map.get(&event.id).cloned() else {
                        continue;
                    };
                    let state = state_c.clone();
                    let _ = glib::idle_add_once(move || {
                        dispatch_action(&state, &name);
                    });
                }
            });
    }
}

impl Default for HotKeyManager {
    fn default() -> Self {
        Self::new()
    }
}

fn dispatch_action(state: &Arc<AppState>, name: &str) {
    match name {
        "toggle" => state.player.toggle(),
        "next" => state.player.next(),
        "prev" => state.player.prev(),
        "volume_up" => {
            let v = (state.player.volume() + 0.05).min(1.0);
            state.player.set_volume(v);
        }
        "volume_down" => {
            let v = (state.player.volume() - 0.05).max(0.0);
            state.player.set_volume(v);
        }
        "love" => {
            if let Some(music) = state.player.current() {
                state.add_to_list(crate::core::models::LIST_LOVE, &music);
            }
        }
        "hide_toggle" => {
            // Window show/hide is owned by the UI; toast as a stand-in until the
            // tray controller wires a shared handle.
            state.toast("切换主窗口显示（请使用托盘菜单）");
        }
        "desktop_lyric" => {
            let enable = {
                let mut s = state.settings.lock();
                s.desktop_lyric_enable = !s.desktop_lyric_enable;
                s.desktop_lyric_enable
            };
            state.persist();
            state.toast(if enable {
                "桌面歌词已开启"
            } else {
                "桌面歌词已关闭"
            });
            state.bump_settings_ui();
            crate::ui::bus::emit(crate::ui::bus::UiWake::Lyric);
        }
        _ => {}
    }
}

fn normalize_gtk_accel(accel: &str) -> String {
    accel
        .replace("Ctrl", "<Control>")
        .replace("Alt", "<Alt>")
        .replace("Shift", "<Shift>")
        .replace("space", "space")
}

fn parse_global_accel(accel: &str) -> Option<HotKey> {
    let mut mods = Modifiers::empty();
    let mut code = None;
    for part in accel.split('+') {
        let p = part.trim();
        match p.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods |= Modifiers::CONTROL,
            "alt" => mods |= Modifiers::ALT,
            "shift" => mods |= Modifiers::SHIFT,
            "super" | "meta" | "win" => mods |= Modifiers::SUPER,
            "space" => code = Some(Code::Space),
            "left" => code = Some(Code::ArrowLeft),
            "right" => code = Some(Code::ArrowRight),
            "up" => code = Some(Code::ArrowUp),
            "down" => code = Some(Code::ArrowDown),
            other if other.len() == 1 => {
                let c = other.chars().next()?.to_ascii_uppercase();
                code = match c {
                    'A' => Some(Code::KeyA),
                    'B' => Some(Code::KeyB),
                    'C' => Some(Code::KeyC),
                    'D' => Some(Code::KeyD),
                    'E' => Some(Code::KeyE),
                    'F' => Some(Code::KeyF),
                    'G' => Some(Code::KeyG),
                    'H' => Some(Code::KeyH),
                    'I' => Some(Code::KeyI),
                    'J' => Some(Code::KeyJ),
                    'K' => Some(Code::KeyK),
                    'L' => Some(Code::KeyL),
                    'M' => Some(Code::KeyM),
                    'N' => Some(Code::KeyN),
                    'O' => Some(Code::KeyO),
                    'P' => Some(Code::KeyP),
                    'Q' => Some(Code::KeyQ),
                    'R' => Some(Code::KeyR),
                    'S' => Some(Code::KeyS),
                    'T' => Some(Code::KeyT),
                    'U' => Some(Code::KeyU),
                    'V' => Some(Code::KeyV),
                    'W' => Some(Code::KeyW),
                    'X' => Some(Code::KeyX),
                    'Y' => Some(Code::KeyY),
                    'Z' => Some(Code::KeyZ),
                    _ => None,
                };
            }
            _ => {}
        }
    }
    Some(HotKey::new(Some(mods), code?))
}
