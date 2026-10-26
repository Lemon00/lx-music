use std::path::{Path, PathBuf};

pub fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
}

/// Point GTK/GLib at the portable tree shipped next to the exe.
/// Must run before any GTK/GIO initialization.
pub fn prepare_runtime_env() {
    strip_gtk3_modules();
    prefer_gtk4_base_theme();
    prefer_low_memory_linux_renderer();

    let Some(dir) = exe_dir() else {
        return;
    };

    // Only override prefixes when a bundled GTK tree is actually present.
    // Pointing them at `target/debug` makes gtk_init fail with
    // "GTK was not actually initialized".
    let bundled = dir.join("lib").join("gtk-4.0").is_dir()
        || dir.join("share").join("glib-2.0").join("schemas").is_dir();
    if bundled {
        set_env_path("GTK_EXE_PREFIX", &dir);
        set_env_path("GTK_DATA_PREFIX", &dir);
    }

    let schema = dir.join("share").join("glib-2.0").join("schemas");
    if schema.is_dir() {
        set_env_path("GSETTINGS_SCHEMA_DIR", &schema);
    }

    let loaders = dir
        .join("lib")
        .join("gdk-pixbuf-2.0")
        .join("2.10.0")
        .join("loaders");
    if loaders.is_dir() {
        set_env_path("GDK_PIXBUF_MODULEDIR", &loaders);
    }
    let cache = dir
        .join("lib")
        .join("gdk-pixbuf-2.0")
        .join("2.10.0")
        .join("loaders.cache");
    if cache.is_file() {
        set_env_path("GDK_PIXBUF_MODULE_FILE", &cache);
    }

    // Prefer software rendering on Windows portable builds unless user overrides.
    #[cfg(windows)]
    if std::env::var_os("GSK_RENDERER").is_none() {
        std::env::set_var("GSK_RENDERER", "cairo");
    }
    // Playback uses rodio, not GtkMediaFile. Disabling the GTK media backend
    // keeps GStreamer plugins from being mapped into the process.
    if std::env::var_os("GTK_MEDIA").is_none() {
        std::env::set_var("GTK_MEDIA", "none");
    }
}

/// Desktops that still ship GTK3 themes (Cinnamon/MATE/XFCE/Mint, etc.) publish
/// that name via XSettings. GTK4 then parses a GTK3 `gtk.css` and floods
/// `-gtk-outline-radius` / `shade` / `mix` warnings. Prefer Adwaita as the
/// base; the app already restyles via its own CssProvider.
///
/// Override with `GTK_THEME=…` when you have a real GTK4 theme.
fn prefer_gtk4_base_theme() {
    if std::env::var_os("GTK_THEME").is_none() {
        std::env::set_var("GTK_THEME", "Adwaita");
    }
}

/// GTK4's default GL renderer falls back to Mesa llvmpipe when DRI3/GPU is
/// unavailable. That CPU rasterizer typically holds 150–200 MiB of RSS
/// (`libLLVM` + one worker thread per core). cairo is much lighter.
///
/// `GSK_RENDERER=cairo` is not enough on its own: GDK still probes EGL and
/// loads llvmpipe. Disable GL/Vulkan/dmabuf unless the user picked a GPU renderer.
///
/// GTK 4.14 recognizes `GDK_DEBUG=gl-disable:vulkan-disable`. Newer GDK also
/// accepts `GDK_DISABLE=gl:vulkan:dmabuf`. Set both so either stack stays light.
/// Override with `GSK_RENDERER=ngl` (or `gl` / `vulkan`) when hardware GL works.
fn prefer_low_memory_linux_renderer() {
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("GSK_RENDERER").is_none() {
            std::env::set_var("GSK_RENDERER", "cairo");
        }
        let renderer = std::env::var("GSK_RENDERER").unwrap_or_default();
        if renderer.eq_ignore_ascii_case("cairo") {
            append_env_flags("GDK_DEBUG", &["gl-disable", "vulkan-disable"]);
            append_env_flags("GDK_DISABLE", &["gl", "vulkan", "dmabuf"]);
        }
    }
}

#[cfg(target_os = "linux")]
fn append_env_flags(key: &str, flags: &[&str]) {
    let mut parts: Vec<String> = std::env::var(key)
        .ok()
        .map(|v| {
            v.split([':', ' ', ','])
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    for flag in flags {
        if !parts.iter().any(|p| p.eq_ignore_ascii_case(flag)) {
            parts.push((*flag).to_string());
        }
    }
    std::env::set_var(key, parts.join(":"));
}

fn set_env_path(key: &str, path: &Path) {
    if std::env::var_os(key).is_none() {
        std::env::set_var(key, path);
    }
}

/// Desktop sessions often set `GTK_MODULES=xapp-gtk3-module`. That module is
/// GTK3-only; GTK4 logs a warning and, on some setups, fails to initialize.
fn strip_gtk3_modules() {
    const DROP: &[&str] = &["xapp-gtk3-module", "gail", "atk-bridge"];
    let Ok(raw) = std::env::var("GTK_MODULES") else {
        return;
    };
    let kept: Vec<&str> = raw
        .split(':')
        .map(str::trim)
        .filter(|m| !m.is_empty() && !DROP.iter().any(|d| m.eq_ignore_ascii_case(d)))
        .collect();
    if kept.len() == raw.split(':').filter(|m| !m.is_empty()).count() {
        return;
    }
    if kept.is_empty() {
        std::env::remove_var("GTK_MODULES");
    } else {
        std::env::set_var("GTK_MODULES", kept.join(":"));
    }
}

pub fn app_dir() -> PathBuf {
    if let Some(dir) = exe_dir() {
        let portable = dir.join("portable");
        if portable.is_dir() {
            return portable;
        }
    }
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("lx-music-gtk")
}

pub fn db_path() -> PathBuf {
    app_dir().join("lx.data.db")
}

pub fn user_api_path() -> PathBuf {
    app_dir().join("user_api.json")
}

/// Directory holding imported `.js` custom source scripts.
pub fn user_api_dir() -> PathBuf {
    let p = app_dir().join("user_api");
    let _ = std::fs::create_dir_all(&p);
    p
}

pub fn cache_dir() -> PathBuf {
    let p = app_dir().join("cache");
    let _ = std::fs::create_dir_all(&p);
    p
}
