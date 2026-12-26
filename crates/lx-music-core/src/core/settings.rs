use crate::core::models::{PlayMode, Quality};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LightweightMode {
    #[default]
    Off,
    On,
    AutoTray,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub window_width: i32,
    pub window_height: i32,
    pub window_maximized: bool,
    pub font_size: i32,
    pub lang_id: String,
    pub api_source: String,
    pub source_name_type: String,
    pub is_show_animation: bool,
    pub random_animate: bool,
    pub window_size_id: i32,
    pub font: String,
    pub control_btn_position: String,
    pub play_bar_progress_style: String,
    pub transparent_window: bool,
    pub try_auto_update: bool,
    pub is_agree_pact: bool,
    pub start_in_fullscreen: bool,

    pub play_mode: PlayMode,
    pub play_quality: Quality,
    pub volume: f32,
    pub is_mute: bool,
    pub playback_rate: f32,
    pub output_device: String,
    pub replay_gain: ReplayGainMode,
    pub preserves_pitch: bool,
    pub startup_auto_play: bool,
    pub auto_skip_on_error: bool,
    pub is_save_play_time: bool,
    pub is_show_lyric_translation: bool,
    pub is_show_lyric_roma: bool,
    pub swap_lyric_trans_roma: bool,
    pub is_s2t: bool,
    pub is_play_lxlrc: bool,
    pub play_timeout_minutes: u32,
    pub wait_play_end_stop: bool,
    pub audio_visualization: bool,
    pub is_auto_clean_played_list: bool,
    pub show_task_progress: bool,
    pub status_bar_lyric: bool,

    pub play_detail_font_size: i32,
    pub play_detail_align: String,
    pub play_detail_zoom_active: bool,
    pub play_detail_delay_scroll: bool,

    pub desktop_lyric_enable: bool,
    pub desktop_lyric_lock: bool,
    pub desktop_lyric_always_on_top: bool,
    pub desktop_lyric_width: i32,
    pub desktop_lyric_height: i32,
    pub desktop_lyric_font_size: i32,
    pub desktop_lyric_opacity: u8,
    pub desktop_lyric_align: String,
    pub desktop_lyric_played_color: String,
    pub desktop_lyric_unplay_color: String,
    pub desktop_lyric_pause_hide: bool,
    pub desktop_lyric_is_delay_scroll: bool,
    pub desktop_lyric_fullscreen_hide: bool,
    pub desktop_lyric_show_taskbar: bool,
    pub desktop_lyric_always_on_top_loop: bool,
    pub desktop_lyric_lock_screen: bool,
    pub desktop_lyric_hover_hide: bool,
    pub desktop_lyric_ellipsis: bool,
    pub desktop_lyric_zoom: bool,
    pub desktop_lyric_direction: String,
    pub desktop_lyric_scroll_align: String,
    pub desktop_lyric_line_gap: i32,

    pub list_is_click_play_list: bool,
    pub list_is_show_source: bool,
    pub list_save_scroll: bool,
    pub list_add_location: String,
    pub list_action_buttons: bool,

    pub download_enable: bool,
    pub download_save_path: String,
    pub download_file_name: String,
    pub download_max_num: u32,
    pub download_skip_exist: bool,
    pub download_lrc: bool,
    pub download_embed_pic: bool,
    pub download_embed_lyric: bool,
    pub download_embed_tlyric: bool,
    pub download_embed_rlyric: bool,
    pub download_embed_lxlyric: bool,
    pub download_use_other_source: bool,
    pub download_save_group: bool,
    pub download_tlrc: bool,
    pub download_rlrc: bool,
    pub download_lxlrc: bool,
    pub download_lrc_format: String,

    pub search_show_hot: bool,
    pub search_show_history: bool,
    pub search_focus_box: bool,

    pub proxy_enable: bool,
    pub proxy_host: String,
    pub proxy_port: String,

    pub tray_enable: bool,
    pub tray_theme: String,
    pub power_save_blocker: bool,
    pub hotkey_local_enable: bool,
    pub hotkey_global_enable: bool,
    pub hotkey_local: std::collections::HashMap<String, String>,
    pub hotkey_global: std::collections::HashMap<String, String>,

    pub sound_effect_eq_enable: bool,
    pub sound_effect_eq_bands: [f32; 10],
    pub sound_effect_eq_preset: String,
    pub sound_effect_reverb_enable: bool,
    pub sound_effect_reverb_wet: f32,
    pub sound_effect_reverb_ir_path: String,
    pub sound_effect_pitch_enable: bool,
    pub sound_effect_pitch_semitones: f32,

    pub desktop_lyric_font: String,
    pub desktop_lyric_font_weight: String,

    pub sync_enable: bool,
    pub sync_mode: String,
    pub sync_server_port: String,
    pub sync_client_host: String,

    pub open_api_enable: bool,
    pub open_api_port: u16,
    pub open_api_bind_lan: bool,
    /// Required on every OpenAPI request (`?token=` / `X-Api-Token` / Bearer).
    /// Auto-filled on first enable if empty.
    pub open_api_token: String,

    pub theme_id: String,
    pub theme_light_id: String,
    pub theme_dark_id: String,

    pub odc_clear_search_input: bool,
    pub odc_clear_search_list: bool,

    pub custom_source_endpoint: String,
    pub last_list_id: String,
    pub last_search_source: String,
    pub last_search_type: String,
    pub last_leaderboard_source: String,
    pub last_leaderboard_id: String,
    pub last_songlist_source: String,
    pub last_songlist_sort: String,

    pub lightweight_mode: LightweightMode,
    pub lightweight_bypass_dsp: bool,
    pub lightweight_keep_desktop_lyric: bool,
    pub lightweight_evict_idle_pages: bool,
}

