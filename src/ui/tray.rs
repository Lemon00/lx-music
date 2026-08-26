//! System tray controller.
//!
//! Linux cannot use `tray-icon` / libappindicator: that stack links GTK3.
//! GTK3 and GTK4 both export `gtk_init`; the linker then calls GTK3's
//! `gtk_init_check`, which segfaults in `g_option_context_parse`.

use crate::core::state::AppState;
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
    use std::cell::RefCell;
    use std::rc::Rc;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

    struct NativeTray {
        _tray: TrayIcon,
    }

    #[derive(Clone, Copy)]
    enum TrayAction {
        Show,
        Play,
        Next,
        Prev,
        Love,
        Quit,
    }

    thread_local! {
        static TRAY_HOOK: RefCell<Option<Rc<dyn Fn(TrayAction)>>> = const { RefCell::new(None) };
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

        // Keep !Send GTK widgets on the UI thread; worker only ships TrayAction.
        let state_ui = state.clone();
        let window_ui = window.clone();
        let hook = Rc::new(move |action: TrayAction| {
            match action {
                TrayAction::Show => {
                    let visible = window_ui.is_visible();
                    window_ui.set_visible(!visible);
                    if !visible {
                        window_ui.present();
                    }
                }
                TrayAction::Play => state_ui.player.toggle(),
                TrayAction::Next => state_ui.player.next(),
                TrayAction::Prev => state_ui.player.prev(),
                TrayAction::Love => {
                    if let Some(music) = state_ui.player.current() {
                        state_ui.add_to_list(crate::core::models::LIST_LOVE, &music);
                    }
                }
                TrayAction::Quit => {
                    state_ui.persist_now();
                    std::process::exit(0);
                }
            }
        }) as Rc<dyn Fn(TrayAction)>;
        TRAY_HOOK.with(|slot| *slot.borrow_mut() = Some(hook));

        let _ = std::thread::Builder::new()
            .name("lx-tray".into())
            .stack_size(crate::core::mem::WORKER_STACK)
            .spawn(move || {
                let rx = MenuEvent::receiver();
                while let Ok(event) = rx.recv() {
                    let id = event.id;
                    let action = if id == show_id {
                        TrayAction::Show
                    } else if id == play_id {
                        TrayAction::Play
                    } else if id == next_id {
                        TrayAction::Next
                    } else if id == prev_id {
                        TrayAction::Prev
                    } else if id == love_id {
                        TrayAction::Love
                    } else if id == quit_id {
                        TrayAction::Quit
                    } else {
                        continue;
                    };
                    let _ = glib::idle_add_once(move || {
                        TRAY_HOOK.with(|slot| {
                            if let Some(hook) = slot.borrow().clone() {
                                hook(action);
                            }
                        });
                    });
                }
            });

        std::mem::forget(NativeTray { _tray: tray });
        Some(super::TrayController { _private: () })
    }

    fn make_icon(theme: &str) -> Result<Icon, String> {
        let (rgba, w, h) = crate::ui::icon::tray_rgba(theme)?;
        Icon::from_rgba(rgba, w, h).map_err(|e| e.to_string())
    }
}
