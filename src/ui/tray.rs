//! System tray controller.
//!
//! Linux cannot use `tray-icon` / libappindicator: that stack links GTK3.
//! GTK3 and GTK4 both export `gtk_init`; the linker then calls GTK3's
//! `gtk_init_check`, which segfaults in `g_option_context_parse`.

use crate::application::state::AppState;
use gtk::ApplicationWindow;
use std::sync::Arc;

/// “收藏当前” is an add action, not a toggle. Repeating it must not remove a favorite.
pub fn favorite_current(state: &AppState) {
    if let Some(station) = state.player.current_radio() {
        match state.radio.add_favorite(&station) {
            Ok(true) => state.toast("已收藏当前电台"),
            Ok(false) => state.toast("电台已在收藏中"),
            Err(error) => state.toast(format!("收藏电台失败：{error}")),
        }
    } else if let Some(music) = state.player.current() {
        state.add_to_list(crate::core::models::LIST_LOVE, &music);
    }
}

pub struct TrayController {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    _tray: tray_icon::TrayIcon,
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    stop: crossbeam_channel::Sender<()>,
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    worker: Option<std::thread::JoinHandle<()>>,
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    alive: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    window: gtk::glib::WeakRef<ApplicationWindow>,
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    close_handler: Option<gtk::glib::SignalHandlerId>,
}

impl TrayController {
    pub fn try_create(state: Arc<AppState>, window: ApplicationWindow) -> Option<Self> {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            native::try_create(state, window)
        }
        #[cfg(target_os = "linux")]
        {
            let _ = window;
            if state.settings.read().tray_enable {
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
    use gtk::glib;
    use gtk::prelude::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIconBuilder};

    #[derive(Clone, Copy)]
    enum TrayAction {
        Show,
        Play,
        Next,
        Prev,
        Love,
        Quit,
    }

    type TrayHook = Rc<dyn Fn(TrayAction)>;

    thread_local! {
        static TRAY_HOOK: RefCell<Option<TrayHook>> = const { RefCell::new(None) };
    }

    impl Drop for super::TrayController {
        fn drop(&mut self) {
            self.alive.store(false, Ordering::Release);
            let _ = self.stop.try_send(());
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
            if let (Some(window), Some(handler)) =
                (self.window.upgrade(), self.close_handler.take())
            {
                window.disconnect(handler);
            }
            TRAY_HOOK.with(|slot| slot.borrow_mut().take());
        }
    }

    pub fn try_create(
        state: Arc<AppState>,
        window: ApplicationWindow,
    ) -> Option<super::TrayController> {
        if !state.settings.read().tray_enable {
            return None;
        }
        let icon = match make_icon(&state.settings.read().tray_theme) {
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

        // Keep !Send GTK widgets on the UI thread; worker only ships TrayAction.
        let state_ui = state.clone();
        let window_ui = window.clone();
        let hook = Rc::new(move |action: TrayAction| match action {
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
            TrayAction::Love => favorite_current(&state_ui),
            TrayAction::Quit => {
                if let Some(app) = window_ui.application() {
                    app.quit();
                }
            }
        }) as Rc<dyn Fn(TrayAction)>;
        TRAY_HOOK.with(|slot| *slot.borrow_mut() = Some(hook));

        let (stop, stopped) = crossbeam_channel::bounded(1);
        let alive = Arc::new(AtomicBool::new(true));
        let alive_worker = alive.clone();
        let worker = std::thread::Builder::new()
            .name("lx-tray".into())
            .stack_size(crate::core::mem::WORKER_STACK)
            .spawn(move || {
                let rx = MenuEvent::receiver();
                loop {
                    let event = crossbeam_channel::select_biased! {
                        recv(stopped) -> _ => break,
                        recv(rx) -> event => match event { Ok(event) => event, Err(_) => break },
                    };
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
                    let alive = alive_worker.clone();
                    let _ = glib::idle_add_once(move || {
                        if !alive.load(Ordering::Acquire) {
                            return;
                        }
                        TRAY_HOOK.with(|slot| {
                            if let Some(hook) = slot.borrow().clone() {
                                hook(action);
                            }
                        });
                    });
                }
            });
        let worker = match worker {
            Ok(worker) => worker,
            Err(error) => {
                TRAY_HOOK.with(|slot| slot.borrow_mut().take());
                state.toast(format!("无法启动托盘事件处理: {error}"));
                return None;
            }
        };
        let close_handler = window.connect_close_request(move |window| {
            window.set_visible(false);
            glib::Propagation::Stop
        });
        Some(super::TrayController {
            _tray: tray,
            stop,
            worker: Some(worker),
            alive,
            window: window.downgrade(),
            close_handler: Some(close_handler),
        })
    }

    fn make_icon(theme: &str) -> Result<Icon, String> {
        let (rgba, w, h) = crate::ui::icon::tray_rgba(theme)?;
        Icon::from_rgba(rgba, w, h).map_err(|e| e.to_string())
    }
}