impl Default for Settings {
    fn default() -> Self {
        let download = dirs::desktop_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."))
            .to_string_lossy()
            .to_string();
        Self {
            window_width: 980,
            window_height: 670,
            window_maximized: false,
            font_size: 20,
            lang_id: "zh-cn".into(),
            api_source: "custom".into(),
            source_name_type: "alias".into(),
            is_show_animation: true,
            random_animate: true,
            window_size_id: 3,
            font: String::new(),
            control_btn_position: "right".into(),
            play_bar_progress_style: "mini".into(),
            transparent_window: false,
            try_auto_update: false,
            is_agree_pact: false,
            start_in_fullscreen: false,

            play_mode: PlayMode::ListLoop,
            play_quality: Quality::Q128k,
            volume: 1.0,
            is_mute: false,
            playback_rate: 1.0,
            output_device: String::new(),
            replay_gain: Default::default(),
            preserves_pitch: true,
            startup_auto_play: false,
            auto_skip_on_error: true,
            is_save_play_time: false,
            is_show_lyric_translation: false,
            is_show_lyric_roma: false,
            swap_lyric_trans_roma: false,
            is_s2t: false,
            is_play_lxlrc: true,
            play_timeout_minutes: 0,
            wait_play_end_stop: true,
            audio_visualization: false,
            is_auto_clean_played_list: false,
            show_task_progress: true,
            status_bar_lyric: true,

            play_detail_font_size: 28,
            play_detail_align: "center".into(),
            play_detail_zoom_active: false,
            play_detail_delay_scroll: true,

            desktop_lyric_enable: false,
            desktop_lyric_lock: false,
            desktop_lyric_always_on_top: true,
            desktop_lyric_width: 520,
            desktop_lyric_height: 140,
            desktop_lyric_font_size: 22,
            desktop_lyric_opacity: 95,
            desktop_lyric_align: "center".into(),
            desktop_lyric_played_color: "#9ccfcc".into(),
            desktop_lyric_unplay_color: "#e6f3f2".into(),
            desktop_lyric_pause_hide: true,
            desktop_lyric_is_delay_scroll: true,
            desktop_lyric_fullscreen_hide: true,
            desktop_lyric_show_taskbar: false,
            desktop_lyric_always_on_top_loop: false,
            desktop_lyric_lock_screen: cfg!(windows),
            desktop_lyric_hover_hide: false,
            desktop_lyric_ellipsis: false,
            desktop_lyric_zoom: false,
            desktop_lyric_direction: "horizontal".into(),
            desktop_lyric_scroll_align: "center".into(),
            desktop_lyric_line_gap: 15,

            list_is_click_play_list: false,
            list_is_show_source: true,
            list_save_scroll: true,
            list_add_location: "top".into(),
            list_action_buttons: true,

            download_enable: true,
            download_save_path: download,
            download_file_name: "歌名 - 歌手".into(),
            download_max_num: 3,
            download_skip_exist: true,
            download_lrc: false,
            download_embed_pic: true,
            download_embed_lyric: false,
            download_embed_tlyric: false,
            download_embed_rlyric: false,
            download_embed_lxlyric: true,
            download_use_other_source: false,
            download_save_group: false,
            download_tlrc: false,
            download_rlrc: false,
            download_lxlrc: true,
            download_lrc_format: "utf8".into(),

            search_show_hot: true,
            search_show_history: true,
            search_focus_box: false,

            proxy_enable: false,
            proxy_host: String::new(),
            proxy_port: String::new(),

            tray_enable: false,
            tray_theme: "native".into(),
            power_save_blocker: true,
            hotkey_local_enable: true,
            hotkey_global_enable: false,
            hotkey_local: [
                ("toggle", "space"),
                ("next", "Ctrl+Right"),
                ("prev", "Ctrl+Left"),
                ("volume_up", "Ctrl+Up"),
                ("volume_down", "Ctrl+Down"),
                ("love", "Ctrl+L"),
                ("hide_toggle", ""),
                ("desktop_lyric", "Ctrl+D"),
            ]
            .into_iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect(),
            hotkey_global: [
                ("toggle", "Ctrl+Alt+P"),
                ("next", "Ctrl+Alt+Right"),
                ("prev", "Ctrl+Alt+Left"),
                ("volume_up", "Ctrl+Alt+Up"),
                ("volume_down", "Ctrl+Alt+Down"),
                ("love", "Ctrl+Alt+L"),
                ("hide_toggle", "Ctrl+Alt+H"),
                ("desktop_lyric", "Ctrl+Alt+D"),
            ]
            .into_iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect(),

            sound_effect_eq_enable: false,
            sound_effect_eq_bands: [0.0; 10],
            sound_effect_eq_preset: "Flat".into(),
            sound_effect_reverb_enable: false,
            sound_effect_reverb_wet: 0.35,
            sound_effect_reverb_ir_path: String::new(),
            sound_effect_pitch_enable: false,
            sound_effect_pitch_semitones: 0.0,

            desktop_lyric_font: String::new(),
            desktop_lyric_font_weight: "normal".into(),

            sync_enable: false,
            sync_mode: "server".into(),
            sync_server_port: "23332".into(),
            sync_client_host: String::new(),

            open_api_enable: false,
            open_api_port: 23330,
            open_api_bind_lan: false,
            open_api_token: String::new(),

            theme_id: "tianqing".into(),
            theme_light_id: "tianqing".into(),
            theme_dark_id: "tianqing_dark".into(),

            odc_clear_search_input: false,
            odc_clear_search_list: false,

            custom_source_endpoint: String::new(),
            last_list_id: crate::core::models::LIST_DEFAULT.into(),
            last_search_source: "all".into(),
            last_search_type: "music".into(),
            last_leaderboard_source: "kw".into(),
            last_leaderboard_id: "kw__16".into(),
            last_songlist_source: "kw".into(),
            last_songlist_sort: "new".into(),

            lightweight_mode: LightweightMode::Off,
            lightweight_bypass_dsp: false,
            lightweight_keep_desktop_lyric: false,
            lightweight_evict_idle_pages: false,
        }
    }
}

