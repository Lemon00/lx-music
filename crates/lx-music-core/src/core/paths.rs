use std::path::PathBuf;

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
