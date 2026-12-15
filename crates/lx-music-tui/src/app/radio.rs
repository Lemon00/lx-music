use super::{App, AsyncMsg, InputMode};
use crossterm::event::{KeyCode, KeyEvent};
use lx_music_core::{
    core::worker,
    radio::models::{
        CustomStationInput, RadioCategory, RadioGroupSummary, RadioPage, RadioStation, SyncKind,
    },
};
use std::sync::atomic::Ordering;

pub(super) const RADIO_PAGE_LIMIT: u32 = 50;

pub struct RadioState {
    pub cat_idx: usize,
    pub groups: Vec<RadioGroupSummary>,
    pub group_idx: usize,
    pub stations: Vec<RadioStation>,
    pub station_idx: usize,
    pub focus_right: bool,
    pub query: String,
    pub group_filter: String,
    pub online: bool,
    pub page: u32,
    requested_page: u32,
    pub has_more: bool,
    pub total: usize,
    pub loading: bool,
    pub syncing: bool,
    pub last_revision: u64,
    pub add_name: String,
}

impl Default for RadioState {
    fn default() -> Self {
        Self {
            cat_idx: RadioCategory::ALL
                .iter()
                .position(|category| *category == RadioCategory::default())
                .unwrap_or(0),
            groups: Vec::new(),
            group_idx: 0,
            stations: Vec::new(),
            station_idx: 0,
            focus_right: true,
            query: String::new(),
            group_filter: String::new(),
            online: false,
            page: 1,
            requested_page: 1,
            has_more: false,
            total: 0,
            loading: false,
            syncing: false,
            last_revision: 0,
            add_name: String::new(),
        }
    }
}

impl RadioState {
    pub fn category(&self) -> RadioCategory {
        RadioCategory::ALL[self.cat_idx.min(RadioCategory::ALL.len() - 1)]
    }

    pub fn active_group(&self) -> String {
        self.groups
            .get(self.group_idx)
            .map(|g| g.name.clone())
            .unwrap_or_default()
    }
}

impl App {
    pub fn refresh_radio(&mut self) {
        self.load_radio_page(self.radio.page, false);
    }

    fn load_radio_page(&mut self, page: u32, paging: bool) {
        let gen = self
            .radio_gen
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        let cat = self.radio.category();
        let online = self.radio.online;
        let query = self.radio.query.clone();
        let group_filter = self.radio.group_filter.clone();
        let preferred_group = self.radio.active_group();
        let page = page.max(1);
        self.radio.requested_page = page;
        if !paging {
            self.radio.stations.clear();
            self.radio.total = 0;
            self.radio.has_more = false;
        }
        self.radio.loading = true;
        self.radio.syncing = self.state.radio.sync_progress().active;
        self.radio.last_revision = self.state.radio.revision();

        let state = self.state.clone();
        let tx = self.async_tx.clone();
        let gen_arc = self.radio_gen.clone();
        if !worker::spawn_urgent(move || {
            let cancelled = || gen_arc.load(Ordering::Relaxed) != gen;
            if cancelled() {
                return;
            }
            if online {
                let res = if query.trim().is_empty() {
                    Ok(RadioPage::default())
                } else {
                    state
                        .radio
                        .search(&query, true, page, RADIO_PAGE_LIMIT, &cancelled)
                        .map_err(|error| error.to_string())
                };
                let _ = tx.send(AsyncMsg::RadioLoaded {
                    gen,
                    cat,
                    group: String::new(),
                    online: true,
                    groups: Vec::new(),
                    result: res,
                });
                return;
            }

            let groups = if cat.has_groups() {
                match state.radio.group_summaries(cat, &group_filter) {
                    Ok(groups) => groups,
                    Err(error) => {
                        let _ = tx.send(AsyncMsg::RadioLoaded {
                            gen,
                            cat,
                            group: preferred_group,
                            online: false,
                            groups: Vec::new(),
                            result: Err(error.to_string()),
                        });
                        return;
                    }
                }
            } else {
                Vec::new()
            };
            let active_group = if !cat.has_groups() {
                String::new()
            } else if groups.iter().any(|g| g.name == preferred_group) {
                preferred_group
            } else {
                groups
                    .iter()
                    .find(|group| group.count > 0)
                    .or_else(|| groups.first())
                    .map(|group| group.name.clone())
                    .unwrap_or_default()
            };
            let result = if cat.has_groups() && active_group.is_empty() {
                Ok(RadioPage::default())
            } else {
                state
                    .radio
                    .stations_in_group(cat, &active_group, &query, page, RADIO_PAGE_LIMIT)
                    .map_err(|e| e.to_string())
            };
            if !cancelled() {
                let _ = tx.send(AsyncMsg::RadioLoaded {
                    gen,
                    cat,
                    group: active_group,
                    online: false,
                    groups,
                    result,
                });
            }
        }) {
            self.radio.loading = false;
            self.show_toast("后台任务繁忙，请稍后重试");
        }
    }