impl Settings {
    pub fn path() -> PathBuf {
        crate::core::paths::app_dir().join("config_v2.json")
    }

    pub fn load() -> Self {
        Self::try_load().unwrap_or_else(|error| {
            eprintln!("settings: {error}");
            Self::default()
        })
    }

    pub fn try_load() -> anyhow::Result<Self> {
        Self::load_from(&Self::path(), &SETTINGS_BASELINE)
    }

    // Loading settings is read-only: HTTP/worker callers must not migrate or
    // create files as a side effect of fetching their configuration.
    fn load_from(
        path: &std::path::Path,
        baseline: &std::sync::Mutex<Option<Baseline>>,
    ) -> anyhow::Result<Self> {
        let mut baseline = baseline.lock().unwrap_or_else(|poison| poison.into_inner());
        let snapshot = read_baseline(path);
        // Retain the first snapshot used by this process; later worker reads
        // must not authorize overwriting changes made by another instance.
        baseline.get_or_insert_with(|| snapshot.clone());
        let snapshot = snapshot.map_err(anyhow::Error::msg)?;
        let mut s = match snapshot
            .primary
            .as_deref()
            .map(serde_json::from_slice::<Self>)
        {
            Some(Ok(settings)) => settings,
            initial => match snapshot.recovery.as_deref() {
                Some(backup) => serde_json::from_slice(backup)?,
                None => match initial {
                    Some(Err(error)) => return Err(error.into()),
                    None => Self::default(),
                    Some(Ok(_)) => unreachable!(),
                },
            },
        };
        // Older defaults (16/17) were hard to read; migrate into the comfortable range.
        if s.font_size > 0 && s.font_size < 18 {
            s.font_size = 20;
        }
        s.normalize();
        Ok(s)
    }

