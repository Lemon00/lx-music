//! Immutable binary catalog and user references. SQLite is used only by the read-only migrator.
use super::binary::{validate_entry, Catalog, Record};
use super::catalog::{fixed_groups, group_rank, CATALOG_VERSION};
use super::classifier::{is_domestic_station, resolve_domestic_province, CLASSIFIER_VERSION};
use super::models::{
    CustomStationInput, RadioCatalogEntry, RadioCategory, RadioGroupSummary, RadioPage,
    RadioStation, SyncReport,
};
use super::user::UserData;
use crate::core::storage;
use anyhow::{ensure, Context};
use parking_lot::{Mutex, RwLock};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct State {
    catalog: Catalog,
    generation: String,
    user: UserData,
}
pub struct RadioStore {
    directory: PathBuf,
    state: Mutex<State>,
    // Published under the writer lock, read independently by GTK/TUI. Share
    // the immutable map so history writes never rebuild a second set of IDs.
    favorites: RwLock<Arc<BTreeMap<String, u64>>>,
    _lock: File,
}

pub(crate) struct UserBackupGuard<'a> {
    store: &'a RadioStore,
    state: parking_lot::MutexGuard<'a, State>,
}

impl UserBackupGuard<'_> {
    pub(crate) fn export(&self) -> anyhow::Result<Vec<u8>> {
        let state = &*self.state;
        let mut user = state.user.clone();
        for id in user
            .favorites
            .keys()
            .chain(user.recent.keys())
            .cloned()
            .collect::<BTreeSet<_>>()
        {
            let record = find_record(state, &id)?.context("电台资料丢失")?;
            user.snapshots.insert(id, record);
        }
        user.encode()
    }

    pub(crate) fn restore(&mut self, bytes: &[u8]) -> anyhow::Result<()> {
        RadioStore::validate_user_backup(bytes)?;
        self.store
            .save_user(&mut self.state, UserData::decode(bytes)?)
    }
}

