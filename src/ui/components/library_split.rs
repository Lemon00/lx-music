use gtk::prelude::*;

/// Keep the rail's user-selected width while the song area follows the window.
pub(in crate::ui) fn build(rail: &gtk::Box, content: &gtk::Box) -> gtk::Paned {
    rail.set_size_request(152, -1);
    rail.set_halign(gtk::Align::Fill);
    let split = gtk::Paned::new(gtk::Orientation::Horizontal);
    split.add_css_class("lx-library-split");
    split.set_wide_handle(true);
    split.set_hexpand(true);
    split.set_vexpand(true);
    split.set_start_child(Some(rail));
    // Fixed-width table headings must not lock the divider at small window sizes.
    // Let the song pane scroll horizontally when its controls need more room.
    let viewport = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .min_content_width(420)
        .hexpand(true)
        .vexpand(true)
        .child(content)
        .build();
    split.set_end_child(Some(&viewport));
    split.set_resize_start_child(false);
    split.set_resize_end_child(true);
    split.set_shrink_start_child(false);
    split.set_shrink_end_child(false);
    split.set_position(224);
    split
}
