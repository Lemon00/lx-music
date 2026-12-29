//! Lazy-loaded binary radio library, discovery, and cancellable sync jobs.

use super::api::RadioBrowserClient;
use super::models::{
    CustomStationInput, RadioCatalogEntry, RadioCategory, RadioEvent, RadioGroupSummary, RadioPage,
    RadioStation, ResolvedStream, SyncKind, SyncProgress, SyncReport,
};
use super::playlist::station_routes;
use super::store::RadioStore;
use crate::core::events::{EventBus, Subscription};
use crate::core::runtime_settings::RuntimeSettings;
use once_cell::sync::OnceCell;
use parking_lot::Mutex;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

const SYNC_PAGE_SIZE: usize = 1000;
const MAX_SYNC_PAGES: usize = 120;

pub struct RadioService {
    db_path: PathBuf,
    db: OnceCell<Arc<RadioStore>>,
    api: Arc<RadioBrowserClient>,
    events: EventBus<RadioEvent>,
    sync_state: Mutex<SyncProgress>,
    sync_gen: AtomicU64,
    sync_cancel: Arc<AtomicBool>,
    revision: AtomicU64,
    recent_epoch: AtomicU64,
}

impl RadioService {
    pub fn new(db_path: PathBuf, settings: Arc<RuntimeSettings>) -> Self {
        Self {
            db_path,
            db: OnceCell::new(),
            api: Arc::new(RadioBrowserClient::new(settings)),
            events: EventBus::default(),
            sync_state: Mutex::new(SyncProgress::default()),
            sync_gen: AtomicU64::new(0),
            sync_cancel: Arc::new(AtomicBool::new(false)),
            revision: AtomicU64::new(1),
            recent_epoch: AtomicU64::new(0),
        }
    }

    /// Monotonically incremented whenever persisted radio library, favorites,
    /// or recent items change (not incremented on sync progress ticks).
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    fn emit_data_change(&self, event: RadioEvent) {
        self.revision.fetch_add(1, Ordering::Relaxed);
        self.events.emit(event);
    }

    pub fn store(&self) -> anyhow::Result<&Arc<RadioStore>> {
        self.db
            .get_or_try_init(|| RadioStore::open(&self.db_path).map(Arc::new))
    }

    pub(crate) fn notify_user_restored(&self) {
        self.emit_data_change(RadioEvent::FavoritesChanged);
    }

    pub fn restore_user_backup(&self, bytes: &[u8]) -> anyhow::Result<()> {
        {
            let mut user = self.store()?.lock_user_backup();
            user.restore(bytes)?;
            self.invalidate_pending_recent();
        }
        self.notify_user_restored();
        Ok(())
    }

    pub fn api(&self) -> &Arc<RadioBrowserClient> {
        &self.api
    }

    pub fn subscribe(
        &self,
        callback: impl Fn(RadioEvent) + Send + Sync + 'static,
    ) -> Subscription<RadioEvent> {
        self.events.subscribe(callback)
    }

    pub fn sync_progress(&self) -> SyncProgress {
        self.sync_state.lock().clone()
    }

    pub fn cancel_sync(&self) {
        self.sync_cancel.store(true, Ordering::Release);
    }

    pub fn resolve_candidates(&self, station: &RadioStation) -> Vec<ResolvedStream> {
        // Browsing carries only summaries. Resolve the stable ID on the playback worker.
        let hydrated = if station.primary_url().is_empty() {
            self.store()
                .and_then(|store| store.station(&station.uuid))
                .ok()
                .flatten()
        } else {
            None
        };
        let station = hydrated.as_ref().unwrap_or(station);
        station_routes(station)
    }

    pub fn counts(&self) -> anyhow::Result<(usize, usize, usize)> {
        self.store()?.counts()
    }

    pub fn group_summaries(
        &self,
        cat: RadioCategory,
        filter: &str,
    ) -> anyhow::Result<Vec<RadioGroupSummary>> {
        self.store()?.group_summaries(cat, filter)
    }

    pub fn stations_in_group(
        &self,
        cat: RadioCategory,
        group: &str,
        query: &str,
        page: u32,
        limit: u32,
    ) -> anyhow::Result<RadioPage> {
        self.store()?
            .stations_in_group(cat, group, query, page, limit)
    }

