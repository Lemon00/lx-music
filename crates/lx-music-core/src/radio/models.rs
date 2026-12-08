//! Domain models for internet radio stations, sync progress, and stream resolution.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum RadioCategory {
    Recommended,
    Comprehensive,
    #[default]
    Domestic,
    Foreign,
    Genres,
    Recent,
    Favorites,
}

impl RadioCategory {
    pub const ALL: [Self; 7] = [
        Self::Recommended,
        Self::Comprehensive,
        Self::Domestic,
        Self::Foreign,
        Self::Genres,
        Self::Recent,
        Self::Favorites,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Recommended => "recommended",
            Self::Comprehensive => "comprehensive",
            Self::Domestic => "domestic",
            Self::Foreign => "foreign",
            Self::Genres => "genres",
            Self::Recent => "recent",
            Self::Favorites => "favorites",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Recommended => "推荐电台",
            Self::Comprehensive => "精选综合",
            Self::Domestic => "国内电台",
            Self::Foreign => "国外电台",
            Self::Genres => "流派电台",
            Self::Recent => "最近播放",
            Self::Favorites => "我的收藏",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Recommended => "推荐",
            Self::Comprehensive => "综合",
            Self::Domestic => "国内",
            Self::Foreign => "国外",
            Self::Genres => "流派",
            Self::Recent => "最近",
            Self::Favorites => "收藏",
        }
    }

    pub fn has_groups(self) -> bool {
        matches!(
            self,
            Self::Comprehensive | Self::Domestic | Self::Foreign | Self::Genres
        )
    }

    pub fn is_catalog(self) -> bool {
        !matches!(self, Self::Recent | Self::Favorites)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RadioCatalogEntry {
    pub category: RadioCategory,
    pub group: String,
    #[serde(default)]
    pub position: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct RadioStation {
    pub uuid: String,
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub url_resolved: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alternate_urls: Vec<String>,
    #[serde(default)]
    pub country: String,
    #[serde(default)]
    pub country_code: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub province: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub codec: String,
    #[serde(default)]
    pub bitrate: u32,
    #[serde(default)]
    pub favicon: String,
    #[serde(default)]
    pub tags: String,
    #[serde(default)]
    pub click_count: u64,
    #[serde(default)]
    pub is_domestic: bool,
    #[serde(default)]
    pub is_custom: bool,
}

impl RadioStation {
    pub fn primary_url(&self) -> &str {
        if !self.url_resolved.trim().is_empty() {
            self.url_resolved.trim()
        } else {
            self.url.trim()
        }
    }

    pub fn location_label(&self) -> &str {
        if self.is_domestic && !self.province.is_empty() {
            &self.province
        } else if !self.country.is_empty() {
            &self.country
        } else if !self.state.is_empty() {
            &self.state
        } else {
            "未知地区"
        }
    }

    pub fn stream_badge(&self) -> String {
        let codec = self.codec.trim().to_ascii_uppercase();
        match (codec.is_empty(), self.bitrate > 0) {
            (false, true) => format!("{codec} {}k", self.bitrate),
            (false, false) => codec,
            (true, true) => format!("{}k", self.bitrate),
            (true, false) => "LIVE".into(),
        }
    }

    pub fn subtitle(&self) -> String {
        let loc = self.location_label();
        let badge = self.stream_badge();
        if badge == "LIVE" && loc == "未知地区" {
            "网络电台".into()
        } else if badge == "LIVE" {
            loc.to_string()
        } else {
            format!("{loc} · {badge}")
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RadioGroupSummary {
    pub name: String,
    pub count: usize,
}

#[derive(Debug, Clone, Default)]
pub struct RadioPage {
    pub stations: Vec<RadioStation>,
    pub has_more: bool,
    pub total: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncKind {
    Full,
    Domestic,
    Reclassify,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncProgress {
    pub active: bool,
    pub phase: String,
    pub current: usize,
    pub total: usize,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub unique: usize,
    pub domestic: usize,
    pub foreign: usize,
    pub genres: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    Progressive,
    Hls,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedStream {
    pub url: String,
    pub kind: StreamKind,
}

#[derive(Debug, Clone, Default)]
pub struct CustomStationInput {
    pub name: String,
    pub url: String,
    pub country: String,
    pub tags: String,
    pub favicon: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RadioEvent {
    LibraryUpdated,
    FavoritesChanged,
    RecentChanged,
    SyncProgress,
}
