//! Shared loading, empty and error presentation without background timers.
use gtk::prelude::*;

#[derive(Clone)]
pub(in crate::ui) struct PageState {
    pub widget: gtk::Box,
    title: gtk::Label,
    detail: gtk::Label,
}

impl PageState {
    pub fn new(icon: &str) -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 10);
        widget.add_css_class("lx-page-state");
        widget.set_halign(gtk::Align::Fill);
        widget.set_valign(gtk::Align::Center);
        let image = gtk::Image::from_icon_name(icon);
        image.set_pixel_size(32);
        image.add_css_class("lx-state-icon");
        let title = gtk::Label::new(None);
        title.add_css_class("lx-state-title");
        let detail = gtk::Label::new(None);
        detail.add_css_class("lx-state-detail");
        for label in [&title, &detail] {
            label.set_wrap(true);
            label.set_wrap_mode(pango::WrapMode::WordChar);
            label.set_max_width_chars(44);
            label.set_justify(gtk::Justification::Center);
        }
        widget.append(&image);
        widget.append(&title);
        widget.append(&detail);
        Self {
            widget,
            title,
            detail,
        }
    }

    pub fn show(&self, title: &str, detail: &str) {
        self.title.set_text(title);
        self.detail.set_text(detail);
        self.widget.set_visible(true);
    }

    pub fn hide(&self) {
        self.widget.set_visible(false);
    }
}
