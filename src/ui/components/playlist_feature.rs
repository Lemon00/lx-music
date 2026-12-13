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
        art.set_content_height(218);
        art.set_hexpand(true);
        let drawn_item = item.clone();
        art.set_draw_func(move |_, cr, w, h| {
            let seed = drawn_item
                .borrow()
                .as_ref()
                .map_or(0, |item| seed_of(&item.name));
            let (w, h) = (w as f64, h as f64);
            rounded_rect(cr, w, h, 14.0);
            cr.clip();
            let sky = gtk::cairo::LinearGradient::new(0.0, 0.0, w, h);
            sky.add_color_stop_rgb(0.0, 0.055, 0.145, 0.142);
            sky.add_color_stop_rgb(1.0, 0.22, 0.43, 0.42);
            let _ = cr.set_source(&sky);
            let _ = cr.paint();
            cr.set_source_rgba(0.612, 0.812, 0.800, 0.26);
            cr.arc(w * 0.79, h * 0.3, h * 0.115, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
            for layer in 0..5 {
                let phase = f64::from(seed % 73) * 0.1 + f64::from(layer) * 1.8;
                cr.move_to(0.0, h);
                for step in 0..=96 {
                    let x = f64::from(step) / 96.0;
                    let ridge = (x * 10.0 + phase).sin() * 0.065 + (x * 29.0 + phase).sin() * 0.024;
                    cr.line_to(x * w, h * (0.65 + f64::from(layer) * 0.065 + ridge));
                }
                cr.line_to(w, h);
                cr.close_path();
                cr.set_source_rgba(0.035, 0.105, 0.102, 0.22 + f64::from(layer) * 0.10);
                let _ = cr.fill();
            }
        });
        let widget = gtk::Overlay::new();
        widget.add_css_class("lx-discovery-hero");
        widget.set_child(Some(&art));
        widget.set_visible(false);
        let copy = gtk::Box::new(gtk::Orientation::Vertical, 10);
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
        copy.append(&source);
        copy.append(&title);
        copy.append(&sub);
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