    pub fn on_radio_loaded(
        &mut self,
        gen: u64,
        cat: RadioCategory,
        group: String,
        online: bool,
        groups: Vec<RadioGroupSummary>,
        result: Result<RadioPage, String>,
    ) {
        if gen != self.radio_gen.load(Ordering::Relaxed)
            || cat != self.radio.category()
            || online != self.radio.online
        {
            return;
        }
        self.radio.loading = false;
        self.radio.syncing = self.state.radio.sync_progress().active;
        let page = match result {
            Ok(page) => page,
            Err(err) => {
                self.show_toast(format!("加载电台失败: {err}"));
                return;
            }
        };
        if cat == self.radio.category() && !online {
            self.radio.groups = groups;
            self.radio.group_idx = self
                .radio
                .groups
                .iter()
                .position(|g| g.name == group)
                .unwrap_or(0);
            if !cat.has_groups() {
                self.radio.focus_right = true;
            }
        }
        if self.radio.page != self.radio.requested_page {
            self.radio.page = self.radio.requested_page;
            self.radio.station_idx = 0;
        }
        self.radio.total = page.total;
        self.radio.has_more = page.has_more;
        self.radio.stations = page.stations;
        self.radio.station_idx = self
            .radio
            .station_idx
            .min(self.radio.stations.len().saturating_sub(1));
    }