    /// The same invariants apply to disk, imported JSON, and runtime snapshots.
    pub fn normalize(&mut self) {
        fn finite(value: f32, default: f32, min: f32, max: f32) -> f32 {
            if value.is_finite() {
                value.clamp(min, max)
            } else {
                default
            }
        }
        self.volume = finite(self.volume, 1.0, 0.0, 1.0);
        self.playback_rate = finite(self.playback_rate, 1.0, 0.5, 3.0);
        for band in &mut self.sound_effect_eq_bands {
            *band = finite(*band, 0.0, -12.0, 12.0);
        }
        self.sound_effect_reverb_wet = finite(self.sound_effect_reverb_wet, 0.35, 0.0, 1.0);
        self.sound_effect_pitch_semitones =
            finite(self.sound_effect_pitch_semitones, 0.0, -12.0, 12.0);
        self.window_width = self.window_width.clamp(640, 7680);
        self.window_height = self.window_height.clamp(480, 4320);
        self.window_size_id = self.window_size_id.clamp(1, 5);
        self.font_size = self.font_size.clamp(14, 32);
        self.play_detail_font_size = self.play_detail_font_size.clamp(10, 96);
        self.desktop_lyric_width = self.desktop_lyric_width.clamp(100, 7680);
        self.desktop_lyric_height = self.desktop_lyric_height.clamp(40, 4320);
        self.desktop_lyric_font_size = self.desktop_lyric_font_size.clamp(10, 72);
        self.desktop_lyric_opacity = self.desktop_lyric_opacity.clamp(10, 100);
        self.desktop_lyric_line_gap = self.desktop_lyric_line_gap.clamp(0, 80);
        self.download_max_num = self.download_max_num.clamp(1, 8);
        self.play_timeout_minutes = self.play_timeout_minutes.min(1440);
        self.proxy_host = self.proxy_host.trim().to_string();
        self.proxy_port = self.proxy_port.trim().to_string();
        if let Ok(endpoint) = crate::core::http::source_endpoint(&self.custom_source_endpoint) {
            self.custom_source_endpoint = endpoint;
        }
        if !matches!(self.last_search_type.as_str(), "music" | "songlist") {
            self.last_search_type = "music".into();
        }
        if !matches!(self.list_add_location.as_str(), "top" | "bottom") {
            self.list_add_location = "top".into();
        }
    }

    pub fn try_save(&self) -> anyhow::Result<()> {
        self.save_to(&Self::path(), &SETTINGS_BASELINE)
    }

    fn save_to(
        &self,
        path: &std::path::Path,
        baseline: &std::sync::Mutex<Option<Baseline>>,
    ) -> anyhow::Result<()> {
        SettingsWrite::begin(path, baseline)?.save(self)
    }

