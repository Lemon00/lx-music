//! System tray controller.
//!
//! Linux cannot use `tray-icon` / libappindicator: that stack links GTK3.
//! GTK3 and GTK4 both export `gtk_init`; the linker then calls GTK3's
//! `gtk_init_check`, which segfaults in `g_option_context_parse`.

use crate::state::AppState;
use gtk::ApplicationWindow;
use std::sync::Arc;

pub struct TrayController {
    _private: (),
}

impl TrayController {
    pub fn try_create(state: Arc<AppState>, window: ApplicationWindow) -> Option<Self> {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            return native::try_create(state, window);
        }
        #[cfg(target_os = "linux")]
        {
            let _ = window;
            if state.settings.lock().tray_enable {
                eprintln!("Linux GTK4 暂不支持托盘（GTK3 AppIndicator 会与 GTK4 冲突导致崩溃）");
            }
            None
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        {
            let _ = (state, window);
            None
        }
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
mod native {
    use super::*;
    use gtk::prelude::*;
    use gtk::glib;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

    struct NativeTray {
        _tray: TrayIcon,
    }

    pub fn try_create(state: Arc<AppState>, window: ApplicationWindow) -> Option<super::TrayController> {
        if !state.settings.lock().tray_enable {
            return None;
        }
        let icon = match make_icon(&state.settings.lock().tray_theme) {
            Ok(i) => i,
            Err(e) => {
                eprintln!("tray icon unavailable: {e}");
                return None;
            }
        };
        let menu = Menu::new();
        let show = MenuItem::new("显示/隐藏主窗口", true, None);
        let play = MenuItem::new("播放/暂停", true, None);
        let next = MenuItem::new("下一首", true, None);
        let prev = MenuItem::new("上一首", true, None);
        let love = MenuItem::new("收藏当前", true, None);
        let quit = MenuItem::new("退出", true, None);
        let show_id = show.id().clone();
        let play_id = play.id().clone();
        let next_id = next.id().clone();
        let prev_id = prev.id().clone();
        let love_id = love.id().clone();
        let quit_id = quit.id().clone();
        let _ = menu.append(&show);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&play);
        let _ = menu.append(&next);
        let _ = menu.append(&prev);
        let _ = menu.append(&love);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&quit);

        let tray = match TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("LX Music")
            .with_icon(icon)
            .build()
        {
            Ok(t) => t,
            Err(e) => {
                eprintln!("create tray failed: {e}");
                return None;
            }
        };

        let win_hide = window.clone();
        window.connect_close_request(move |_| {
            win_hide.set_visible(false);
            glib::Propagation::Stop
        });

        let state_c = state.clone();
        let window_c = window.clone();
        glib::timeout_add_local(std::time::Duration::from_millis(120), move || {
            while let Ok(event) = MenuEvent::receiver().try_recv() {
                let id = event.id;
                if id == show_id {
                    let visible = window_c.is_visible();
                    window_c.set_visible(!visible);
                    if !visible {
                        window_c.present();
                    }
                } else if id == play_id {
                    state_c.player.toggle();
                } else if id == next_id {
                    state_c.player.next();
                } else if id == prev_id {
                    state_c.player.prev();
                } else if id == love_id {
                    if let Some(music) = state_c.player.current() {
                        state_c.add_to_list(crate::models::LIST_LOVE, &music);
                    }
                } else if id == quit_id {
                    state_c.persist();
                    std::process::exit(0);
                }
            }
            glib::ControlFlow::Continue
        });

        std::mem::forget(NativeTray { _tray: tray });
        Some(super::TrayController { _private: () })
    }

    fn make_icon(theme: &str) -> Result<Icon, String> {
        let (r, g, b) = match theme {
            "black" => (30u8, 30, 30),
            "color" | "native" | _ => (7u8, 197, 86),
        };
        let mut rgba = Vec::with_capacity(32 * 32 * 4);
        for y in 0..32 {
            for x in 0..32 {
                let edge = x < 2 || y < 2 || x > 29 || y > 29;
                if edge {
                    rgba.extend_from_slice(&[0, 0, 0, 0]);
                } else {
                    rgba.extend_from_slice(&[r, g, b, 255]);
                }
            }
        }
        Icon::from_rgba(rgba, 32, 32).map_err(|e| e.to_string())
    }
}
