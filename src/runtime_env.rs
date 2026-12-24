use std::path::Path;

/// Point GTK/GLib at the portable tree shipped next to the exe.
/// Must run before any GTK/GIO initialization.
pub fn prepare_runtime_env() {
    lx_music_core::core::mem::configure_allocator();
    strip_gtk3_modules();
    prefer_gtk4_base_theme();
    prefer_low_memory_renderer();

    let Some(dir) = lx_music_core::core::paths::exe_dir() else {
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

    let pixbuf_dir = dir.join("lib").join("gdk-pixbuf-2.0").join("2.10.0");
    let loaders = pixbuf_dir.join("loaders");
    if loaders.is_dir() {
        set_env_path("GDK_PIXBUF_MODULEDIR", &loaders);
    }
    // New packages put pixbufloader_svg.dll and loaders.cache in the exe root
    // directory, where bare-filename cache entries resolve cleanly. Keep legacy
    // loaders/ locations as fallbacks for older unpacked bundles.
    let root_cache = dir.join("loaders.cache");
    let legacy_cache = pixbuf_dir.join("loaders").join("loaders.cache");
    let cache = if root_cache.is_file() {
        root_cache
    } else if legacy_cache.is_file() {
        legacy_cache
    } else {
        pixbuf_dir.join("loaders.cache")
    };
    if cache.is_file() {
        set_env_path("GDK_PIXBUF_MODULE_FILE", &cache);
    }

    // Playback uses rodio, not GtkMediaFile. Disabling the GTK media backend
    // keeps GStreamer plugins from being mapped into the process.
    if std::env::var_os("GTK_MEDIA").is_none() {
        std::env::set_var("GTK_MEDIA", "none");
    }
}

fn prefer_gtk4_base_theme() {
    if std::env::var_os("GTK_THEME").is_none() {
        std::env::set_var("GTK_THEME", "Adwaita");
    }
}

fn prefer_low_memory_renderer() {
    #[cfg(windows)]
    if std::env::var_os("GSK_RENDERER").is_none() {
        std::env::set_var("GSK_RENDERER", "cairo");
    }
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("GSK_RENDERER").is_none() && should_force_cairo_renderer() {
            std::env::set_var("GSK_RENDERER", "cairo");
        }
    }
    #[cfg(any(target_os = "linux", windows))]
    {
        let renderer = std::env::var("GSK_RENDERER").unwrap_or_default();
        if renderer.eq_ignore_ascii_case("cairo") {
            disable_gdk_gpu_for_cairo();
        }
    }
}

#[cfg(target_os = "linux")]
fn should_force_cairo_renderer() -> bool {
    if session_likely_software_gl() {
        return true;
    }
    !hardware_gl_likely()
}

#[cfg(target_os = "linux")]
fn session_likely_software_gl() -> bool {
    const REMOTE: &[&str] = &[
        "XRDP_SESSION",
        "FREERDP_SESSION",
        "VNCSESSION",
        "X2GO_SESSION",
        "LX_FORCE_CAIRO",
    ];
    if REMOTE.iter().any(|k| std::env::var_os(k).is_some()) {
        return true;
    }
    match std::env::var("LIBGL_ALWAYS_SOFTWARE").as_deref() {
        Ok("1") | Ok("true") | Ok("TRUE") | Ok("yes") | Ok("YES") => true,
        _ => false,
    }
}

#[cfg(target_os = "linux")]
fn hardware_gl_likely() -> bool {
    let Ok(entries) = std::fs::read_dir("/dev/dri") else {
        return false;
    };
    for ent in entries.flatten() {
        let name = ent.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with("renderD") {
            continue;
        }
        if std::fs::File::open(ent.path()).is_err() {
            continue;
        }
        let driver_link = std::path::PathBuf::from(format!("/sys/class/drm/{name}/device/driver"));
        match std::fs::read_link(&driver_link) {
            Ok(target) => {
                let driver = target.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if matches!(driver, "vgem" | "vkms") {
                    continue;
                }
                return true;
            }
            Err(_) => return true,
        }
    }
    false
}

#[cfg(any(target_os = "linux", windows))]
fn disable_gdk_gpu_for_cairo() {
    append_env_flags("GDK_DISABLE", &["gl", "vulkan", "dmabuf"]);
    #[cfg(windows)]
    if gtk::major_version() > 4 || gtk::minor_version() >= 20 {
        append_env_flags("GDK_DISABLE", &["d3d11", "d3d12", "dcomp"]);
    }
    if gtk4_needs_legacy_gl_debug_disable() {
        append_env_flags("GDK_DEBUG", &["gl-disable", "vulkan-disable"]);
    }
}

#[cfg(any(target_os = "linux", windows))]
fn gtk4_needs_legacy_gl_debug_disable() -> bool {
    gtk::major_version() == 4 && gtk::minor_version() <= 14
}

#[cfg(any(target_os = "linux", windows))]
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