    pub fn search(
        &self,
        query: &str,
        online: bool,
        page: u32,
        limit: u32,
        cancelled: &dyn Fn() -> bool,
    ) -> anyhow::Result<RadioPage> {
        if online {
            let page = self.api.search_stations(query, page, limit, cancelled)?;
            // Warm the hearts on the worker. Unavailable local storage must
            // not discard an online result; actual edits still propagate errors.
            if !page.stations.is_empty() && !cancelled() {
                let _ = self.store();
            }
            anyhow::ensure!(!cancelled(), "已取消搜索");
            Ok(page)
        } else {
            self.store()?.search_local(query, page, limit)
        }
    }

    pub fn set_catalog_entries(
        &self,
        uuid: &str,
        entries: &[RadioCatalogEntry],
    ) -> anyhow::Result<()> {
        self.store()?.set_catalog_entries(uuid, entries)?;
        self.emit_data_change(RadioEvent::LibraryUpdated);
        Ok(())
    }

    pub fn palette_search(&self, query: &str, limit: usize) -> anyhow::Result<Vec<RadioStation>> {
        // Avoid lazily opening the radio catalog when user hasn't opened radio yet unless
        // the file already exists on disk.
        if self.db.get().is_none()
            && !self.db_path.is_file()
            && !self
                .db_path
                .with_file_name("radio")
                .join("CURRENT")
                .is_file()
        {
            return Ok(Vec::new());
        }
        self.store()?.palette_search(query, limit)
    }

    pub fn is_favorite(&self, uuid: &str) -> bool {
        // Painting a row must neither open a cold catalog nor wait for sync.
        self.db.get().is_some_and(|store| store.is_favorite(uuid))
    }

    /// Returns whether the station was newly added. Never toggles an existing favorite.
    pub fn add_favorite(&self, station: &RadioStation) -> anyhow::Result<bool> {
        let added = self.store()?.add_favorite(station)?;
        if added {
            self.emit_data_change(RadioEvent::FavoritesChanged);
        }
        Ok(added)
    }

    pub fn toggle_favorite(&self, station: &RadioStation) -> anyhow::Result<bool> {
        let fav = self.store()?.toggle_favorite(station)?;
        self.emit_data_change(RadioEvent::FavoritesChanged);
        Ok(fav)
    }

    // Called while the user store is locked, before a restored library is published.
    pub(crate) fn invalidate_pending_recent(&self) {
        self.recent_epoch.fetch_add(1, Ordering::Release);
    }