    pub fn handle_radio_key(&mut self, key: KeyEvent) {
        let cat = self.radio.category();
        let has_rail = cat.has_groups() && !self.radio.online;
        match key.code {
            KeyCode::Esc if !self.radio.query.is_empty() => {
                self.radio.query.clear();
                self.radio.page = 1;
                self.radio.station_idx = 0;
                self.refresh_radio();
            }
            KeyCode::Tab | KeyCode::Char('h') if has_rail && !self.radio.groups.is_empty() => {
                self.radio.focus_right = !self.radio.focus_right;
            }
            KeyCode::Char('l')
                if has_rail && !self.radio.focus_right && !self.radio.groups.is_empty() =>
            {
                self.radio.focus_right = true;
            }
            KeyCode::Char('c') => {
                self.radio.cat_idx = (self.radio.cat_idx + 1) % RadioCategory::ALL.len();
                self.radio.online = false;
                self.radio.page = 1;
                self.radio.group_idx = 0;
                self.radio.groups.clear();
                self.radio.group_filter.clear();
                self.radio.station_idx = 0;
                self.refresh_radio();
            }
            KeyCode::Char('o') => {
                self.radio.online = !self.radio.online;
                self.radio.page = 1;
                self.radio.station_idx = 0;
                if self.radio.online && self.radio.query.trim().is_empty() {
                    self.input_buf.clear();
                    self.input_mode = InputMode::RadioSearch;
                }
                self.refresh_radio();
            }
            KeyCode::Char('s') => self.start_radio_sync(SyncKind::Full),
            KeyCode::Char('S') => self.start_radio_sync(SyncKind::Domestic),
            KeyCode::Char('R') => self.start_radio_sync(SyncKind::Reclassify),
            KeyCode::Char('a') => {
                self.input_buf.clear();
                self.radio.add_name.clear();
                self.input_mode = InputMode::RadioAddName;
            }
            KeyCode::Char(']') | KeyCode::PageDown
                if !self.radio.loading && self.radio.has_more =>
            {
                self.load_radio_page(self.radio.page.saturating_add(1), true);
            }
            KeyCode::Char('[') | KeyCode::PageUp if !self.radio.loading && self.radio.page > 1 => {
                self.load_radio_page(self.radio.page - 1, true);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if !has_rail || self.radio.focus_right {
                    let len = self.radio.stations.len();
                    if len > 0 {
                        self.radio.station_idx = (self.radio.station_idx + 1) % len;
                    }
                } else {
                    let len = self.radio.groups.len();
                    if len > 0 {
                        self.radio.group_idx = (self.radio.group_idx + 1) % len;
                        self.radio.page = 1;
                        self.radio.station_idx = 0;
                        self.refresh_radio();
                    }
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if !has_rail || self.radio.focus_right {
                    let len = self.radio.stations.len();
                    if len > 0 {
                        self.radio.station_idx = (self.radio.station_idx + len - 1) % len;
                    }
                } else {
                    let len = self.radio.groups.len();
                    if len > 0 {
                        self.radio.group_idx = (self.radio.group_idx + len - 1) % len;
                        self.radio.page = 1;
                        self.radio.station_idx = 0;
                        self.refresh_radio();
                    }
                }
            }
            KeyCode::Enter => {
                if !has_rail || self.radio.focus_right {
                    if !self.radio.stations.is_empty() {
                        self.state
                            .player
                            .play_radio_index(self.radio.stations.clone(), self.radio.station_idx);
                    }
                } else {
                    self.radio.focus_right = true;
                }
            }
            KeyCode::Char('f') => {
                if let Some(station) = self.radio.stations.get(self.radio.station_idx).cloned() {
                    match self.state.radio.toggle_favorite(&station) {
                        Ok(true) => self.show_toast(format!("♥ 已收藏电台: {}", station.name)),
                        Ok(false) => {
                            self.show_toast(format!("♡ 已取消收藏: {}", station.name));
                            if self.radio.category() == RadioCategory::Favorites {
                                self.refresh_radio();
                            }
                        }
                        Err(e) => self.show_toast(format!("收藏失败: {e}")),
                    }
                }
            }
            KeyCode::Char('x') | KeyCode::Delete => {
                if let Some(station) = self.radio.stations.get(self.radio.station_idx).cloned() {
                    if station.is_custom {
                        match self.state.radio.remove_custom_station(&station.uuid) {
                            Ok(()) => {
                                self.show_toast(format!("已删除自定义电台: {}", station.name));
                                self.refresh_radio();
                            }
                            Err(e) => self.show_toast(format!("删除失败: {e}")),
                        }
                    }
                }
            }
            _ => {}
        }
    }

    pub fn submit_custom_radio(&mut self, url: String) {
        let input = CustomStationInput {
            name: self.radio.add_name.clone(),
            url,
            country: "China".into(),
            tags: String::new(),
            favicon: String::new(),
        };
        match self.state.radio.add_custom_station(&input) {
            Ok(station) => {
                self.show_toast(format!("已添加自定义电台: {}", station.name));
                self.refresh_radio();
            }
            Err(err) => self.show_toast(format!("添加失败: {err}")),
        }
    }

    fn start_radio_sync(&mut self, kind: SyncKind) {
        let tx = self.async_tx.clone();
        let started = self.state.radio.start_sync(kind, move |res| {
            let _ = tx.send(AsyncMsg::RadioSyncDone(res.map_err(|e| e.to_string())));
        });
        if started {
            self.radio.syncing = true;
            self.show_toast(match kind {
                SyncKind::Full => "开始全量同步电台资料库…",
                SyncKind::Domestic => "开始更新国内电台…",
                SyncKind::Reclassify => "开始离线重建电台目录…",
            });
        } else {
            self.show_toast("已有电台同步任务正在运行");
        }
    }
}
