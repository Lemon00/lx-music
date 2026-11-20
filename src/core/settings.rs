use crate::core::models::{PlayMode, Quality};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub window_width: i32,
    pub window_height: i32,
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
            desktop_lyric_played_color: "#07c556".into(),
            desktop_lyric_unplay_color: "#ffffff".into(),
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

            theme_id: "ios_alpine_light".into(),
            theme_light_id: "ios_alpine_light".into(),
            theme_dark_id: "ios_alpine_dark".into(),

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
        }
    }
}

impl Settings {
    pub fn path() -> PathBuf {
        crate::core::paths::app_dir().join("config_v2.json")
    }

    pub fn load() -> Self {
        let path = Self::path();
        let mut s = if let Ok(raw) = fs::read_to_string(&path) {
            match serde_json::from_str::<Settings>(&raw) {
                Ok(parsed) => parsed,
                Err(e) => {
                    // Falling back silently wipes every preference (theme included),
                    // so at least say which key broke.
                    eprintln!("settings: {} 解析失败，改用默认值: {e}", path.display());
                    Self::default()
                }
            }
        } else {
            let s = Self::default();
            s.save();
            return s;
        };
        // Older defaults (16/17) were hard to read; migrate into the comfortable range.
        let before = s.font_size;
        if s.font_size > 0 && s.font_size < 18 {
            s.font_size = 20;
        }
        s.font_size = s.font_size.clamp(14, 32);
        if s.font_size != before {
            s.save();
        }
        s
    }

    pub fn save(&self) {
        if let Some(parent) = Self::path().parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(raw) = serde_json::to_string_pretty(self) {
            let _ = fs::write(Self::path(), raw);
        }
    }

    pub fn export_json(&self) -> anyhow::Result<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    pub fn import_json(raw: &str) -> anyhow::Result<Self> {
        Ok(serde_json::from_str(raw)?)
    }
}
