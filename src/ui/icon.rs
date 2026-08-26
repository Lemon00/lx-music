//! Application icon: lemon crate-label mark (fruit, slice, LEMON banner).

use gtk::gdk;
use gtk::gdk_pixbuf::{Pixbuf, PixbufLoader};
use gtk::prelude::*;
use std::path::PathBuf;

pub const APP_ICON_NAME: &str = "org.lxmusic.gtk";

#[cfg(any(target_os = "windows", target_os = "macos"))]
const ICON_32_PNG: &[u8] =
    include_bytes!("../../resources/icons/hicolor/32x32/apps/org.lxmusic.gtk.png");
const ICON_128_PNG: &[u8] =
    include_bytes!("../../resources/icons/hicolor/128x128/apps/org.lxmusic.gtk.png");

/// Register icon search paths and set the GTK default window icon.
pub fn install() {
    if let Some(display) = gdk::Display::default() {
        let theme = gtk::IconTheme::for_display(&display);
        for path in icon_search_paths() {
            theme.add_search_path(path);
        }
    }
    gtk::Window::set_default_icon_name(APP_ICON_NAME);
}

pub fn apply_to_window(window: &impl IsA<gtk::Window>) {
    window.set_icon_name(Some(APP_ICON_NAME));
    if let Some(display) = gdk::Display::default() {
        let theme = gtk::IconTheme::for_display(&display);
        if !theme.has_icon(APP_ICON_NAME) {
            for path in icon_search_paths() {
                theme.add_search_path(path);
            }
            window.set_icon_name(Some(APP_ICON_NAME));
        }
    }
}

pub fn header_logo() -> gtk::Image {
    // Prefer embedded PNG via gdk-pixbuf (already linked with GTK; no extra crate).
    if let Ok(pixbuf) = pixbuf_from_png(ICON_128_PNG) {
        let texture = gdk::Texture::for_pixbuf(&pixbuf);
        let img = gtk::Image::from_paintable(Some(&texture));
        img.set_pixel_size(28);
        img.add_css_class("lx-app-icon");
        return img;
    }
    let img = gtk::Image::from_icon_name(APP_ICON_NAME);
    img.set_pixel_size(28);
    img.add_css_class("lx-app-icon");
    img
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
        for px in rgba.chunks_exact_mut(4) {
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
