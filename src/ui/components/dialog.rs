//! Shared application dialog chrome. Constructed only when a dialog is opened.
use gtk::prelude::*;
use gtk::{Align, Box as GtkBox, Button, Label, Orientation, Window};

pub(in crate::ui) fn build(
    parent: Option<&Window>,
    title: &str,
    width: i32,
    height: i32,
) -> (Window, GtkBox) {
    let window = Window::builder()
        .title(title)
        .modal(true)
        .decorated(false)
        .destroy_with_parent(true)
        .default_width(width)
        .default_height(height)
        .build();
    window.set_transient_for(parent);
    window.add_css_class("lx-dialog");
    crate::ui::install_window_resize(&window);

    let shell = GtkBox::new(Orientation::Vertical, 0);
    shell.add_css_class("lx-dialog-shell");
    let header = GtkBox::new(Orientation::Horizontal, 12);
    header.add_css_class("lx-dialog-header");
    let brand = Label::new(Some("LX"));
    brand.add_css_class("lx-brand-mark");
    brand.set_valign(Align::Center);
    let heading = Label::new(Some(title));
    heading.add_css_class("lx-dialog-title");
    heading.set_xalign(0.0);
    heading.set_hexpand(true);
    heading.set_ellipsize(pango::EllipsizeMode::End);
    let close = Button::from_icon_name("window-close-symbolic");
    close.add_css_class("lx-dialog-close");
    close.set_tooltip_text(Some("关闭 · Esc"));
    let weak = window.downgrade();
    close.connect_clicked(move |_| {
        if let Some(window) = weak.upgrade() {
            window.close();
        }
    });
    header.append(&brand);
    header.append(&heading);
    header.append(&close);
    let handle = gtk::WindowHandle::new();
    handle.set_child(Some(&header));
    shell.append(&handle);

    let content = GtkBox::new(Orientation::Vertical, 12);
    content.add_css_class("lx-dialog-content");
    content.set_vexpand(true);
    shell.append(&content);
    window.set_child(Some(&shell));

    let keys = gtk::EventControllerKey::new();
    let weak = window.downgrade();
    keys.connect_key_pressed(move |_, key, _, _| {
        if key == gtk::gdk::Key::Escape {
            if let Some(window) = weak.upgrade() {
                window.close();
            }
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    window.add_controller(keys);
    (window, content)
}
