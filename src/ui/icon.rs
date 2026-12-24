//! Celadon music-note mark, embedded for standalone binaries and themed installs.

use gtk::gdk;
use gtk::prelude::*;
use std::path::PathBuf;

#[cfg(any(target_os = "windows", target_os = "macos"))]
use gtk::gdk_pixbuf::{Pixbuf, PixbufLoader};

pub const APP_ICON_NAME: &str = "org.lxmusic.gtk";

fn register_resources() {
    static REGISTER: std::sync::Once = std::sync::Once::new();
    REGISTER.call_once(|| {
        let bytes =
            glib::Bytes::from_static(include_bytes!("../../resources/icons/icons.gresource"));
        let resource = gio::Resource::from_data(&bytes).expect("invalid bundled icon resource");
        gio::resources_register(&resource);
    });
}

fn configure_theme(theme: &gtk::IconTheme) {
    register_resources();
    theme.add_resource_path("/org/lxmusic/gtk/icons");
    for path in icon_search_paths() {
        theme.add_search_path(path);
    }
}

/// A rounded outline heart, independent of the platform's favorite/star icon.
pub(in crate::ui) fn favorite_outline(size: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(size);
    area.set_content_height(size);
    area.set_draw_func(|area, cr, width, height| {
        let side = f64::from(width.min(height));
        cr.translate(
            (f64::from(width) - side) / 2.0,
            (f64::from(height) - side) / 2.0,
        );
        cr.scale(side / 24.0, side / 24.0);
        let color = area.color();
        cr.set_source_rgba(
            color.red().into(),
            color.green().into(),
            color.blue().into(),
            color.alpha().into(),
        );
        cr.set_line_width(1.8);
        cr.set_line_cap(cairo::LineCap::Round);
        cr.set_line_join(cairo::LineJoin::Round);
        cr.move_to(12.0, 20.0);
        cr.curve_to(9.0, 17.5, 3.0, 13.0, 3.0, 8.5);
        cr.curve_to(3.0, 3.5, 9.0, 2.0, 12.0, 6.5);
        cr.curve_to(15.0, 2.0, 21.0, 3.5, 21.0, 8.5);
        cr.curve_to(21.0, 13.0, 15.0, 17.5, 12.0, 20.0);
        cr.close_path();
        let _ = cr.stroke();
    });
    area
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
const ICON_32_PNG: &[u8] =
    include_bytes!("../../resources/icons/hicolor/32x32/apps/org.lxmusic.gtk.png");

/// Register icon search paths and set the GTK default window icon.
pub fn install() {
    if let Some(display) = gdk::Display::default() {
        let theme = gtk::IconTheme::for_display(&display);
        configure_theme(&theme);
    }
    gtk::Window::set_default_icon_name(APP_ICON_NAME);
}

pub fn apply_to_window(window: &impl IsA<gtk::Window>) {
    if let Some(display) = gdk::Display::default() {
        let theme = gtk::IconTheme::for_display(&display);
        if !theme.has_icon(APP_ICON_NAME) {
            configure_theme(&theme);
        }
    }
    window.set_icon_name(Some(APP_ICON_NAME));
}

#[cfg(test)]
#[test]
fn embedded_icon_is_available_without_filesystem_search_paths() {
    super::worker_saturation::isolated(|| {
        gtk::init().expect("icon lookup test needs a display");
        register_resources();
        let theme = gtk::IconTheme::new();
        theme.set_search_path(&[]);
        theme.set_resource_path(&["/org/lxmusic/gtk/icons"]);
        theme.set_theme_name(Some("hicolor"));
        assert!(theme.has_icon(APP_ICON_NAME));
        let bytes = gio::resources_lookup_data(
            "/org/lxmusic/gtk/icons/256x256/apps/org.lxmusic.gtk.png",
            gio::ResourceLookupFlags::NONE,
        )
        .unwrap();
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    });
}

fn icon_search_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/icons");
    if manifest.is_dir() {
        paths.push(manifest);
    }
    if let Some(exe) = crate::core::paths::exe_dir() {
        for rel in ["share/icons", "resources/icons"] {
            let p = exe.join(rel);
            if p.is_dir() {
                paths.push(p);
            }
        }
        let flat = exe.join("icons");
        if flat.is_dir() {
            paths.push(flat);
        }
    }
    paths
}

/// RGBA pixels for the system tray (`tray-icon` crate).
#[cfg(any(target_os = "windows", target_os = "macos"))]
pub fn tray_rgba(theme: &str) -> Result<(Vec<u8>, u32, u32), String> {
    let (mut rgba, w, h) = decode_png_rgba(ICON_32_PNG)?;
    if theme == "black" {
        for px in rgba.as_chunks_mut::<4>().0 {
            if px[3] == 0 {
                continue;
            }
            let lum = ((px[0] as u16 + px[1] as u16 + px[2] as u16) / 3) as u8;
            px[0] = lum / 5;
            px[1] = lum / 5;
            px[2] = lum / 5;
        }
    }
    Ok((rgba, w, h))
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn pixbuf_from_png(bytes: &[u8]) -> Result<Pixbuf, String> {
    // Pixbuf::from_read requires a 'static reader; PixbufLoader accepts a slice.
    let loader = PixbufLoader::new();
    loader.write(bytes).map_err(|e| e.to_string())?;
    loader.close().map_err(|e| e.to_string())?;
    loader
        .pixbuf()
        .ok_or_else(|| "failed to decode icon png".into())
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn decode_png_rgba(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    let pixbuf = pixbuf_from_png(bytes)?;
    let pixbuf = if pixbuf.has_alpha() {
        pixbuf
    } else {
        pixbuf
            .add_alpha(false, 0, 0, 0)
            .map_err(|e| e.to_string())?
    };
    let w = pixbuf.width();
    let h = pixbuf.height();
    if w <= 0 || h <= 0 {
        return Err("empty icon".into());
    }
    let stride = pixbuf.rowstride() as usize;
    let pixels = pixbuf.read_pixel_bytes();
    let src = pixels.as_ref();
    let width = w as usize;
    let height = h as usize;
    let mut rgba = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        let row = y * stride;
        let end = row + width * 4;
        if end > src.len() {
            return Err("icon pixel buffer too short".into());
        }
        rgba.extend_from_slice(&src[row..end]);
    }
    Ok((rgba, w as u32, h as u32))
}