impl RadioStore {
    pub(crate) fn lock_user_backup(&self) -> UserBackupGuard<'_> {
        UserBackupGuard {
            store: self,
            state: self.state.lock(),
        }
    }

    pub fn export_user_backup(&self) -> anyhow::Result<Vec<u8>> {
        self.lock_user_backup().export()
    }

    pub fn validate_user_backup(bytes: &[u8]) -> anyhow::Result<(usize, usize, usize)> {
        let user = UserData::decode(bytes)?;
        ensure!(
            user.favorites
                .keys()
                .chain(user.recent.keys())
                .all(|id| user.snapshots.contains_key(id)),
            "电台备份缺少引用资料"
        );
        Ok((
            user.favorites.len(),
            user.snapshots
                .values()
                .filter(|r| r.station.is_custom)
                .count(),
            user.recent.len(),
        ))
    }

    pub fn restore_user_backup(&self, bytes: &[u8]) -> anyhow::Result<()> {
        self.lock_user_backup().restore(bytes)
    }

    /// The old database remains untouched; new state lives in the sibling `radio/` directory.
    pub fn open(legacy_path: &Path) -> anyhow::Result<Self> {
        Self::open_impl(legacy_path, true)
    }

    fn open_impl(legacy_path: &Path, seed: bool) -> anyhow::Result<Self> {
        let directory = legacy_path.with_file_name("radio");
        std::fs::create_dir_all(&directory)?;
        let lock = storage::lock(&directory.join("store"))?;
        let current = storage::read_optional(&directory.join("CURRENT"))?;
        let (catalog, generation, user) = if let Some(current) = current {
            let generation = std::str::from_utf8(&current)?.to_owned();
            ensure!(valid_generation(&generation), "电台 CURRENT 指针无效");
            let catalog = Catalog::open(&directory.join(&generation))?;
            let user = UserData::load(&directory.join("user.bin"))?;
            (catalog, generation, user)
        } else {
            let generation = generation_name();
            let path = directory.join(&generation);
            let (catalog, user) = if legacy_path.is_file() {
                super::migration::migrate(legacy_path, &path)?
            } else if seed {
                storage::atomic_write(&path, include_bytes!("../../assets/radio-catalog.bin"))?;
                (Catalog::open(&path)?, UserData::default())
            } else {
                (
                    Catalog::write(&path, std::iter::empty(), &versions())?,
                    UserData::default(),
                )
            };
            user.save(&directory.join("user.bin"))?;
            storage::atomic_write(&directory.join("CURRENT"), generation.as_bytes())?;
            (catalog, generation, user)
        };
        // The process lock excludes another writer; retry cleanup of old generations.
        for item in std::fs::read_dir(&directory)? {
            let item = item?;
            let name = item.file_name().to_string_lossy().into_owned();
            if valid_generation(&name) && name != generation {
                let _ = std::fs::remove_file(item.path());
            }
        }
        let store = Self {
            directory,
            favorites: RwLock::new(user.favorites.clone()),
            state: Mutex::new(State {
                catalog,
                generation,
                user,
            }),
            _lock: lock,
        };
        if seed {
            store.install_bundle()?;
        }
        Ok(store)
    }

    fn install_bundle(&self) -> anyhow::Result<()> {
        let mut state = self.state.lock();
        if state
            .catalog
            .meta
            .get("bundle_revision")
            .map(String::as_str)
            == Some(super::import::BUNDLE_REVISION)
        {
            return Ok(());
        }
        let bundle_path = self.directory.join(generation_name());
        storage::atomic_write(
            &bundle_path,
            include_bytes!("../../assets/radio-catalog.bin"),
        )?;
        let result = (|| -> anyhow::Result<()> {
            let bundle = Catalog::open(&bundle_path)?;
            let mut overrides = classifications(&state, true, &|| false)?;
            let ids = std::cell::RefCell::new(HashSet::new());
            let incoming = bundle.records().filter_map(|row| {
                let result = (|| -> anyhow::Result<Option<Record>> {
                    let mut record = row?;
                    let id = &record.station.uuid;
                    ids.borrow_mut().insert(id.clone());
                    if state
                        .user
                        .snapshots
                        .get(id)
                        .is_some_and(|r| r.station.is_custom)
                    {
                        return Ok(None);
                    }
                    if let Some(previous) = overrides.remove(id) {
                        record.curated = previous.entries;
                        record.user_curated = true;
                    }
                    Ok(Some(record))
                })();
                result.transpose()
            });
            let retained = state.catalog.records().filter_map(|row| {
                let result = (|| -> anyhow::Result<Option<Record>> {
                    let record = row?;
                    Ok(
                        if !record.station.uuid.starts_with("cradio:")
                            && !ids.borrow().contains(&record.station.uuid)
                        {
                            Some(record)
                        } else {
                            None
                        },
                    )
                })();
                result.transpose()
            });
            let generation = generation_name();
            let mut meta = state.catalog.meta.clone();
            meta.extend(bundle.meta.clone());
            let next = Catalog::write(
                &self.directory.join(&generation),
                incoming.chain(retained),
                &meta,
            );
            self.publish(&mut state, generation, next, &|| false)
        })();
        let _ = std::fs::remove_file(bundle_path);
        result
    }

    pub fn station(&self, id: &str) -> anyhow::Result<Option<RadioStation>> {
        Ok(find_record(&self.state.lock(), id)?.map(|record| record.station))
    }

    pub fn counts(&self) -> anyhow::Result<(usize, usize, usize)> {
        let state = self.state.lock();
        let report = report(&state)?;
        Ok((report.domestic, report.foreign, state.user.favorites.len()))
    }

    pub fn group_summaries(
        &self,
        category: RadioCategory,
        filter: &str,
    ) -> anyhow::Result<Vec<RadioGroupSummary>> {
        Ok(groups(&self.state.lock(), category, filter))
    }

    pub fn stations_in_group(
        &self,
        category: RadioCategory,
        group: &str,
        query: &str,
        page: u32,
        limit: u32,
    ) -> anyhow::Result<RadioPage> {
        let state = self.state.lock();
        if matches!(category, RadioCategory::Favorites | RadioCategory::Recent) {
            return user_page(&state, category, query, page, limit);
        }
        let limit = limit.clamp(1, 200) as usize;
        let offset = page_offset(page, limit);
        let query = query.trim().to_lowercase();
        let custom: Vec<_> = customs(&state)
            .filter_map(|record| {
                let position = record
                    .entries()
                    .iter()
                    .filter(|e| e.category == category && (group.is_empty() || e.group == group))
                    .map(|e| {
                        if record.curated.iter().any(|c| c.category == category) {
                            u64::from(e.position)
                        } else {
                            u64::MAX
                        }
                    })
                    .min()?;
                Some((position, record))
            })
            .collect();
        let source = state
            .catalog
            .groups
            .iter()
            .find(|g| g.category == category && g.name == group);
        if custom.is_empty() && query.is_empty() {
            let Some(source) = source else {
                return Ok(RadioPage::default());
            };
            let ids = state.catalog.ordinals(source, offset, limit)?;
            let stations = summaries(&state.catalog, &ids)?;
            return Ok(make_page(stations, source.count as usize, offset));
        }
        let mut selected = Vec::new();
        let mut total = 0usize;
        if custom.is_empty() {
            if let Some(source) = source {
                for start in (0..source.count as usize).step_by(64) {
                    for id in state.catalog.ordinals(source, start, 64)? {
                        let station = state.catalog.summary(id)?;
                        if matches_query(&station, &query) {
                            if total >= offset && selected.len() < limit {
                                selected.push(station);
                            }
                            total += 1;
                        }
                    }
                }
            }
        } else {
            let mut candidates = Vec::new();
            if let Some(source) = source {
                for start in (0..source.count as usize).step_by(64) {
                    for id in state.catalog.ordinals(source, start, 64)? {
                        let record = state.catalog.record(id)?;
                        if matches_query(&record.station, &query) {
                            let pos = record
                                .curated
                                .iter()
                                .filter(|e| {
                                    e.category == category && (group.is_empty() || e.group == group)
                                })
                                .map(|e| u64::from(e.position))
                                .min()
                                .unwrap_or(u64::MAX);
                            candidates.push((sort_key(&record.station, pos), Some(id)));
                        }
                    }
                }
            }
            for (position, record) in custom {
                if matches_query(&record.station, &query) {
                    candidates.push((sort_key(&record.station, position), None));
                }
            }
            candidates.sort_by(|a, b| a.0.cmp(&b.0));
            total = candidates.len();
            for (key, ordinal) in candidates.into_iter().skip(offset).take(limit) {
                selected.push(if let Some(ordinal) = ordinal {
                    state.catalog.summary(ordinal)?
                } else {
                    state.user.snapshots[&key.3].station.clone()
                });
            }
        }
        Ok(make_page(selected, total, offset))
    }

    pub fn search_local(&self, query: &str, page: u32, limit: u32) -> anyhow::Result<RadioPage> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return Ok(RadioPage::default());
        }
        let state = self.state.lock();
        let limit = limit.clamp(1, 200) as usize;
        let offset = page_offset(page, limit);
        let mut matches = Vec::new();
        for ordinal in 0..state.catalog.count {
            let station = state.catalog.summary(ordinal)?;
            if matches_query(&station, &q) {
                matches.push((search_key(&station), Some(ordinal)));
            }
        }
        for record in customs(&state) {
            if matches_query(&record.station, &q) {
                matches.push((search_key(&record.station), None));
            }
        }
        matches.sort_by(|a, b| a.0.cmp(&b.0));
        let total = matches.len();
        let mut stations = Vec::new();
        for (key, ordinal) in matches.into_iter().skip(offset).take(limit) {
            stations.push(if let Some(ordinal) = ordinal {
                state.catalog.summary(ordinal)?
            } else {
                state.user.snapshots[&key.4].station.clone()
            });
        }
        Ok(make_page(stations, total, offset))
    }

    pub fn palette_search(&self, query: &str, limit: usize) -> anyhow::Result<Vec<RadioStation>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for category in [RadioCategory::Favorites, RadioCategory::Recent] {
            for station in self
                .stations_in_group(category, "", query, 1, limit.min(200) as u32)?
                .stations
            {
                if seen.insert(station.uuid.clone()) {
                    out.push(station);
                }
                if out.len() == limit {
                    return Ok(out);
                }
            }
        }
        for station in self.search_local(query, 1, limit.min(200) as u32)?.stations {
            if seen.insert(station.uuid.clone()) {
                out.push(station);
            }
            if out.len() == limit {
                break;
            }
        }
        Ok(out)
    }

    pub fn set_catalog_entries(
        &self,
        uuid: &str,
        entries: &[RadioCatalogEntry],
    ) -> anyhow::Result<()> {
        for entry in entries {
            validate_entry(entry)?;
        }
        let mut entries = entries.to_vec();
        for entry in &mut entries {
            entry.group = entry.group.trim().into();
        }
        entries.sort_by_key(|e| {
            (
                super::binary::category_byte(e.category),
                e.group.clone(),
                e.position,
            )
        });
        entries.dedup_by(|a, b| a.category == b.category && a.group == b.group);
        let mut state = self.state.lock();
        let record = find_record(&state, uuid)?.context("电台不存在")?;
        if record.station.is_custom {
            let mut user = state.user.clone();
            let record = user.snapshots.get_mut(uuid).context("自定义电台不存在")?;
            record.curated = entries;
            record.user_curated = true;
            return self.save_user(&mut state, user);
        }
        ensure!(state.catalog.find(uuid)?.is_some(), "电台已不在目录中");
        let generation = generation_name();
        let next = Catalog::write(
            &self.directory.join(&generation),
            state.catalog.records().map(|record| {
                let mut record = record?;
                if record.station.uuid == uuid {
                    record.curated = entries.clone();
                    record.user_curated = true;
                }
                Ok(record)
            }),
            &state.catalog.meta,
        );
        self.publish(&mut state, generation, next, &|| false)
    }

    pub fn replace_synced(
        &self,
        stations: &[RadioStation],
        updated_at: i64,
    ) -> anyhow::Result<SyncReport> {
        self.update_catalog(stations, updated_at, false)
    }
    pub fn merge_domestic(
        &self,
        stations: &[RadioStation],
        updated_at: i64,
    ) -> anyhow::Result<SyncReport> {
        self.update_catalog(stations, updated_at, true)
    }
    fn update_catalog(
        &self,
        stations: &[RadioStation],
        updated_at: i64,
        merge: bool,
    ) -> anyhow::Result<SyncReport> {
        self.update_iter(
            stations.iter().cloned().map(Ok),
            updated_at,
            merge,
            false,
            &|| false,
        )
    }
    pub fn begin_sync(&self) -> anyhow::Result<super::staging::Staging> {
        super::staging::Staging::new(&self.directory)
    }
    pub fn finish_sync(
        &self,
        staging: &mut super::staging::Staging,
        updated_at: i64,
        merge: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> anyhow::Result<SyncReport> {
        ensure!(!staging.is_empty(), "未拉取到电台，保留现有数据");
        self.update_iter(staging.stations()?, updated_at, merge, true, cancelled)
    }
    fn update_iter(
        &self,
        stations: impl Iterator<Item = anyhow::Result<RadioStation>>,
        updated_at: i64,
        merge: bool,
        keep_bundle: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> anyhow::Result<SyncReport> {
        let mut state = self.state.lock();
        let ids = std::cell::RefCell::new(HashSet::<String>::new());
        let mut classifications = classifications(&state, false, cancelled)?;
        let incoming = stations.filter_map(|row| {
            let result = (|| -> anyhow::Result<Option<Record>> {
                ensure!(!cancelled(), "已取消同步");
                let mut station = row?;
                ensure!(
                    ids.borrow_mut().insert(station.uuid.clone()),
                    "同步电台 ID 重复"
                );
                if state
                    .user
                    .snapshots
                    .get(&station.uuid)
                    .is_some_and(|r| r.station.is_custom)
                {
                    return Ok(None);
                }
                let previous = classifications.remove(&station.uuid).unwrap_or_default();
                station.is_custom = false;
                Ok(Some(Record {
                    station,
                    curated: previous.entries,
                    user_curated: previous.manual,
                }))
            })();
            result.transpose()
        });
        let retained = state
            .catalog
            .records()
            .take(if merge || keep_bundle {
                state.catalog.count as usize
            } else {
                0
            })
            .filter_map(|r| match r {
                _ if cancelled() => Some(Err(anyhow::anyhow!("已取消同步"))),
                Ok(record)
                    if (merge || keep_bundle && record.station.uuid.starts_with("cradio:"))
                        && !ids.borrow().contains(&record.station.uuid) =>
                {
                    Some(Ok(record))
                }
                Err(error) => Some(Err(error)),
                _ => None,
            });
        let generation = generation_name();
        let mut meta = state.catalog.meta.clone();
        meta.extend(versions());
        meta.insert(
            if merge {
                "last_domestic_sync"
            } else {
                "last_full_sync"
            }
            .into(),
            updated_at.to_string(),
        );
        let next = Catalog::write(
            &self.directory.join(&generation),
            incoming.chain(retained),
            &meta,
        );
        self.publish(&mut state, generation, next, cancelled)?;
        report(&state)
    }

    pub fn reclassify_all(&self) -> anyhow::Result<SyncReport> {
        self.reclassify_cancellable(&|| false)
    }

    pub(crate) fn reclassify_cancellable(
        &self,
        cancelled: &dyn Fn() -> bool,
    ) -> anyhow::Result<SyncReport> {
        let mut state = self.state.lock();
        ensure!(!cancelled(), "已取消同步");
        let generation = generation_name();
        let mut meta = state.catalog.meta.clone();
        meta.extend(versions());
        let next = Catalog::write(
            &self.directory.join(&generation),
            state.catalog.records().map(|record| {
                ensure!(!cancelled(), "已取消同步");
                let mut record = record?;
                reclassify(&mut record.station);
                Ok(record)
            }),
            &meta,
        );
        self.publish(&mut state, generation, next, cancelled)?;
        report(&state)
    }

    // Catalog::write creates the final path before consuming its iterator.
    // Handle both a failed build and a cancelled publication in one place.
    fn publish(
        &self,
        state: &mut State,
        generation: String,
        next: anyhow::Result<Catalog>,
        cancelled: &dyn Fn() -> bool,
    ) -> anyhow::Result<()> {
        let result = next.and_then(|next| self.commit_catalog(state, &generation, next, cancelled));
        // A directory sync may fail *after* the atomic rename. Only unlink a
        // generation if CURRENT positively identifies a different one.
        if result.is_err()
            && std::fs::read(self.directory.join("CURRENT"))
                .is_ok_and(|current| current != generation.as_bytes())
        {
            let _ = std::fs::remove_file(self.directory.join(generation));
        }
        result
    }

    fn commit_catalog(
        &self,
        state: &mut State,
        generation: &str,
        next: Catalog,
        cancelled: &dyn Fn() -> bool,
    ) -> anyhow::Result<()> {
        ensure!(!cancelled(), "已取消同步");
        let mut updated = None;
        for id in state
            .user
            .favorites
            .keys()
            .chain(state.user.recent.keys())
            .collect::<BTreeSet<_>>()
        {
            ensure!(!cancelled(), "已取消同步");
            if next.find(id)?.is_none() {
                if let Some(ordinal) = state.catalog.find(id)? {
                    let user = updated.get_or_insert_with(|| state.user.clone());
                    user.snapshots
                        .insert(id.clone(), state.catalog.record(ordinal)?);
                } else {
                    ensure!(
                        state.user.snapshots.contains_key(id),
                        "用户引用的电台资料丢失"
                    );
                }
            }
        }
        // The first durable write starts the commit. Never report cancellation
        // halfway between preserving disappearing references and switching CURRENT.
        ensure!(!cancelled(), "已取消同步");
        if let Some(user) = &updated {
            user.save(&self.directory.join("user.bin"))?;
        }
        storage::atomic_write(&self.directory.join("CURRENT"), generation.as_bytes())?;
        let old = std::mem::replace(&mut state.generation, generation.to_owned());
        state.catalog = next;
        if let Some(user) = updated {
            state.user = user;
        }
        let _ = std::fs::remove_file(self.directory.join(old));
        Ok(())
    }

    fn save_user(&self, state: &mut State, mut user: UserData) -> anyhow::Result<()> {
        user.prune();
        user.save(&self.directory.join("user.bin"))?;
        *self.favorites.write() = user.favorites.clone();
        state.user = user;
        Ok(())
    }

    pub fn is_favorite(&self, uuid: &str) -> bool {
        self.favorites.read().contains_key(uuid)
    }
    pub fn toggle_favorite(&self, station: &RadioStation) -> anyhow::Result<bool> {
        let mut state = self.state.lock();
        if !state.user.favorites.contains_key(&station.uuid) {
            self.insert_favorite(&mut state, station)?;
            return Ok(true);
        }
        let mut user = state.user.clone();
        user.favorites_mut().remove(&station.uuid);
        self.save_user(&mut state, user)?;
        Ok(false)
    }

    pub(crate) fn add_favorite(&self, station: &RadioStation) -> anyhow::Result<bool> {
        let mut state = self.state.lock();
        if state.user.favorites.contains_key(&station.uuid) {
            return Ok(false);
        }
        self.insert_favorite(&mut state, station)?;
        Ok(true)
    }

    fn insert_favorite(&self, state: &mut State, station: &RadioStation) -> anyhow::Result<()> {
        let mut user = state.user.clone();
        let time = user.tick();
        user.favorites_mut().insert(station.uuid.clone(), time);
        snapshot_external(state, &mut user, station)?;
        self.save_user(state, user)
    }

    pub fn record_recent(&self, station: &RadioStation) -> anyhow::Result<()> {
        self.record_recent_if(station, || true).map(drop)
    }
    pub(crate) fn record_recent_if(
        &self,
        station: &RadioStation,
        current: impl FnOnce() -> bool,
    ) -> anyhow::Result<bool> {
        let mut state = self.state.lock();
        if !current() {
            return Ok(false);
        }
        let mut user = state.user.clone();
        let time = user.tick();
        let plays = user
            .recent
            .get(&station.uuid)
            .map(|r| r.1)
            .unwrap_or(0)
            .saturating_add(1);
        user.recent.insert(station.uuid.clone(), (time, plays));
        snapshot_external(&state, &mut user, station)?;
        self.save_user(&mut state, user)?;
        Ok(true)
    }
    pub fn clear_recent(&self) -> anyhow::Result<()> {
        self.clear_recent_with(|| {})
    }
    pub(crate) fn clear_recent_with(&self, committed: impl FnOnce()) -> anyhow::Result<()> {
        let mut state = self.state.lock();
        let mut user = state.user.clone();
        user.recent.clear();
        self.save_user(&mut state, user)?;
        committed();
        Ok(())
    }
    pub fn favorites(&self, query: &str) -> anyhow::Result<Vec<RadioStation>> {
        self.user_items(RadioCategory::Favorites, query)
    }
    pub fn recent(&self, query: &str) -> anyhow::Result<Vec<RadioStation>> {
        self.user_items(RadioCategory::Recent, query)
    }
    fn user_items(
        &self,
        category: RadioCategory,
        query: &str,
    ) -> anyhow::Result<Vec<RadioStation>> {
        let state = self.state.lock();
        let mut out = Vec::new();
        let mut page = 1;
        loop {
            let next = user_page(&state, category, query, page, 200)?;
            out.extend(next.stations);
            if !next.has_more {
                return Ok(out);
            }
            page += 1;
        }
    }
    pub fn add_custom_station(&self, input: &CustomStationInput) -> anyhow::Result<RadioStation> {
        let name = input.name.trim();
        let url = input.url.trim();
        ensure!(!name.is_empty(), "电台名称不能为空");
        let parsed = reqwest::Url::parse(url).context("流媒体地址无效")?;
        ensure!(
            matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some(),
            "流媒体地址必须以 http:// 或 https:// 开头"
        );
        let mut station = RadioStation {
            uuid: format!("custom:{}", uuid::Uuid::new_v4()),
            name: name.into(),
            url: url.into(),
            country: if input.country.trim().is_empty() {
                "自定义".into()
            } else {
                input.country.trim().into()
            },
            tags: input.tags.trim().into(),
            favicon: input.favicon.trim().into(),
            is_custom: true,
            ..Default::default()
        };
        reclassify(&mut station);
        if station.is_domestic {
            station.country_code = "CN".into();
        }
        let mut state = self.state.lock();
        let mut user = state.user.clone();
        let time = user.tick();
        user.favorites_mut().insert(station.uuid.clone(), time);
        user.snapshots.insert(
            station.uuid.clone(),
            Record {
                station: station.clone(),
                curated: Vec::new(),
                user_curated: false,
            },
        );
        self.save_user(&mut state, user)?;
        Ok(station)
    }
    pub fn remove_custom_station(&self, uuid: &str) -> anyhow::Result<()> {
        let mut state = self.state.lock();
        if !state
            .user
            .snapshots
            .get(uuid)
            .is_some_and(|r| r.station.is_custom)
        {
            return Ok(());
        }
        let mut user = state.user.clone();
        user.favorites_mut().remove(uuid);
        if user.recent.contains_key(uuid) {
            user.snapshots.get_mut(uuid).unwrap().station.is_custom = false;
        } else {
            user.snapshots.remove(uuid);
        }
        self.save_user(&mut state, user)
    }
    pub fn meta_get(&self, key: &str) -> Option<String> {
        self.state.lock().catalog.meta.get(key).cloned()
    }
}

pub(crate) fn versions() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("catalog_version".into(), CATALOG_VERSION.into()),
        ("classifier_version".into(), CLASSIFIER_VERSION.into()),
    ])
}
fn generation_name() -> String {
    format!("catalog.{}.bin", uuid::Uuid::new_v4())
}
fn valid_generation(name: &str) -> bool {
    name.strip_prefix("catalog.")
        .and_then(|s| s.strip_suffix(".bin"))
        .is_some_and(|s| uuid::Uuid::parse_str(s).is_ok())
        && !name.contains(['/', '\\'])
}
fn customs(state: &State) -> impl Iterator<Item = &Record> {
    state
        .user
        .snapshots
        .values()
        .filter(|r| r.station.is_custom)
}
// Sync needs only existing classifications, not whole stations. Scan the old
// generation once in storage order. Current records supersede saved snapshots,
// including an explicitly cleared classification.
#[derive(Default)]
struct Classification {
    entries: Vec<RadioCatalogEntry>,
    manual: bool,
}

