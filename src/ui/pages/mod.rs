pub(in crate::ui) mod board;
pub(in crate::ui) mod download;
pub(in crate::ui) mod list;
pub(in crate::ui) mod play_detail;
pub(in crate::ui) mod radio;
pub(in crate::ui) mod search;
pub(in crate::ui) mod songlist;

/// Refresh just the hint, never invalidate a search or restart a network request.
fn playback_hint(state: &std::sync::Arc<crate::application::state::AppState>) -> gtk::Button {
    use crate::core::models::{Page, SettingTab};
    use gtk::prelude::*;
    let button = gtk::Button::new();
    button.add_css_class("flat");
    button.add_css_class("lx-playback-hint");
    button.set_halign(gtk::Align::Start);
    let weak: glib::SendWeakRef<gtk::Button> = button.downgrade().into();
    let sources = std::sync::Arc::downgrade(&state.sources);
    let refresh = move |button: &gtk::Button| {
        let Some(hub) = sources.upgrade() else {
            return;
        };
        let hint = hub.playback_hint();
        if let Some(until) = hub.playback_cooldown_until() {
            let button = button.downgrade();
            let sources = sources.clone();
            let delay = until.saturating_duration_since(std::time::Instant::now())
                + std::time::Duration::from_millis(1);
            glib::timeout_add_local_once(delay, move || {
                if let (Some(button), Some(hub)) = (button.upgrade(), sources.upgrade()) {
                    if hub.playback_hint().is_none() {
                        button.set_visible(false);
                    }
                }
            });
        }
        button.set_visible(hint.is_some());
        if let Some(hint) = hint {
            let link = if hint == crate::source::PlaybackBlock::Cooldown {
                "音源状态"
            } else {
                "音源设置"
            };
            button.set_label(&format!("{hint}  ·  {link} ›"));
        }
    };
    let update = refresh.clone();
    let subscription = state.sources.subscribe_js_status(move |_| {
        let weak = weak.clone();
        let update = update.clone();
        glib::idle_add_once(move || {
            if let Some(button) = weak.upgrade() {
                update(&button);
            }
        });
    });
    refresh(&button);
    let state = state.clone();
    button.connect_clicked(move |button| {
        let _keep_alive = &subscription;
        if state.sources.playback_hint() == Some(crate::source::PlaybackBlock::Cooldown) {
            if let Some(window) = button.root().and_downcast::<gtk::ApplicationWindow>() {
                crate::ui::tools::show(
                    &window,
                    &state,
                    crate::application::commands::ToolRequest::Health,
                );
                return;
            }
        }
        *state.navigation.setting_tab.lock() = SettingTab::Source;
        state.goto_page(Page::Setting);
    });
    button
}
