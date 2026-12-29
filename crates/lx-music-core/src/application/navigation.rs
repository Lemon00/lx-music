//! Presentation/navigation state. Playback, sources and external services never depend on it.
use crate::core::{
    models::{OnlineSongList, Page, SettingTab},
    settings::Settings,
};
use crate::radio::models::RadioCategory;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64};

pub struct NavigationState {
    pub page: Mutex<Page>,
    pub last_non_detail_page: Mutex<Page>,
    pub setting_tab: Mutex<SettingTab>,
    pub current_list_id: Mutex<String>,
    pub search_source: Mutex<String>,
    pub search_type: Mutex<String>,
    pub search_text: Mutex<String>,
    /// Bumped when the user explicitly requests a search (toolbar, Enter, hot word).
    pub search_nonce: AtomicU64,
    /// 1-based page of the current search (server side paging, 30 results each).
    pub search_page: AtomicU32,
    pub songlist_source: Mutex<String>,
    pub songlist_sort: Mutex<String>,
    /// Empty = desktop「默认」; otherwise platform tag id / NetEase cat name.
    pub songlist_tag_id: Mutex<String>,
    pub selected_songlist: Mutex<Option<OnlineSongList>>,
    pub songlist_page: AtomicU32,
    /// Where 「返回」from songlist detail should go (`Search` or `SongList`).
    pub songlist_return_page: Mutex<Page>,
    pub board_source: Mutex<String>,
    pub selected_board_id: Mutex<String>,
    pub download_tab: Mutex<String>,
    pub radio_category: Mutex<RadioCategory>,
    pub radio_group: Mutex<String>,
    pub radio_query: Mutex<String>,
    pub radio_online: AtomicBool,
    pub radio_all_local: AtomicBool,
    pub radio_page: AtomicU32,
}

impl NavigationState {
    pub fn new(settings: &Settings) -> Self {
        Self {
            page: Mutex::new(Page::SongList),
            last_non_detail_page: Mutex::new(Page::SongList),
            setting_tab: Mutex::new(SettingTab::Basic),
            current_list_id: Mutex::new(settings.last_list_id.clone()),
            search_source: Mutex::new(settings.last_search_source.clone()),
            search_type: Mutex::new(settings.last_search_type.clone()),
            search_text: Mutex::new(String::new()),
            search_nonce: AtomicU64::new(0),
            search_page: AtomicU32::new(1),
            songlist_source: Mutex::new(settings.last_songlist_source.clone()),
            songlist_sort: Mutex::new(settings.last_songlist_sort.clone()),
            songlist_tag_id: Mutex::new(String::new()),
            selected_songlist: Mutex::new(None),
            songlist_page: AtomicU32::new(1),
            songlist_return_page: Mutex::new(Page::SongList),
            board_source: Mutex::new(settings.last_leaderboard_source.clone()),
            selected_board_id: Mutex::new(settings.last_leaderboard_id.clone()),
            download_tab: Mutex::new("all".into()),
            radio_category: Mutex::new(RadioCategory::Domestic),
            radio_group: Mutex::new(String::new()),
            radio_query: Mutex::new(String::new()),
            radio_online: AtomicBool::new(false),
            radio_all_local: AtomicBool::new(false),
            radio_page: AtomicU32::new(1),
        }
    }
}