fn classifications(
    state: &State,
    manual_only: bool,
    cancelled: &dyn Fn() -> bool,
) -> anyhow::Result<HashMap<String, Classification>> {
    let mut result = HashMap::new();
    let relevant = |r: &Record| r.user_curated || (!manual_only && !r.curated.is_empty());
    for (id, snapshot) in &state.user.snapshots {
        if relevant(snapshot) {
            result.insert(
                id.clone(),
                Classification {
                    entries: snapshot.curated.clone(),
                    manual: snapshot.user_curated,
                },
            );
        }
    }
    for row in state.catalog.records() {
        ensure!(!cancelled(), "已取消同步");
        let record = row?;
        if relevant(&record) {
            result.insert(
                record.station.uuid,
                Classification {
                    entries: record.curated,
                    manual: record.user_curated,
                },
            );
        } else {
            result.remove(&record.station.uuid);
        }
    }
    Ok(result)
}

fn find_record(state: &State, id: &str) -> anyhow::Result<Option<Record>> {
    if let Some(ordinal) = state.catalog.find(id)? {
        return Ok(Some(state.catalog.record(ordinal)?));
    }
    Ok(state.user.snapshots.get(id).cloned())
}
fn summaries(catalog: &Catalog, ordinals: &[u32]) -> anyhow::Result<Vec<RadioStation>> {
    let mut positions: Vec<_> = ordinals.iter().copied().enumerate().collect();
    positions.sort_by_key(|p| p.1);
    let mut loaded = Vec::new();
    for (position, ordinal) in positions {
        loaded.push((position, catalog.summary(ordinal)?));
    }
    loaded.sort_by_key(|p| p.0);
    Ok(loaded.into_iter().map(|p| p.1).collect())
}
fn groups(state: &State, category: RadioCategory, filter: &str) -> Vec<RadioGroupSummary> {
    if !category.has_groups() {
        return Vec::new();
    }
    let mut counts: BTreeMap<_, _> = fixed_groups(category)
        .iter()
        .map(|s| (s.to_string(), 0usize))
        .collect();
    for group in &state.catalog.groups {
        if group.category == category && !group.name.is_empty() {
            counts.insert(group.name.clone(), group.count as usize);
        }
    }
    for record in customs(state) {
        let mut seen = HashSet::new();
        for entry in record.entries() {
            if entry.category == category && seen.insert(entry.group.clone()) {
                *counts.entry(entry.group).or_default() += 1;
            }
        }
    }
    let filter = filter.trim().to_lowercase();
    let mut result: Vec<_> = counts
        .into_iter()
        .filter(|(name, _)| name.to_lowercase().contains(&filter))
        .map(|(name, count)| RadioGroupSummary { name, count })
        .collect();
    result.sort_by_key(|g| (group_rank(category, &g.name), g.name.to_lowercase()));
    result
}
fn matches_query(s: &RadioStation, q: &str) -> bool {
    if let Some(q) = q.strip_prefix("tag:") {
        return s.tags.to_lowercase().contains(q.trim());
    }
    if let Some(q) = q.strip_prefix("country:") {
        return [&s.country, &s.province, &s.country_code]
            .iter()
            .any(|v| v.to_lowercase().contains(q.trim()));
    }
    [&s.name, &s.tags, &s.country, &s.province]
        .iter()
        .any(|v| v.to_lowercase().contains(q))
}
fn sort_key(s: &RadioStation, position: u64) -> (u64, std::cmp::Reverse<u64>, String, String) {
    (
        position,
        std::cmp::Reverse(s.click_count),
        s.name.to_lowercase(),
        s.uuid.clone(),
    )
}
fn search_key(
    s: &RadioStation,
) -> (
    std::cmp::Reverse<bool>,
    std::cmp::Reverse<bool>,
    std::cmp::Reverse<u64>,
    String,
    String,
) {
    (
        std::cmp::Reverse(s.is_custom),
        std::cmp::Reverse(s.is_domestic),
        std::cmp::Reverse(s.click_count),
        s.name.to_lowercase(),
        s.uuid.clone(),
    )
}
fn page_offset(page: u32, limit: usize) -> usize {
    usize::try_from(u64::from(page.max(1) - 1) * limit as u64).unwrap_or(usize::MAX)
}
fn make_page(stations: Vec<RadioStation>, total: usize, offset: usize) -> RadioPage {
    RadioPage {
        has_more: offset.saturating_add(stations.len()) < total,
        stations,
        total,
    }
}
fn user_page(
    state: &State,
    category: RadioCategory,
    query: &str,
    page: u32,
    limit: u32,
) -> anyhow::Result<RadioPage> {
    let mut refs: Vec<_> = if category == RadioCategory::Favorites {
        state
            .user
            .favorites
            .iter()
            .map(|(id, time)| (id, *time))
            .collect()
    } else {
        state
            .user
            .recent
            .iter()
            .map(|(id, (time, _))| (id, *time))
            .collect()
    };
    refs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let limit = limit.clamp(1, 200) as usize;
    let offset = page_offset(page, limit);
    let query = query.trim().to_lowercase();
    let mut total = 0usize;
    let mut stations = Vec::new();
    for (id, _) in refs {
        let station = if let Some(ordinal) = state.catalog.find(id)? {
            state.catalog.summary(ordinal)?
        } else {
            state
                .user
                .snapshots
                .get(id)
                .context("收藏/历史电台资料缺失")?
                .station
                .clone()
        };
        if matches_query(&station, &query) {
            if total >= offset && stations.len() < limit {
                stations.push(station);
            }
            total += 1;
        }
    }
    Ok(make_page(stations, total, offset))
}
fn snapshot_external(
    state: &State,
    user: &mut UserData,
    station: &RadioStation,
) -> anyhow::Result<()> {
    if state.catalog.find(&station.uuid)?.is_none() && !user.snapshots.contains_key(&station.uuid) {
        ensure!(
            !station.primary_url().is_empty(),
            "电台已从目录移除且无播放地址，请刷新列表"
        );
        user.snapshots.insert(
            station.uuid.clone(),
            Record {
                station: station.clone(),
                curated: Vec::new(),
                user_curated: false,
            },
        );
    }
    Ok(())
}
fn reclassify(station: &mut RadioStation) {
    station.is_domestic = is_domestic_station(&station.country_code, &station.country);
    station.province = if station.is_domestic {
        resolve_domestic_province(&station.state, &station.name, &station.tags).into()
    } else {
        String::new()
    };
}
fn report(state: &State) -> anyhow::Result<SyncReport> {
    let mut domestic = state.catalog.domestic_count()?;
    domestic += customs(state).filter(|r| r.station.is_domestic).count();
    let unique = state.catalog.count as usize + customs(state).count();
    Ok(SyncReport {
        unique,
        domestic,
        foreign: unique - domestic,
        genres: groups(state, RadioCategory::Genres, "").len(),
    })
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
