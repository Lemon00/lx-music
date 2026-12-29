use serde::{Deserialize, Serialize};

/// Counts refer to the destination playlist, even when another list shares a file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LocalImportStats {
    pub added: usize,
    pub existing: usize,
    pub replaced: usize,
}

impl std::fmt::Display for LocalImportStats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "新增 {} 首", self.added)?;
        if self.existing > 0 {
            write!(f, "，已存在 {} 首", self.existing)?;
        }
        if self.replaced > 0 {
            write!(f, "，替换 {} 首", self.replaced)?;
        }
        Ok(())
    }
}

pub const LIST_DEFAULT: &str = "default";
pub const LIST_LOCAL: &str = "local_music";
pub const LIST_LOVE: &str = "love";
pub const LIST_TEMP: &str = "temp";
pub const LIST_DOWNLOAD: &str = "download";

pub fn is_builtin_list(id: &str) -> bool {
    matches!(
        id,
        LIST_DEFAULT | LIST_LOCAL | LIST_LOVE | LIST_TEMP | LIST_DOWNLOAD
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    #[default]
    Local,
    Kw,
    Kg,
    Tx,
    Wy,
    Mg,
    Custom,
}

impl Source {
    pub fn id(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Kw => "kw",
            Self::Kg => "kg",
            Self::Tx => "tx",
            Self::Wy => "wy",
            Self::Mg => "mg",
            Self::Custom => "custom",
        }
    }

    pub fn alias(self) -> &'static str {
        match self {
            Self::Local => "本地",
            Self::Kw => "酷我音乐",
            Self::Kg => "酷狗音乐",
            Self::Tx => "QQ音乐",
            Self::Wy => "网易音乐",
            Self::Mg => "咪咕音乐",
            Self::Custom => "自定义源",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Self::Local => "本地",
            Self::Kw => "酷我",
            Self::Kg => "酷狗",
            Self::Tx => "企鹅",
            Self::Wy => "网易",
            Self::Mg => "咪咕",
            Self::Custom => "自定义",
        }
    }

    pub fn from_id(id: &str) -> Self {
        Self::try_from_id(id).unwrap_or(Self::Local)
    }

    /// Strict decoding for persisted data; an unknown platform is not local music.
    pub fn try_from_id(id: &str) -> Option<Self> {
        match id {
            "local" => Some(Self::Local),
            "kw" => Some(Self::Kw),
            "kg" => Some(Self::Kg),
            "tx" => Some(Self::Tx),
            "wy" => Some(Self::Wy),
            "mg" => Some(Self::Mg),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }

    pub fn all_online() -> &'static [Source] {
        &[Self::Kw, Self::Kg, Self::Tx, Self::Wy, Self::Mg]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Quality {
    #[default]
    Q128k,
    Q320k,
    Flac,
    Wav,
}

impl Quality {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Q128k => "128k",
            Self::Q320k => "320k",
            Self::Flac => "flac",
            Self::Wav => "wav",
        }
    }

    pub fn parse_or_default(s: &str) -> Self {
        Self::try_from_str(s).unwrap_or(Self::Q128k)
    }

    pub fn try_from_str(s: &str) -> Option<Self> {
        match s {
            "128k" => Some(Self::Q128k),
            "320k" => Some(Self::Q320k),
            "flac" => Some(Self::Flac),
            "wav" => Some(Self::Wav),
            _ => None,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Q128k | Self::Q320k => "mp3",
            Self::Flac => "flac",
            Self::Wav => "wav",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MusicInfo {
    pub id: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    pub source: Source,
    pub interval: Option<String>,
    pub duration_ms: u64,
    pub pic_url: Option<String>,
    pub file_path: Option<String>,
    pub song_id: Option<String>,
    pub qualitys: Vec<String>,
    /// Raw platform payload kept verbatim so custom source scripts receive the
    /// same `musicInfo` shape the desktop app hands them.
    #[serde(default)]
    pub meta: Option<serde_json::Value>,
}

impl MusicInfo {
    pub(crate) fn local_import_id(path: &str, fingerprint: &str) -> String {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(path.as_bytes());
        hasher.update([0]);
        hasher.update(fingerprint.as_bytes());
        format!("local_{}", hex::encode(hasher.finalize()))
    }

    // Downloaded tracks may keep their online source for lyrics and artwork.
    pub fn has_local_file_path(&self) -> bool {
        self.file_path.as_deref().is_some_and(|path| {
            !path.trim().is_empty() && !path.contains('\0') && !path.contains("://")
        })
    }

    pub(crate) fn local_fingerprint(&self) -> Option<&str> {
        if self.source != Source::Local {
            return None;
        }
        self.meta
            .as_ref()?
            .get("lxLocalFingerprint")?
            .as_str()
            .filter(|value| !value.is_empty())
    }

    pub fn local(
        id: String,
        name: String,
        singer: String,
        album: String,
        path: String,
        duration_ms: u64,
    ) -> Self {
        Self {
            id,
            name,
            singer,
            album,
            source: Source::Local,
            interval: Some(format_interval(duration_ms)),
            duration_ms,
            pic_url: None,
            file_path: Some(path),
            song_id: None,
            qualitys: vec!["local".into()],
            meta: None,
        }
    }

    pub fn display_title(&self) -> String {
        if self.singer.is_empty() {
            self.name.clone()
        } else {
            format!("{} - {}", self.name, self.singer)
        }
    }

    pub fn slim_for_queue(&self) -> Self {
        self.clone()
    }

    pub fn is_display_slim(&self) -> bool {
        self.meta.is_none()
    }

    pub fn interval_or(&self) -> String {
        self.interval.clone().unwrap_or_else(|| "-".into())
    }
}

impl Default for MusicInfo {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            singer: String::new(),
            album: String::new(),
            source: Source::Local,
            interval: None,
            duration_ms: 0,
            pic_url: None,
            file_path: None,
            song_id: None,
            qualitys: Vec::new(),
            meta: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub source: Option<Source>,
    pub source_list_id: Option<String>,
    pub position: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OnlineSongList {
    pub id: String,
    pub name: String,
    pub author: String,
    pub desc: String,
    pub img: String,
    pub source: Source,
    pub play_count: String,
    pub total: u32,
}

/// One selectable songlist category / tag (desktop TagList item).
#[derive(Debug, Clone)]
pub struct SongListTag {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct SongListTagGroup {
    pub name: String,
    pub tags: Vec<SongListTag>,
}

#[derive(Debug, Clone, Default)]
pub struct SongListTags {
    pub hot: Vec<SongListTag>,
    pub groups: Vec<SongListTagGroup>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Board {
    pub id: String,
    pub name: String,
    pub source: Source,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricWord {
    pub offset_ms: u64,
    pub duration_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricLine {
    pub time_ms: u64,
    pub text: String,
    #[serde(default)]
    pub words: Vec<LyricWord>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LyricInfo {
    pub lyric: String,
    pub tlyric: Option<String>,
    pub rlyric: Option<String>,
    pub lxlyric: Option<String>,
}

/// A bounded page; `has_more` comes from source rows, before invalid songs are filtered.
#[derive(Debug, Default)]
pub struct MusicPage {
    pub songs: Vec<MusicInfo>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PlayMode {
    #[default]
    ListLoop,
    Random,
    SingleLoop,
    List,
    None,
}

impl PlayMode {
    pub fn next(self) -> Self {
        match self {
            Self::ListLoop => Self::Random,
            Self::Random => Self::SingleLoop,
            Self::SingleLoop => Self::List,
            Self::List => Self::None,
            Self::None => Self::ListLoop,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ListLoop => "列表循环",
            Self::Random => "随机播放",
            Self::SingleLoop => "单曲循环",
            Self::List => "顺序播放",
            Self::None => "禁用",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::ListLoop => "media-playlist-repeat-symbolic",
            Self::Random => "media-playlist-shuffle-symbolic",
            Self::SingleLoop => "media-playlist-repeat-song-symbolic",
            Self::List => "view-list-symbolic",
            Self::None => "media-playback-stop-symbolic",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Search,
    SongList,
    SongListDetail,
    Leaderboard,
    List,
    Download,
    Setting,
    PlayDetail,
    Radio,
}

impl Page {
    pub fn name(self) -> &'static str {
        match self {
            Self::Search => "Search",
            Self::SongList | Self::SongListDetail => "SongList",
            Self::Leaderboard => "Leaderboard",
            Self::List => "List",
            Self::Download => "Download",
            Self::Setting => "Setting",
            Self::PlayDetail => "PlayDetail",
            Self::Radio => "Radio",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DownloadStatus {
    #[default]
    Waiting,
    Run,
    Pause,
    Error,
    Completed,
}

impl DownloadStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "Waiting",
            Self::Run => "Run",
            Self::Pause => "Pause",
            Self::Error => "Error",
            Self::Completed => "Completed",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "Waiting" => Some(Self::Waiting),
            "Run" => Some(Self::Run),
            "Pause" => Some(Self::Pause),
            "Error" => Some(Self::Error),
            "Completed" => Some(Self::Completed),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Waiting => "等待中",
            Self::Run => "下载中",
            Self::Pause => "已暂停",
            Self::Error => "出错",
            Self::Completed => "已完成",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadTask {
    pub id: String,
    pub music: MusicInfo,
    pub status: DownloadStatus,
    pub status_text: String,
    pub downloaded: u64,
    pub total: u64,
    pub quality: Quality,
    pub save_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchResult {
    pub list: Vec<MusicInfo>,
    pub total: u32,
    pub page: u32,
    pub limit: u32,
    pub source: Source,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchType {
    Music,
    SongList,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserApiInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub author: String,
    pub homepage: String,
    pub version: String,
    pub endpoint: String,
    pub enabled: bool,
    #[serde(default)]
    pub allow_show_update_alert: bool,
    #[serde(default)]
    pub sources: Vec<String>,
    /// Set for desktop-style `.js` sources: file holding the script.
    #[serde(default)]
    pub script_path: Option<String>,
}

impl UserApiInfo {
    pub fn is_js(&self) -> bool {
        self.script_path.as_deref().is_some_and(|p| !p.is_empty())
    }

    pub fn kind_label(&self) -> &'static str {
        if self.is_js() {
            "JS 脚本"
        } else {
            "HTTP"
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingTab {
    Basic,
    Source,
    Play,
    PlayDetail,
    DesktopLyric,
    Search,
    List,
    Download,
    Sync,
    OpenApi,
    HotKey,
    SoundEffect,
    Network,
    Odc,
    Backup,
    Other,
    Update,
    About,
}

impl SettingTab {
    pub fn all() -> &'static [(SettingTab, &'static str)] {
        &[
            (Self::Basic, "基本设置"),
            (Self::Source, "音源设置"),
            (Self::Play, "播放设置"),
            (Self::PlayDetail, "播放详情页"),
            (Self::DesktopLyric, "桌面歌词"),
            (Self::Search, "搜索设置"),
            (Self::List, "列表设置"),
            (Self::Download, "下载设置"),
            (Self::Sync, "数据同步"),
            (Self::OpenApi, "开放 API"),
            (Self::HotKey, "快捷键"),
            (Self::SoundEffect, "音效"),
            (Self::Network, "网络"),
            (Self::Odc, "强迫症设置"),
            (Self::Backup, "备份与恢复"),
            (Self::Other, "其他"),
            (Self::Update, "软件更新"),
            (Self::About, "关于"),
        ]
    }
}

pub fn format_interval(ms: u64) -> String {
    let total = ms / 1000;
    format!("{:02}:{:02}", total / 60, total % 60)
}

pub fn parse_interval(s: &str) -> u64 {
    let mut parts = s.split(':');
    let parsed = (|| {
        let first = parts.next()?.trim().parse::<u64>().ok()?;
        let second = parts.next()?.trim().parse::<u64>().ok()?;
        let seconds = if let Some(third) = parts.next() {
            let third = third.trim().parse::<u64>().ok()?;
            if second >= 60 || third >= 60 || parts.next().is_some() {
                return None;
            }
            first
                .checked_mul(3600)?
                .checked_add(second.checked_mul(60)?)?
                .checked_add(third)?
        } else {
            if second >= 60 {
                return None;
            }
            first.checked_mul(60)?.checked_add(second)?
        };
        seconds.checked_mul(1000)
    })();
    parsed.unwrap_or(0)
}

pub fn now_ms() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::parse_interval;

    #[test]
    fn interval_rejects_invalid_and_overflowing_values() {
        assert_eq!(parse_interval("03:42"), 222_000);
        assert_eq!(parse_interval("1:02:03"), 3_723_000);
        for invalid in [
            "abc:12",
            "1:60",
            "1:99:00",
            "18446744073709551615:59",
            "1:2:3:4",
        ] {
            assert_eq!(parse_interval(invalid), 0, "{invalid}");
        }
    }
}