    pub(crate) fn recent_job(
        self: &Arc<Self>,
        station: RadioStation,
    ) -> impl FnOnce() + Send + 'static {
        let epoch = self.recent_epoch.load(Ordering::Acquire);
        let radio = self.clone();
        move || {
            let result = radio.store().and_then(|store| {
                store.record_recent_if(&station, || {
                    radio.recent_epoch.load(Ordering::Acquire) == epoch
                })
            });
            match result {
                Ok(true) => radio.emit_data_change(RadioEvent::RecentChanged),
                Ok(false) => (),
                Err(error) => eprintln!("保存电台播放记录失败: {error}"),
            }
        }
    }

    pub fn clear_recent(&self) -> anyhow::Result<()> {
        self.store()?
            .clear_recent_with(|| self.invalidate_pending_recent())?;
        self.emit_data_change(RadioEvent::RecentChanged);
        Ok(())
    }

    pub fn add_custom_station(&self, input: &CustomStationInput) -> anyhow::Result<RadioStation> {
        let station = self.store()?.add_custom_station(input)?;
        self.emit_data_change(RadioEvent::LibraryUpdated);
        self.events.emit(RadioEvent::FavoritesChanged);
        Ok(station)
    }

    pub fn remove_custom_station(&self, uuid: &str) -> anyhow::Result<()> {
        self.store()?.remove_custom_station(uuid)?;
        self.emit_data_change(RadioEvent::LibraryUpdated);
        self.events.emit(RadioEvent::FavoritesChanged);
        Ok(())
    }

    fn set_sync_progress(&self, progress: SyncProgress) {
        *self.sync_state.lock() = progress;
        self.events.emit(RadioEvent::SyncProgress);
    }

    pub fn start_sync(
        self: &Arc<Self>,
        kind: SyncKind,
        on_done: impl FnOnce(anyhow::Result<SyncReport>) + Send + 'static,
    ) -> bool {
        {
            let mut guard = self.sync_state.lock();
            if guard.active {
                return false;
            }
            self.sync_cancel.store(false, Ordering::Release);
            *guard = SyncProgress {
                active: true,
                phase: "准备".into(),
                current: 0,
                total: 0,
                message: match kind {
                    SyncKind::Full => "正在准备全量同步全球电台…".into(),
                    SyncKind::Domestic => "正在更新国内电台…".into(),
                    SyncKind::Reclassify => "正在离线重建省份与流派索引…".into(),
                },
            };
        }
        let gen = self.sync_gen.fetch_add(1, Ordering::Relaxed) + 1;
        self.events.emit(RadioEvent::SyncProgress);
        let service = Arc::clone(self);
        if !crate::core::worker::spawn_work(move || {
            let result = service.run_sync(kind, gen);
            let finish_msg = match &result {
                Ok(report) => format!(
                    "同步完成：共 {} 台（国内 {} / 国外 {} / 流派 {}）",
                    report.unique, report.domestic, report.foreign, report.genres
                ),
                Err(err) => format!("同步未完成：{err}"),
            };
            service.set_sync_progress(SyncProgress {
                active: false,
                phase: if result.is_ok() {
                    "完成"
                } else {
                    "已停止"
                }
                .into(),
                current: result.as_ref().map(|r| r.unique).unwrap_or(0),
                total: result.as_ref().map(|r| r.unique).unwrap_or(0),
                message: finish_msg,
            });
            if result.is_ok() {
                service.emit_data_change(RadioEvent::LibraryUpdated);
            }
            on_done(result);
        }) {
            self.set_sync_progress(SyncProgress {
                active: false,
                phase: "繁忙".into(),
                message: "后台任务繁忙，请重试".into(),
                ..SyncProgress::default()
            });
            return false;
        }
        true
    }

    fn run_sync(&self, kind: SyncKind, gen: u64) -> anyhow::Result<SyncReport> {
        let cancel_flag = self.sync_cancel.clone();
        let is_cancelled =
            || cancel_flag.load(Ordering::Acquire) || self.sync_gen.load(Ordering::Relaxed) != gen;

        anyhow::ensure!(!is_cancelled(), "已取消同步");
        match kind {
            SyncKind::Reclassify => {
                let db = self.store()?;
                db.reclassify_cancellable(&is_cancelled)
            }
            SyncKind::Domestic => {
                let mut seen = HashSet::new();
                let mut stations = self.store()?.begin_sync()?;
                self.paginate_into("国内", Some("CN"), &mut seen, &mut stations, &is_cancelled)?;
                if is_cancelled() {
                    anyhow::bail!("已取消同步");
                }
                anyhow::ensure!(!stations.is_empty(), "未拉取到国内电台，保留现有数据");
                self.set_sync_progress(SyncProgress {
                    active: true,
                    phase: "写入".into(),
                    current: stations.len(),
                    total: stations.len(),
                    message: format!("正在写入 {} 个国内电台到电台目录…", stations.len()),
                });
                let now = now_secs();
                return self
                    .store()?
                    .finish_sync(&mut stations, now, true, &is_cancelled);
            }
            SyncKind::Full => {
                let mut seen = HashSet::new();
                let mut stations = self.store()?.begin_sync()?;
                // Fetch CN first so domestic stations are never truncated by global paging.
                self.paginate_into("国内", Some("CN"), &mut seen, &mut stations, &is_cancelled)?;
                self.paginate_into("全球", None, &mut seen, &mut stations, &is_cancelled)?;
                if is_cancelled() {
                    anyhow::bail!("已取消同步");
                }
                anyhow::ensure!(!stations.is_empty(), "未拉取到任何电台，保留现有数据");
                self.set_sync_progress(SyncProgress {
                    active: true,
                    phase: "写入".into(),
                    current: stations.len(),
                    total: stations.len(),
                    message: format!("正在分类并写入 {} 个电台到电台目录…", stations.len()),
                });
                let now = now_secs();
                return self
                    .store()?
                    .finish_sync(&mut stations, now, false, &is_cancelled);
            }
        }
    }

    fn paginate_into(
        &self,
        label: &str,
        country_code: Option<&str>,
        seen: &mut HashSet<String>,
        out: &mut super::staging::Staging,
        cancelled: &dyn Fn() -> bool,
    ) -> anyhow::Result<()> {
        let mut offset = 0usize;
        let mut has_eligible = false;
        for pages in 1..=MAX_SYNC_PAGES {
            let fetch = || {
                self.api
                    .fetch_page_raw(country_code, offset, SYNC_PAGE_SIZE, cancelled)
            };
            let mut batch = fetch()?;
            if batch.is_empty() {
                // Retry a transient empty response without skipping its offset.
                batch = fetch()?;
            }
            // `fetch_page_raw` deliberately preserves entries without a usable
            // URL so this count remains the API page size. Filtering before this
            // point makes offset advance by the filtered count and can rescan or
            // truncate the remote catalog.
            let raw_len = batch.len();
            for mut station in batch {
                if station_routes(&station).is_empty()
                    || super::import::excluded_region(&station.country_code)
                    || super::import::is_arabic(&station.language)
                    || super::import::is_arabic(&station.name)
                {
                    continue;
                }
                // A valid global response may overlap the domestic pass entirely.
                has_eligible = true;
                if country_code == Some("CN") && !station.is_domestic {
                    station.is_domestic = true;
                    station.province = super::classifier::resolve_domestic_province(
                        &station.state,
                        &station.name,
                        &station.tags,
                    )
                    .to_string();
                }
                if seen.insert(station.uuid.clone()) {
                    out.push(station)?;
                }
            }
            offset += raw_len;
            self.set_sync_progress(SyncProgress {
                active: true,
                phase: label.into(),
                current: out.len(),
                total: offset,
                message: format!("{label} 第 {pages} 页 · 已采集 {} 台", out.len()),
            });
            if raw_len < SYNC_PAGE_SIZE {
                anyhow::ensure!(
                    country_code.is_some() || has_eligible,
                    "未拉取到可用的全球电台，保留现有数据"
                );
                return Ok(());
            }
        }
        anyhow::bail!("{label}电台达到分页上限，无法确认目录完整，保留现有数据")
    }
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestDb;
    use std::time::Duration;
    use tiny_http::{Response, Server};

    const DOMESTIC: &str = r#"{"stationuuid":"cn","name":"CN","url":"http://127.0.0.1/cn"}"#;
    const LAST: &str = r#"{"stationuuid":"last","name":"Last","url":"http://127.0.0.1/last"}"#;

    fn full_sync(service: &RadioService, global: &[String]) -> anyhow::Result<SyncReport> {
        let server = Server::http("127.0.0.1:0").unwrap();
        service
            .api()
            .use_test_mirror(server.server_addr().to_ip().unwrap());
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while let Some(request) = server.recv_timeout(Duration::from_secs(10)).unwrap() {
                    let body = if request.url().contains("countrycode=CN") {
                        format!("[{DOMESTIC}]")
                    } else {
                        let url =
                            reqwest::Url::parse(&format!("http://localhost{}", request.url()))
                                .unwrap();
                        let (_, offset) =
                            url.query_pairs().find(|(key, _)| key == "offset").unwrap();
                        global
                            .get(offset.parse::<usize>().unwrap() / SYNC_PAGE_SIZE)
                            .cloned()
                            .unwrap_or_else(|| "[]".into())
                    };
                    request.respond(Response::from_string(body)).unwrap();
                }
            });
            let result = service.run_sync(SyncKind::Full, service.sync_gen.load(Ordering::Relaxed));
            server.unblock();
            result
        })
    }

    #[test]
    fn full_sync_reaches_tail_after_filtered_and_duplicate_full_pages() {
        let fixture = TestDb::new();
        let service = RadioService::new(
            fixture.dir.join("radio.db"),
            Arc::new(RuntimeSettings::new(Default::default())),
        );
        let page = |item| format!("[{}]", vec![item; SYNC_PAGE_SIZE].join(","));
        full_sync(
            &service,
            &[
                page(DOMESTIC),
                page("{}"),
                page(DOMESTIC),
                format!("[{LAST}]"),
            ],
        )
        .unwrap();
        assert!(service.store().unwrap().station("last").unwrap().is_some());
    }

    #[test]
    fn full_sync_rejects_empty_global_before_publishing_but_allows_overlap() {
        let fixture = TestDb::new();
        let path = fixture.dir.join("radio.db");
        let service = RadioService::new(
            path.clone(),
            Arc::new(RuntimeSettings::new(Default::default())),
        );
        full_sync(&service, &[format!("[{LAST}]")]).unwrap();
        let current = || std::fs::read(fixture.dir.join("radio/CURRENT")).unwrap();
        let before = current();
        for body in ["[]", "[{}]"] {
            assert!(full_sync(&service, &[body.into()]).is_err());
            assert_eq!(current(), before);
        }
        drop(service);
        let reopened = RadioService::new(path, Arc::new(RuntimeSettings::new(Default::default())));
        assert!(reopened.store().unwrap().station("last").unwrap().is_some());
        full_sync(&reopened, &[format!("[{DOMESTIC}]")]).unwrap();
    }

    #[test]
    fn online_search_hydrates_favorites_before_returning_a_cold_page() {
        let fixture = TestDb::new();
        let service = || {
            RadioService::new(
                fixture.dir.join("radio.db"),
                Arc::new(RuntimeSettings::new(Default::default())),
            )
        };
        let station = RadioStation {
            uuid: "last".into(),
            name: "Last".into(),
            url: "http://127.0.0.1/last".into(),
            ..Default::default()
        };
        assert!(service().add_favorite(&station).unwrap());
        let cold = service();
        let revision = cold.revision();
        assert!(!cold.add_favorite(&station).unwrap());
        assert!(cold.is_favorite(&station.uuid));
        assert_eq!(cold.revision(), revision);
        drop(cold);
        let radio = service();
        let server = Server::http("127.0.0.1:0").unwrap();
        radio
            .api()
            .use_test_mirror(server.server_addr().to_ip().unwrap());
        let peer = std::thread::spawn(move || {
            server
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .unwrap()
                .respond(Response::from_string(format!("[{LAST}]")))
                .unwrap();
        });
        let page = radio.search("Last", true, 1, 10, &|| false).unwrap();
        peer.join().unwrap();
        assert_eq!(page.stations[0].uuid, station.uuid);
        assert!(radio.is_favorite(&station.uuid));
    }

    #[test]
    fn online_results_survive_an_unavailable_local_catalog() {
        let fixture = TestDb::new();
        std::fs::write(fixture.dir.join("radio"), b"occupied").unwrap();
        let radio = RadioService::new(
            fixture.dir.join("radio.db"),
            Arc::new(RuntimeSettings::new(Default::default())),
        );
        let server = Server::http("127.0.0.1:0").unwrap();
        radio
            .api()
            .use_test_mirror(server.server_addr().to_ip().unwrap());
        let peer = std::thread::spawn(move || {
            server
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .unwrap()
                .respond(Response::from_string(format!("[{LAST}]")))
                .unwrap()
        });
        let page = radio.search("Last", true, 1, 10, &|| false).unwrap();
        peer.join().unwrap();
        assert_eq!(page.stations[0].uuid, "last");
        assert!(radio.add_favorite(&page.stations[0]).is_err());
    }

    #[test]
    fn favorite_reads_follow_store_commits_without_waiting_for_catalog_lock() {
        let fixture = TestDb::new();
        let radio = RadioService::new(
            fixture.dir.join("radio.db"),
            Arc::new(RuntimeSettings::new(Default::default())),
        );
        let station = RadioStation {
            uuid: "test".into(),
            name: "Test".into(),
            url: "http://127.0.0.1/test".into(),
            ..Default::default()
        };
        let store = radio.store().unwrap();
        assert!(store.toggle_favorite(&station).unwrap());
        {
            let _guard = store.lock_user_backup();
            assert!(radio.is_favorite(&station.uuid));
        }
        let backup = store.export_user_backup().unwrap();
        assert!(!radio.toggle_favorite(&station).unwrap());
        assert!(!radio.is_favorite(&station.uuid));
        store.restore_user_backup(&backup).unwrap();
        assert!(radio.is_favorite(&station.uuid));
        assert!(store.restore_user_backup(b"invalid").is_err());
        assert!(radio.is_favorite(&station.uuid));
    }

    #[test]
    fn reclassification_cancelled_during_preparation_keeps_current() {
        let fixture = TestDb::new();
        let service = Arc::new(RadioService::new(
            fixture.dir.join("radio.db"),
            Arc::new(RuntimeSettings::new(Default::default())),
        ));
        service.store().unwrap();
        let current = || std::fs::read(fixture.dir.join("radio/CURRENT")).unwrap();
        let before = current();
        let radio = Arc::downgrade(&service);
        let _sub = service.subscribe(move |event| {
            if matches!(event, RadioEvent::SyncProgress) {
                let radio = radio.upgrade().unwrap();
                if radio.sync_progress().phase == "准备" {
                    radio.cancel_sync();
                }
            }
        });
        let (tx, rx) = std::sync::mpsc::channel();
        assert!(service.start_sync(SyncKind::Reclassify, move |result| tx.send(result).unwrap()));
        let result = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(result.is_err());
        assert_eq!(current(), before);
        assert_eq!(service.sync_progress().phase, "已停止");
    }
}
