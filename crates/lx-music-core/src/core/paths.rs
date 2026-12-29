use std::path::{Path, PathBuf};

/// Use ordinary drive and UNC syntax so relative components and both slash
/// styles work when composing paths from a canonical Windows directory.
pub(crate) fn portable_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{unc}"));
        }
        if let Some(drive) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(drive);
        }
    }
    path.to_path_buf()
}

pub fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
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

pub fn radio_db_path() -> PathBuf {
    app_dir().join("radio.db")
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

#[cfg(windows)]
#[test]
fn portable_windows_directories_preserve_explicit_dot_components() {
    for (canonical, expected) in [
        (r"\\?\D:\Music", r"D:\Music\.\song.wav"),
        (r"\\?\UNC\NAS\Music", r"\\NAS\Music\.\song.wav"),
    ] {
        let path = portable_path(Path::new(canonical))
            .join(".")
            .join("song.wav");
        // Path equality itself ignores interior dots. Check the stored spelling.
        assert_eq!(path.as_os_str(), expected);
    }
}
