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

/// Pick a light GTK renderer without forcing software cairo on machines that
/// already have a usable GPU (Debian 13 / GTK 4.18 with Intel/AMD/NVIDIA).
///
/// - User `GSK_RENDERER=…` always wins.
/// - No DRM render node, remote desktop session, or `LIBGL_ALWAYS_SOFTWARE`:
///   use cairo and disable GL so GDK does not pull Mesa llvmpipe / libLLVM.
/// - Otherwise leave GSK unset so GTK can use ngl/gl on the GPU.
///
/// `GSK_RENDERER=cairo` alone still lets GDK probe EGL. Disable via
/// `GDK_DISABLE` (GTK ≥ ~4.16, including Debian 13's 4.18). Only also set the
/// legacy `GDK_DEBUG=gl-disable` flags on GTK 4.14.x — newer GDK removed those
/// keys and prints `Unrecognized value "gl-disable"`.
fn prefer_low_memory_linux_renderer() {
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("GSK_RENDERER").is_none() {
            if should_force_cairo_renderer() {
                std::env::set_var("GSK_RENDERER", "cairo");
            }
        }
        let renderer = std::env::var("GSK_RENDERER").unwrap_or_default();
        if renderer.eq_ignore_ascii_case("cairo") {
            disable_gdk_gl_for_cairo();
        }
    }
}

/// True when hardware GL is unlikely to work without falling back to llvmpipe.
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

/// A readable `/dev/dri/renderD*` bound to a real DRM driver (not vgem/vkms).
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
                let driver = target
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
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

#[cfg(target_os = "linux")]
fn disable_gdk_gl_for_cairo() {
    // Current GDK (4.16+/4.18): feature disables live here.
    append_env_flags("GDK_DISABLE", &["gl", "vulkan", "dmabuf"]);
    // GTK 4.14.x ignored GDK_DISABLE and needed these DEBUG keys instead.
    if gtk4_needs_legacy_gl_debug_disable() {
        append_env_flags("GDK_DEBUG", &["gl-disable", "vulkan-disable"]);
    }
}

/// GTK 4.14.x: `GDK_DEBUG=gl-disable`. GTK 4.16+ moved that to `GDK_DISABLE`
/// and treats the old DEBUG values as unrecognized.
#[cfg(target_os = "linux")]
fn gtk4_needs_legacy_gl_debug_disable() -> bool {
    match gtk4_version() {
        Some((4, minor, _)) if minor <= 14 => true,
        Some(_) => false,
        // Unknown: prefer quiet modern behavior (Debian 13 / 4.18).
        None => false,
    }
}

#[cfg(target_os = "linux")]
fn gtk4_version() -> Option<(u32, u32, u32)> {
    if let Ok(out) = std::process::Command::new("pkg-config")
        .args(["--modversion", "gtk4"])
        .output()
    {
        if out.status.success() {
            if let Some(v) = parse_semver_triple(&String::from_utf8_lossy(&out.stdout)) {
                return Some(v);
            }
        }
    }
    const PC: &[&str] = &[
        "/usr/lib/x86_64-linux-gnu/pkgconfig/gtk4.pc",
        "/usr/lib/aarch64-linux-gnu/pkgconfig/gtk4.pc",
        "/usr/lib64/pkgconfig/gtk4.pc",
        "/usr/lib/pkgconfig/gtk4.pc",
        "/usr/share/pkgconfig/gtk4.pc",
    ];
    for path in PC {
        if let Ok(text) = std::fs::read_to_string(path) {
            for line in text.lines() {
                let line = line.trim();
                if let Some(rest) = line.strip_prefix("Version:") {
                    if let Some(v) = parse_semver_triple(rest.trim()) {
                        return Some(v);
                    }
                }
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn parse_semver_triple(raw: &str) -> Option<(u32, u32, u32)> {
    let mut parts = raw
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty());
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    Some((major, minor, patch))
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
