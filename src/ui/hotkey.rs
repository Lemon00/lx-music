//! Local + global hotkey registration.
//!
//! Local shortcuts use GTK `ShortcutController` on the main window.
//! Global shortcuts use `global-hotkey` and are disabled on Wayland
//! (compositors reject global grabs for security).

use crate::application::state::AppState;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use gtk::prelude::*;
use gtk::{glib, ApplicationWindow, Shortcut, ShortcutController, ShortcutTrigger};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub struct HotKeyManager {
    global: Mutex<Option<GlobalHotKeyManager>>,
    /// Map of global-hotkey id → action name.
    global_ids: Mutex<HashMap<u32, String>>,
    stop: Mutex<Option<crossbeam_channel::Sender<()>>>,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
    alive: Arc<AtomicBool>,
}

impl HotKeyManager {
    pub fn new() -> Self {
        Self {
            global: Mutex::new(None),
            global_ids: Mutex::new(HashMap::new()),
            stop: Mutex::new(None),
            worker: Mutex::new(None),
            alive: Arc::new(AtomicBool::new(true)),
        }
    }

    pub fn attach_local(&self, window: &ApplicationWindow, state: &Arc<AppState>) {
        if !state.settings.read().hotkey_local_enable {
            return;
        }
        let controller = ShortcutController::new();
        controller.set_scope(gtk::ShortcutScope::Local);
        let bindings = state.settings.read().hotkey_local.clone();
        for (name, accel) in bindings {
            if accel.trim().is_empty() {
                continue;
            }
            let Some(trigger) = ShortcutTrigger::parse_string(&normalize_gtk_accel(&accel)) else {
                state.toast(format!("快捷键格式无效: {name} = {accel}"));
                continue;
            };
            let state_c = state.clone();
            let action_name = name.clone();
            let shortcut = Shortcut::builder()
                .trigger(&trigger)
                .action(&gtk::CallbackAction::new(move |_, _| {
                    let enabled = {
                        let settings = state_c.settings.read();
                        settings.hotkey_local_enable
                            && settings.hotkey_local.get(&action_name) == Some(&accel)
                    };
                    if !enabled {
                        return glib::Propagation::Proceed;
                    }
                    dispatch_action(&state_c, &action_name);
                    glib::Propagation::Stop
                }))
                .build();
            controller.add_shortcut(shortcut);
        }
        window.add_controller(controller);
    }

    pub fn start_global(&self, state: Arc<AppState>) {
        if self.global.lock().is_some() {
            return;
        }
        if !state.settings.read().hotkey_global_enable {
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
        for (name, accel) in state.settings.read().hotkey_global.clone() {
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
        let (stop, stopped) = crossbeam_channel::bounded(1);
        let alive = self.alive.clone();
        let worker = std::thread::Builder::new()
            .name("lx-hotkey".into())
            .stack_size(crate::core::mem::WORKER_STACK)
            .spawn(move || {
                let rx = GlobalHotKeyEvent::receiver();
                loop {
                    let event = crossbeam_channel::select_biased! {
                        recv(stopped) -> _ => break,
                        recv(rx) -> event => match event { Ok(event) => event, Err(_) => break },
                    };
                    if event.state != HotKeyState::Pressed {
                        continue;
                    }
                    let Some(name) = id_map.get(&event.id).cloned() else {
                        continue;
                    };
                    let state = state_c.clone();
                    let alive = alive.clone();
                    let _ = glib::idle_add_once(move || {
                        if !alive.load(Ordering::Acquire) {
                            return;
                        }
                        let enabled = {
                            let settings = state.settings.read();
                            settings.hotkey_global_enable
                                && settings
                                    .hotkey_global
                                    .get(&name)
                                    .and_then(|accel| parse_global_accel(accel))
                                    .is_some_and(|key| key.id() == event.id)
                        };
                        if !enabled {
                            return;
                        }
                        dispatch_action(&state, &name);
                    });
                }
            });
        match worker {
            Ok(worker) => {
                *self.stop.lock() = Some(stop);
                *self.worker.lock() = Some(worker);
            }
            Err(error) => {
                self.global.lock().take();
                self.global_ids.lock().clear();
                state.toast(format!("无法启动全局快捷键: {error}"));
            }
        }
    }
}

impl Drop for HotKeyManager {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        if let Some(stop) = self.stop.get_mut().take() {
            let _ = stop.try_send(());
        }
        if let Some(worker) = self.worker.get_mut().take() {
            let _ = worker.join();
        }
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
            crate::ui::toggle_main_window();
        }
        "desktop_lyric" => {
            let enable = state.update_settings(|s| {
                s.desktop_lyric_enable = !s.desktop_lyric_enable;
                s.desktop_lyric_enable
            });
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
        .replace(">+", ">")
}

fn parse_global_accel(accel: &str) -> Option<HotKey> {
    let mut mods = Modifiers::empty();
    let mut code = None;
    for part in accel.split('+') {
        let p = part.trim();
        if !matches!(
            p.to_ascii_lowercase().as_str(),
            "ctrl" | "control" | "alt" | "shift" | "super" | "meta" | "win"
        ) && code.is_some()
        {
            return None;
        }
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
            "mediaplaypause" => code = Some(Code::MediaPlayPause),
            "medianexttrack" => code = Some(Code::MediaTrackNext),
            "mediaprevioustrack" => code = Some(Code::MediaTrackPrevious),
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
                    _ => return None,
                };
            }
            _ => return None,
        }
    }
    Some(HotKey::new(Some(mods), code?))
}
