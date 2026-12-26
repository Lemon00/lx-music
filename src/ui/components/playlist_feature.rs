use crate::application::state::AppState;
use crate::core::models::{OnlineSongList, Page};
use crate::ui::{open_online_songlist, rounded_rect, seed_of};
use gtk::prelude::*;
use std::{cell::RefCell, rc::Rc, sync::Arc};

/// One featured result from the selected provider. Artwork is a small Cairo
/// fallback; it does not introduce bundled photos, caches or animation timers.
#[derive(Clone)]
pub(in crate::ui) struct PlaylistFeature {
    pub widget: gtk::Overlay,
    title: gtk::Label,
    sub: gtk::Label,
    source: gtk::Label,
    art: gtk::DrawingArea,
    item: Rc<RefCell<Option<OnlineSongList>>>,
}

impl PlaylistFeature {
    pub fn new(state: &Arc<AppState>) -> Self {
        let item: Rc<RefCell<Option<OnlineSongList>>> = Rc::new(RefCell::new(None));
        let art = gtk::DrawingArea::new();
        art.set_content_height(100);
        art.set_hexpand(true);
        let drawn_item = item.clone();
        art.set_draw_func(move |_, cr, w, h| {
            let seed = drawn_item
                .borrow()
                .as_ref()
                .map_or(0, |item| seed_of(&item.name));
            let theme = crate::ui::theme::active_theme();
            let (pr, pg, pb) = (
                theme.primary.0 as f64 / 255.0,
                theme.primary.1 as f64 / 255.0,
                theme.primary.2 as f64 / 255.0,
            );
            let (w, h) = (w as f64, h as f64);
            rounded_rect(cr, w, h, 14.0);
            cr.clip();
            let sky = gtk::cairo::LinearGradient::new(0.0, 0.0, w, h);
            if theme.is_dark {
                sky.add_color_stop_rgb(0.0, pr * 0.24, pg * 0.24, pb * 0.26);
                sky.add_color_stop_rgb(0.6, pr * 0.36, pg * 0.36, pb * 0.38);
                sky.add_color_stop_rgb(1.0, pr * 0.18, pg * 0.20, pb * 0.24);
            } else {
                sky.add_color_stop_rgb(0.0, 0.84 + pr * 0.12, 0.90 + pg * 0.08, 0.89 + pb * 0.08);
                sky.add_color_stop_rgb(0.55, 0.78 + pr * 0.15, 0.86 + pg * 0.10, 0.85 + pb * 0.10);
                sky.add_color_stop_rgb(1.0, 0.70 + pr * 0.22, 0.80 + pg * 0.14, 0.79 + pb * 0.14);
            }
            let _ = cr.set_source(&sky);
            let _ = cr.paint();

            // Soft Android 17 Expressive translucent orbs on the right side.
            let orb_alpha = if theme.is_dark { 0.20 } else { 0.22 };
            cr.set_source_rgba(pr, pg, pb, orb_alpha);
            cr.arc(w * 0.82, h * 0.28, h * 0.34, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
            cr.set_source_rgba(1.0, 1.0, 1.0, if theme.is_dark { 0.07 } else { 0.36 });
            cr.arc(w * 0.72, h * 0.72, h * 0.26, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
            cr.set_source_rgba(pr, pg, pb, if theme.is_dark { 0.14 } else { 0.13 });
            cr.arc(w * 0.90, h * 0.78, h * 0.20, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();

            // Gentle layered tonal hills for depth without harsh contrast.
            for layer in 0..3 {
                let phase = f64::from(seed % 73) * 0.1 + f64::from(layer) * 1.9;
                cr.move_to(0.0, h);
                for step in 0..=96 {
                    let x = f64::from(step) / 96.0;
                    let ridge = (x * 7.5 + phase).sin() * 0.055 + (x * 19.0 + phase).sin() * 0.018;
                    cr.line_to(x * w, h * (0.72 + f64::from(layer) * 0.08 + ridge));
                }
                cr.line_to(w, h);
                cr.close_path();
                cr.set_source_rgba(
                    pr,
                    pg,
                    pb,
                    (if theme.is_dark { 0.14 } else { 0.08 }) + f64::from(layer) * 0.04,
                );
                let _ = cr.fill();
            }
        });
        let widget = gtk::Overlay::new();
        widget.add_css_class("lx-discovery-hero");
        widget.set_child(Some(&art));
        widget.set_visible(false);
        let copy = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let info = gtk::Box::new(gtk::Orientation::Vertical, 3);
        info.set_hexpand(true);
        copy.add_css_class("lx-hero-copy");
        copy.set_valign(gtk::Align::Center);
        copy.set_halign(gtk::Align::Fill);
        let source = gtk::Label::new(None);
        source.add_css_class("lx-hero-kicker");
        source.set_xalign(0.0);
        let title = gtk::Label::new(None);
        title.add_css_class("lx-hero-title");
        title.set_xalign(0.0);
        title.set_ellipsize(pango::EllipsizeMode::End);
        title.set_max_width_chars(1);
        title.set_hexpand(true);
        let sub = gtk::Label::new(None);
        sub.add_css_class("lx-hero-sub");
        sub.set_xalign(0.0);
        sub.set_ellipsize(pango::EllipsizeMode::End);
        sub.set_max_width_chars(1);
        let open = gtk::Button::with_label("打开歌单  →");
        open.set_halign(gtk::Align::Start);
        open.set_widget_name("featured-songlist-open");
        let selected = item.clone();
        let state = state.clone();
        open.connect_clicked(move |_| {
            if let Some(item) = selected.borrow().as_ref() {
                open_online_songlist(&state, item.clone(), Page::SongList);
            }
        });
        open.set_valign(gtk::Align::Center);
        info.append(&source);
        info.append(&title);
        info.append(&sub);
        copy.append(&info);
        copy.append(&open);
        widget.add_overlay(&copy);
        widget.set_measure_overlay(&copy, true);
        Self {
            widget,
            title,
            sub,
            source,
            art,
            item,
        }
    }

    pub fn adapt_to_height(&self, height: f64) {
        let compact = height > 0.0 && height < 360.0;
        if compact {
            self.widget.add_css_class("lx-hero-compact");
        } else {
            self.widget.remove_css_class("lx-hero-compact");
        }
        self.source.set_visible(!compact);
        self.sub.set_visible(!compact);
        self.art.set_content_height(if compact { 48 } else { 100 });
    }

    pub fn set(&self, item: Option<&OnlineSongList>) {
        if let Some(item) = item {
            self.title.set_text(&item.name);
            self.title.set_tooltip_text(Some(&item.name));
            self.source
                .set_text(&format!("{} · 精选歌单", item.source.short()));
            self.sub
                .set_text(&format!("{} · {} 首", item.author, item.total));
        }
        *self.item.borrow_mut() = item.cloned();
        self.widget.set_visible(item.is_some());
        self.art.queue_draw();
    }
}