    pub fn export_json(&self) -> anyhow::Result<String> {
        let mut settings = self.clone();
        settings.normalize();
        settings.validate()?;
        let json = serde_json::to_string_pretty(&settings)?;
        anyhow::ensure!(
            json.len() <= crate::core::storage::MAX_JSON_BYTES,
            "设置文件超过 16 MiB 限制"
        );
        Ok(json)
    }

    pub fn import_json(raw: &str) -> anyhow::Result<Self> {
        anyhow::ensure!(
            raw.len() <= crate::core::storage::MAX_JSON_BYTES,
            "设置文件超过 16 MiB 限制"
        );
        let mut settings: Self = serde_json::from_str(raw)?;
        settings.normalize();
        settings.validate()?;
        Ok(settings)
    }

    /// Reject configurations that cannot pass the application's next startup.
    pub fn validate(&self) -> anyhow::Result<()> {
        crate::core::http::source_endpoint(&self.custom_source_endpoint)?;
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq)]
struct FileSnapshot {
    primary: Option<Vec<u8>>,
    // A recovery file is part of the optimistic-write baseline only when the
    // primary was absent or invalid. A healthy primary does not depend on it.
    recovery: Option<Vec<u8>>,
}

type Baseline = Result<FileSnapshot, String>;

fn read_baseline(path: &std::path::Path) -> Baseline {
    let primary = crate::core::storage::read_optional(path).map_err(|error| error.to_string())?;
    let primary_valid = primary
        .as_deref()
        .is_some_and(|bytes| serde_json::from_slice::<Settings>(bytes).is_ok());
    let recovery = if primary_valid {
        None
    } else {
        crate::core::storage::read_optional(&path.with_extension("json.bak"))
            .map_err(|error| error.to_string())?
    };
    Ok(FileSnapshot { primary, recovery })
}

static SETTINGS_BASELINE: std::sync::Mutex<Option<Baseline>> = std::sync::Mutex::new(None);

/// Each application/test instance owns its path and optimistic-write baseline.
pub struct SettingsFile {
    path: PathBuf,
    baseline: std::sync::Mutex<Option<Baseline>>,
}

/// Hold the file lock across conflict detection, publication and any rollback.
pub(crate) struct SettingsWrite<'a> {
    path: &'a std::path::Path,
    baseline: &'a std::sync::Mutex<Option<Baseline>>,
    _lock: std::fs::File,
    write_uncertain: bool,
}

impl<'a> SettingsWrite<'a> {
    fn begin(
        path: &'a std::path::Path,
        baseline: &'a std::sync::Mutex<Option<Baseline>>,
    ) -> anyhow::Result<Self> {
        let writer = Self {
            path,
            baseline,
            _lock: crate::core::storage::lock(path)?,
            write_uncertain: false,
        };
        let mut baseline = baseline.lock().unwrap_or_else(|poison| poison.into_inner());
        let baseline = baseline.get_or_insert_with(|| read_baseline(path));
        anyhow::ensure!(
            baseline
                .as_ref()
                .map_err(|error| anyhow::anyhow!("初始配置读取失败，拒绝覆盖: {error}"))?
                == &read_baseline(path).map_err(anyhow::Error::msg)?,
            "设置已被另一实例修改，请重新启动后再保存"
        );
        Ok(writer)
    }

    pub(crate) fn save(&mut self, settings: &Settings) -> anyhow::Result<()> {
        let bytes = settings.export_json()?.into_bytes();
        let mut baseline = self
            .baseline
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        // Exit and debounce flushes can repeat the same save after a restore.
        if let Some(Ok(snapshot)) = baseline.as_ref() {
            if !self.write_uncertain && snapshot.primary.as_deref() == Some(bytes.as_slice()) {
                return Ok(());
            }
        }
        // A directory sync may fail after rename. A rollback must then write the
        // old bytes even if they match the last successfully recorded baseline.
        self.write_uncertain = true;
        crate::core::storage::save_json_locked::<Settings>(self.path, &bytes)?;
        self.write_uncertain = false;
        *baseline = Some(Ok(FileSnapshot {
            primary: Some(bytes),
            recovery: None,
        }));
        Ok(())
    }
}

