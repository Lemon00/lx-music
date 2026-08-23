//! Application icon: lemon crate-label mark (fruit, slice, LEMON banner).

use gtk::gdk;
use gtk::prelude::*;
use std::path::PathBuf;

pub const APP_ICON_NAME: &str = "org.lxmusic.gtk";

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
}

pub fn header_logo() -> gtk::Image {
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
    }
    paths
}

/// RGBA pixels for the system tray (`tray-icon` crate).
#[cfg(any(target_os = "windows", target_os = "macos"))]
pub fn tray_rgba(theme: &str) -> Result<(Vec<u8>, u32, u32), String> {
    const ICON_32_PNG: &[u8] =
        include_bytes!("../../resources/icons/hicolor/32x32/apps/org.lxmusic.gtk.png");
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

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn decode_png_rgba(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    buf.truncate(info.buffer_size());
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((buf.len() / 3) * 4);
            for chunk in buf.chunks_exact(3) {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity((buf.len() / 2) * 4);
            for chunk in buf.chunks_exact(2) {
                out.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity(buf.len() * 4);
            for &g in &buf {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        other => return Err(format!("unsupported PNG color type: {other:?}")),
    };
    Ok((rgba, info.width, info.height))
}