impl Default for SettingsFile {
    fn default() -> Self {
        Self::new(Settings::path())
    }
}

impl SettingsFile {
    pub(crate) fn begin_write(&self) -> anyhow::Result<SettingsWrite<'_>> {
        SettingsWrite::begin(&self.path, &self.baseline)
    }

    pub(crate) fn path(&self) -> &std::path::Path {
        &self.path
    }

    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            baseline: std::sync::Mutex::new(None),
        }
    }

    pub fn load(&self) -> anyhow::Result<Settings> {
        Settings::load_from(&self.path, &self.baseline)
    }

    pub fn save(&self, settings: &Settings) -> anyhow::Result<()> {
        settings.save_to(&self.path, &self.baseline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("lx-settings-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> PathBuf {
            self.0.join("config.json")
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn import_normalizes_extreme_values_and_preserves_unrelated_preferences() {
        let s = Settings::import_json(
            r#"{
            "volume": 12, "playback_rate": -10, "download_max_num": 0,
            "desktop_lyric_width": -1, "desktop_lyric_line_gap": 2147483647,
            "desktop_lyric_opacity": 255, "play_timeout_minutes": 4294967295,
            "sound_effect_pitch_semitones": 1000, "last_search_type": "typo",
            "download_file_name": "歌手/歌名", "theme_id": "my-theme"
        }"#,
        )
        .unwrap();
        assert_eq!(s.volume, 1.0);
        assert_eq!(s.playback_rate, 0.5);
        assert_eq!(s.download_max_num, 1);
        assert_eq!(s.desktop_lyric_width, 100);
        assert_eq!(s.desktop_lyric_line_gap, 80);
        assert_eq!(s.desktop_lyric_opacity, 100);
        assert_eq!(s.play_timeout_minutes, 1440);
        assert_eq!(s.sound_effect_pitch_semitones, 12.0);
        assert_eq!(s.last_search_type, "music");
        assert_eq!(s.download_file_name, "歌手/歌名");
        assert_eq!(s.theme_id, "my-theme");
    }

    #[test]
    fn non_finite_runtime_values_export_as_readable_settings() {
        let s = Settings {
            volume: f32::NAN,
            playback_rate: f32::INFINITY,
            sound_effect_eq_bands: [f32::NAN; 10],
            sound_effect_reverb_wet: f32::NEG_INFINITY,
            ..Settings::default()
        };
        let roundtrip = Settings::import_json(&s.export_json().unwrap()).unwrap();
        assert_eq!(roundtrip.volume, 1.0);
        assert_eq!(roundtrip.playback_rate, 1.0);
        assert_eq!(roundtrip.sound_effect_eq_bands, [0.0; 10]);
        assert_eq!(roundtrip.sound_effect_reverb_wet, 0.35);
    }

    #[test]
    fn loading_is_read_only_including_font_migration_and_backup_recovery() {
        let fixture = Fixture::new();
        let path = fixture.path();
        Settings::load_from(&path, &std::sync::Mutex::new(None)).unwrap();
        assert_eq!(std::fs::read_dir(&fixture.0).unwrap().count(), 0);
        std::fs::write(&path, br#"{"font_size":16}"#).unwrap();
        let s = Settings::load_from(&path, &std::sync::Mutex::new(None)).unwrap();
        assert_eq!(s.font_size, 20);
        assert_eq!(std::fs::read(&path).unwrap(), br#"{"font_size":16}"#);
        std::fs::write(&path, b"broken").unwrap();
        std::fs::write(path.with_extension("json.bak"), br#"{"volume":0.25}"#).unwrap();
        let baseline = std::sync::Mutex::new(None);
        let s = Settings::load_from(&path, &baseline).unwrap();
        assert_eq!(s.volume, 0.25);
        assert_eq!(std::fs::read(&path).unwrap(), b"broken");
        s.save_to(&path, &baseline).unwrap();
        assert_eq!(
            std::fs::read(path.with_extension("json.bak")).unwrap(),
            br#"{"volume":0.25}"#
        );
    }

    #[test]
    fn later_reads_do_not_authorize_overwriting_external_changes() {
        let fixture = Fixture::new();
        let path = fixture.path();
        let baseline = std::sync::Mutex::new(None);
        let first = Settings::load_from(&path, &baseline).unwrap();
        first.save_to(&path, &baseline).unwrap();
        first.save_to(&path, &baseline).unwrap();
        std::fs::write(&path, br#"{"volume":0.25}"#).unwrap();
        assert_eq!(Settings::load_from(&path, &baseline).unwrap().volume, 0.25);
        assert!(first.save_to(&path, &baseline).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), br#"{"volume":0.25}"#);
    }

    #[test]
    fn initial_read_error_cannot_be_mistaken_for_missing_config() {
        let fixture = Fixture::new();
        let path = fixture.path();
        let baseline = std::sync::Mutex::new(None);
        std::fs::create_dir(&path).unwrap();
        assert!(Settings::load_from(&path, &baseline).is_err());
        std::fs::remove_dir(&path).unwrap();
        assert!(Settings::default().save_to(&path, &baseline).is_err());
        assert!(!path.exists());
    }

    #[test]
    fn recovered_settings_cannot_overwrite_a_changed_or_removed_backup() {
        for primary in [None, Some(b"broken".as_slice())] {
            for replacement in [None, Some(br#"{"volume":0.75}"#.as_slice())] {
                let fixture = Fixture::new();
                let path = fixture.path();
                let backup = path.with_extension("json.bak");
                if let Some(bytes) = primary {
                    std::fs::write(&path, bytes).unwrap();
                }
                std::fs::write(&backup, br#"{"volume":0.25}"#).unwrap();
                let file = SettingsFile::new(path.clone());
                let settings = file.load().unwrap();
                assert_eq!(settings.volume, 0.25);
                match replacement {
                    Some(bytes) => std::fs::write(&backup, bytes).unwrap(),
                    None => std::fs::remove_file(&backup).unwrap(),
                }
                assert!(file.save(&settings).is_err());
                assert_eq!(
                    crate::core::storage::read_optional(&path)
                        .unwrap()
                        .as_deref(),
                    primary
                );
                assert_eq!(
                    crate::core::storage::read_optional(&backup)
                        .unwrap()
                        .as_deref(),
                    replacement
                );
            }
        }
    }

    #[test]
    fn backup_created_after_loading_defaults_is_an_external_change() {
        let fixture = Fixture::new();
        let path = fixture.path();
        let file = SettingsFile::new(path.clone());
        let settings = file.load().unwrap();
        std::fs::write(path.with_extension("json.bak"), br#"{"volume":0.25}"#).unwrap();
        assert!(file.save(&settings).is_err());
        assert!(!path.exists());
    }

    #[test]
    fn export_rejects_settings_that_cannot_be_imported() {
        let settings = Settings {
            font: "x".repeat(crate::core::storage::MAX_JSON_BYTES),
            ..Settings::default()
        };
        assert!(settings.export_json().is_err());
    }

    #[test]
    fn lightweight_fields_default_for_legacy_json_and_roundtrip() {
        let legacy = Settings::import_json(r#"{"volume": 0.6}"#).unwrap();
        assert_eq!(legacy.lightweight_mode, LightweightMode::Off);
        assert!(!legacy.lightweight_bypass_dsp);
        assert!(!legacy.lightweight_keep_desktop_lyric);
        assert!(!legacy.lightweight_evict_idle_pages);

        let configured = Settings {
            lightweight_mode: LightweightMode::AutoTray,
            lightweight_bypass_dsp: true,
            lightweight_keep_desktop_lyric: true,
            lightweight_evict_idle_pages: true,
            ..Settings::default()
        };
        let roundtrip = Settings::import_json(&configured.export_json().unwrap()).unwrap();
        assert_eq!(roundtrip.lightweight_mode, LightweightMode::AutoTray);
        assert!(roundtrip.lightweight_bypass_dsp);
        assert!(roundtrip.lightweight_keep_desktop_lyric);
        assert!(roundtrip.lightweight_evict_idle_pages);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplayGainMode {
    #[default]
    Off,
    Track,
    Album,
}
