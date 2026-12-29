use super::*;

#[test]
fn user_backup_hydrates_catalog_references_and_survives_missing_catalog() {
    let (source, dir) = temp_db();
    let station = catalog_station("catalog-favorite", "Favorite");
    source
        .replace_synced(std::slice::from_ref(&station), 1)
        .unwrap();
    source.toggle_favorite(&station).unwrap();
    let bytes = source.export_user_backup().unwrap();
    let (target, target_dir) = temp_db();
    target.restore_user_backup(&bytes).unwrap();
    assert!(target.is_favorite(&station.uuid));
    assert_eq!(
        target.station(&station.uuid).unwrap().unwrap().url,
        station.url
    );
    let mut broken = bytes.clone();
    broken[20] ^= 1;
    assert!(target.restore_user_backup(&broken).is_err());
    assert_eq!(target.export_user_backup().unwrap(), bytes);
    drop((source, target));
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(target_dir);
}

fn temp_db() -> (RadioStore, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("lx-radio-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db = RadioStore::open_impl(&dir.join("radio.db"), false).unwrap();
    (db, dir)
}

#[test]
fn sync_preserves_custom_stations_and_rebuilds_genres() {
    let (db, dir) = temp_db();
    let custom = db
        .add_custom_station(&CustomStationInput {
            name: "我的四川摇滚台".into(),
            url: "https://example.com/live.mp3".into(),
            country: "China".into(),
            tags: "rock,news".into(),
            favicon: String::new(),
        })
        .unwrap();
    assert!(custom.is_custom);
    assert!(custom.is_domestic);
    assert_eq!(custom.province, "四川");
    assert!(db.is_favorite(&custom.uuid));

    let synced = vec![RadioStation {
        uuid: "rb-1".into(),
        name: "BBC World Service".into(),
        url: "https://stream.example.com/bbc.mp3".into(),
        url_resolved: "https://stream.example.com/bbc.mp3".into(),
        country: "United Kingdom".into(),
        country_code: "GB".into(),
        tags: "news,talk".into(),
        bitrate: 128,
        codec: "MP3".into(),
        ..Default::default()
    }];
    let report = db.replace_synced(&synced, 100).unwrap();
    assert_eq!(report.unique, 2);
    assert_eq!(report.domestic, 1);
    assert_eq!(report.foreign, 1);

    let domestic_groups = db.group_summaries(RadioCategory::Domestic, "").unwrap();
    assert_eq!(
        domestic_groups.len(),
        super::super::catalog::DOMESTIC_GROUPS.len()
    );
    assert_eq!(
        domestic_groups
            .iter()
            .find(|group| group.name == "四川")
            .unwrap()
            .count,
        1
    );

    let news_page = db
        .stations_in_group(RadioCategory::Genres, "新闻资讯", "", 1, 50)
        .unwrap();
    assert_eq!(news_page.total, 2);

    drop(db);
    let _ = std::fs::remove_dir_all(dir);
}

fn catalog_station(uuid: &str, name: &str) -> RadioStation {
    RadioStation {
        uuid: uuid.into(),
        name: name.into(),
        url: format!("https://example.com/{uuid}.mp3"),
        country: "China".into(),
        country_code: "CN".into(),
        is_domestic: true,
        ..Default::default()
    }
}

fn catalog_entry(category: RadioCategory, group: &str, position: u32) -> RadioCatalogEntry {
    RadioCatalogEntry {
        category,
        group: group.into(),
        position,
    }
}

#[test]
fn catalog_pagination_deduplicates_multiple_groups_and_escapes_search() {
    let (db, dir) = temp_db();
    let stations = [
        catalog_station("station-b", "四川交通音乐 100%_"),
        catalog_station("station-a", "四川交通音乐 100%_"),
        catalog_station("station-c", "四川交通广播"),
    ];
    db.replace_synced(&stations, 1).unwrap();
    let first = db
        .stations_in_group(RadioCategory::Comprehensive, "", "", 1, 2)
        .unwrap();
    let second = db
        .stations_in_group(RadioCategory::Comprehensive, "", "", 2, 2)
        .unwrap();
    assert_eq!(first.total, 3);
    assert!(first.has_more);
    assert_eq!(second.stations.len(), 1);
    assert!(!second.has_more);
    let ids: HashSet<_> = first
        .stations
        .iter()
        .chain(&second.stations)
        .map(|station| &station.uuid)
        .collect();
    assert_eq!(ids.len(), 3);
    let filtered = db
        .stations_in_group(RadioCategory::Comprehensive, "音乐娱乐", "%_", 1, 50)
        .unwrap();
    assert_eq!(filtered.total, 2);
    assert_eq!(filtered.stations[0].uuid, "station-a");
    assert_eq!(filtered.stations[1].uuid, "station-b");
    assert!(db
        .stations_in_group(RadioCategory::Comprehensive, "", "", u32::MAX, 200)
        .unwrap()
        .stations
        .is_empty());
    assert_eq!(
        db.group_summaries(RadioCategory::Comprehensive, "交通")
            .unwrap()[0]
            .count,
        3
    );
    drop(db);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn explicit_catalog_overrides_only_its_category_and_preserves_order() {
    let (db, dir) = temp_db();
    let stations = [
        catalog_station("first", "四川交通广播"),
        catalog_station("second", "北京新闻广播"),
    ];
    db.replace_synced(&stations, 1).unwrap();
    assert_eq!(
        db.stations_in_group(RadioCategory::Recommended, "", "", 1, 50)
            .unwrap()
            .total,
        0
    );
    db.set_catalog_entries(
        "first",
        &[
            catalog_entry(RadioCategory::Recommended, "", 20),
            catalog_entry(RadioCategory::Comprehensive, "新闻综合", 0),
            catalog_entry(RadioCategory::Comprehensive, "新闻综合", 2),
        ],
    )
    .unwrap();
    db.set_catalog_entries(
        "second",
        &[catalog_entry(RadioCategory::Recommended, "", 10)],
    )
    .unwrap();
    assert_eq!(
        db.stations_in_group(RadioCategory::Recommended, "", "", 1, 1)
            .unwrap()
            .stations[0]
            .uuid,
        "second"
    );
    assert_eq!(
        db.stations_in_group(RadioCategory::Recommended, "", "", 2, 1)
            .unwrap()
            .stations[0]
            .uuid,
        "first"
    );
    assert_eq!(
        db.stations_in_group(RadioCategory::Comprehensive, "交通城市", "", 1, 50)
            .unwrap()
            .total,
        0
    );
    assert_eq!(
        db.stations_in_group(RadioCategory::Comprehensive, "新闻综合", "", 1, 50)
            .unwrap()
            .total,
        2
    );
    assert_eq!(
        db.stations_in_group(RadioCategory::Domestic, "四川", "", 1, 50)
            .unwrap()
            .total,
        1
    );
    assert!(db
        .set_catalog_entries("first", &[catalog_entry(RadioCategory::Favorites, "", 0)])
        .is_err());
    assert!(db
        .set_catalog_entries(
            "first",
            &[catalog_entry(RadioCategory::Recommended, "invalid", 0)]
        )
        .is_err());
    assert!(db
        .set_catalog_entries("first", &[catalog_entry(RadioCategory::Domestic, " ", 0)])
        .is_err());
    assert!(db.set_catalog_entries("missing", &[]).is_err());
    assert_eq!(
        db.stations_in_group(RadioCategory::Recommended, "", "", 1, 50)
            .unwrap()
            .total,
        2
    );
    db.set_catalog_entries("first", &[]).unwrap();
    assert_eq!(
        db.stations_in_group(RadioCategory::Comprehensive, "交通城市", "", 1, 50)
            .unwrap()
            .total,
        1
    );
    drop(db);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn catalog_relations_survive_sync_reclassify_and_reopen() {
    let (db, dir) = temp_db();
    let station = catalog_station("stable", "CRI 环球资讯广播");
    db.replace_synced(std::slice::from_ref(&station), 1)
        .unwrap();
    db.toggle_favorite(&station).unwrap();
    db.record_recent(&station).unwrap();
    db.set_catalog_entries(
        &station.uuid,
        &[catalog_entry(RadioCategory::Recommended, "", 7)],
    )
    .unwrap();
    db.replace_synced(std::slice::from_ref(&station), 2)
        .unwrap();
    db.merge_domestic(std::slice::from_ref(&station), 3)
        .unwrap();
    db.reclassify_all().unwrap();
    drop(db);
    let db = RadioStore::open_impl(&dir.join("radio.db"), false).unwrap();
    assert_eq!(
        db.stations_in_group(RadioCategory::Recommended, "", "", 1, 50)
            .unwrap()
            .total,
        1
    );
    assert_eq!(
        db.stations_in_group(RadioCategory::Domestic, "国广", "", 1, 50)
            .unwrap()
            .total,
        1
    );
    assert!(db.is_favorite(&station.uuid));
    assert_eq!(db.recent("").unwrap().len(), 1);
    db.replace_synced(&[], 4).unwrap();
    assert_eq!(
        db.stations_in_group(RadioCategory::Recommended, "", "", 1, 50)
            .unwrap()
            .total,
        0
    );
    assert!(db.is_favorite(&station.uuid));
    assert_eq!(db.recent("").unwrap().len(), 1);
    drop(db);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn empty_catalog_and_custom_station_lifecycle() {
    let (db, dir) = temp_db();
    let groups = db.group_summaries(RadioCategory::Domestic, "").unwrap();
    assert_eq!(groups[0].name, "国广");
    assert!(groups.iter().all(|group| group.count == 0));
    assert_eq!(
        db.group_summaries(RadioCategory::Comprehensive, "")
            .unwrap()
            .len(),
        14
    );
    let custom = db
        .add_custom_station(&CustomStationInput {
            name: "四川交通广播".into(),
            url: "https://example.com/custom.mp3".into(),
            country: "China".into(),
            ..Default::default()
        })
        .unwrap();
    db.set_catalog_entries(
        &custom.uuid,
        &[catalog_entry(RadioCategory::Recommended, "", 0)],
    )
    .unwrap();
    assert_eq!(
        db.stations_in_group(RadioCategory::Domestic, "四川", "", 1, 50)
            .unwrap()
            .total,
        1
    );
    db.remove_custom_station(&custom.uuid).unwrap();
    assert_eq!(
        db.stations_in_group(RadioCategory::Recommended, "", "", 1, 50)
            .unwrap()
            .total,
        0
    );
    assert_eq!(
        db.group_summaries(RadioCategory::Comprehensive, "交通")
            .unwrap()[0]
            .count,
        0
    );
    assert!(!db.is_favorite(&custom.uuid));
    drop(db);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn recent_is_bounded_and_updates_play_count() {
    let (db, dir) = temp_db();
    for i in 0..205 {
        let s = RadioStation {
            uuid: format!("st-{i}"),
            name: format!("Station {i}"),
            url: format!("https://example.com/{i}.mp3"),
            ..Default::default()
        };
        db.record_recent(&s).unwrap();
    }
    let recent = db.recent("").unwrap();
    assert_eq!(recent.len(), 200);
    drop(db);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn failed_rebuild_preserves_current_and_user_references_survive_removal() {
    let (store, dir) = temp_db();
    let original = catalog_station("stable", "上海交通广播");
    store
        .replace_synced(std::slice::from_ref(&original), 1)
        .unwrap();
    let summary = store
        .stations_in_group(RadioCategory::Domestic, "上海", "", 1, 50)
        .unwrap()
        .stations
        .remove(0);
    assert!(summary.url.is_empty());
    store.toggle_favorite(&summary).unwrap();
    store.record_recent(&summary).unwrap();
    assert!(store.state.lock().user.snapshots.is_empty());
    let before = std::fs::read(dir.join("radio/CURRENT")).unwrap();
    let mut oversized = original.clone();
    oversized.url = "x".repeat(70000);
    assert!(store.replace_synced(&[oversized], 2).is_err());
    assert_eq!(std::fs::read(dir.join("radio/CURRENT")).unwrap(), before);
    assert_eq!(store.station("stable").unwrap().unwrap(), original);
    store.replace_synced(&[], 3).unwrap();
    assert_eq!(store.state.lock().user.snapshots.len(), 1);
    drop(store);
    let store = RadioStore::open_impl(&dir.join("radio.db"), false).unwrap();
    assert_eq!(store.favorites("").unwrap()[0].url, original.url);
    assert_eq!(store.recent("").unwrap()[0].uuid, original.uuid);
    let mut returned = original.clone();
    returned.url = "https://example.com/updated.mp3".into();
    store.replace_synced(&[returned.clone()], 4).unwrap();
    store.replace_synced(&[], 5).unwrap();
    assert_eq!(store.favorites("").unwrap()[0].url, returned.url);
    assert!(!dir.join("radio.db").exists());
    drop(store);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn binary_user_backup_recovers_and_store_lock_excludes_second_writer() {
    let (store, dir) = temp_db();
    let station = catalog_station("external", "在线电台");
    store.toggle_favorite(&station).unwrap();
    store.record_recent(&station).unwrap();
    assert!(RadioStore::open_impl(&dir.join("radio.db"), false).is_err());
    drop(store);
    std::fs::write(dir.join("radio/user.bin"), b"damaged").unwrap();
    let store = RadioStore::open_impl(&dir.join("radio.db"), false).unwrap();
    assert!(store.is_favorite("external"));
    assert_eq!(store.station("external").unwrap().unwrap().url, station.url);
    drop(store);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn bundled_catalog_has_chinese_names_filtered_regions_and_no_database() {
    let dir = std::env::temp_dir().join(format!("radio-seed-{}", uuid::Uuid::new_v4()));
    let store = RadioStore::open(&dir.join("radio.db")).unwrap();
    assert!(store.counts().unwrap().0 > 60);
    assert!(store.counts().unwrap().1 > 600);
    let state = store.state.lock();
    for record in state.catalog.records() {
        let record = record.unwrap();
        assert!(!super::super::import::excluded_region(
            &record.station.country_code
        ));
        assert!(!super::super::import::is_arabic(&record.station.language));
        assert!(!record.station.url.is_empty());
    }
    drop(state);
    let shanghai = store
        .stations_in_group(RadioCategory::Domestic, "上海", "上海交通", 1, 50)
        .unwrap();
    assert!(shanghai
        .stations
        .iter()
        .any(|s| s.name == "上海交通广播 FM105.7"));
    assert!(!dir.join("radio.db").exists());
    drop(store);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn disk_staging_cancellation_preserves_previous_catalog_and_empty_sync_is_rejected() {
    let (store, dir) = temp_db();
    store
        .replace_synced(&[catalog_station("old", "旧电台")], 1)
        .unwrap();
    let mut staging = store.begin_sync().unwrap();
    assert!(store
        .finish_sync(&mut staging, 2, false, &|| false)
        .is_err());
    staging.push(catalog_station("new", "新电台")).unwrap();
    assert!(store.finish_sync(&mut staging, 2, false, &|| true).is_err());
    assert!(store.station("old").unwrap().is_some());
    store
        .finish_sync(&mut staging, 2, false, &|| false)
        .unwrap();
    assert!(store.station("new").unwrap().is_some());
    assert!(store.station("old").unwrap().is_none());
    drop(staging);
    assert!(std::fs::read_dir(dir.join("radio")).unwrap().all(|p| !p
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with("sync.")));
    drop(store);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn bundled_updates_refresh_addresses_preserve_manual_groups_and_snapshot_removed_favorites() {
    let (store, dir) = temp_db();
    let first = catalog_station("cradio:1", "旧名称");
    let removed = catalog_station("cradio:999999", "下架电台");
    store
        .replace_synced(&[first.clone(), removed.clone()], 1)
        .unwrap();
    store.toggle_favorite(&first).unwrap();
    store.toggle_favorite(&removed).unwrap();
    store
        .set_catalog_entries(
            &first.uuid,
            &[catalog_entry(RadioCategory::Domestic, "我的分组", 3)],
        )
        .unwrap();
    store.install_bundle().unwrap();
    assert_eq!(
        store.station(&first.uuid).unwrap().unwrap().name,
        "CNR 中国之声"
    );
    assert!(store.is_favorite(&first.uuid));
    assert!(store.is_favorite(&removed.uuid));
    assert_eq!(
        store
            .stations_in_group(RadioCategory::Domestic, "我的分组", "", 1, 50)
            .unwrap()
            .total,
        1
    );
    assert!(store
        .state
        .lock()
        .catalog
        .find(&removed.uuid)
        .unwrap()
        .is_none());
    assert_eq!(
        store.station(&removed.uuid).unwrap().unwrap().url,
        removed.url
    );
    drop(store);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn catalog_io_scales_by_block_and_sync_keeps_classifications_not_old_urls() {
    use super::super::binary::CATALOG_READS;
    let (store, dir) = temp_db();
    let mut stations: Vec<_> = (0..130u128)
        .map(|n| {
            let mut station = catalog_station(&uuid::Uuid::from_u128(n).to_string(), "test");
            station.is_domestic = n % 2 == 0;
            station
        })
        .collect();
    store.replace_synced(&stations, 1).unwrap();
    store
        .set_catalog_entries(
            &stations[64].uuid,
            &[catalog_entry(RadioCategory::Recommended, "", 5)],
        )
        .unwrap();
    drop(store);
    let store = RadioStore::open_impl(&dir.join("radio.db"), false).unwrap();
    let reads = || CATALOG_READS.replace(0);
    reads();
    assert_eq!(store.counts().unwrap(), (65, 65, 0));
    let counts = reads();
    {
        let state = store.state.lock();
        for (i, expected) in stations.iter().enumerate() {
            assert_eq!(state.catalog.summary(i as u32).unwrap().uuid, expected.uuid);
        }
    }
    let summaries = reads();
    stations[64].url = "https://example.test/updated".into();
    stations.reverse();
    store.replace_synced(&stations, 2).unwrap();
    let sync = reads();
    let page = store
        .stations_in_group(RadioCategory::Recommended, "", "", 1, 50)
        .unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(
        store.station(&page.stations[0].uuid).unwrap().unwrap().url,
        "https://example.test/updated"
    );
    drop(store);
    std::fs::remove_dir_all(dir).unwrap();
    eprintln!("catalog read_at calls: counts={counts}, summaries={summaries}, sync={sync}");
    assert_eq!(counts, 0);
    assert!(summaries <= 6 && sync <= 9);
}

#[test]
fn cancelled_reclassification_during_walk_and_before_publication_preserves_generation() {
    let (db, dir) = temp_db();
    let stations = [catalog_station("a", "A"), catalog_station("b", "B")];
    db.replace_synced(&stations, 1).unwrap();
    let current = || std::fs::read(dir.join("radio/CURRENT")).unwrap();
    let before = current();
    // One initial check, then one per row, then before publishing and CURRENT.
    for stop in [2, 3, 4, 5] {
        let checks = std::cell::Cell::new(0);
        let result = db.reclassify_cancellable(&|| {
            checks.set(checks.get() + 1);
            checks.get() >= stop
        });
        assert!(result.is_err());
        assert_eq!(before, current());
        assert!(db.station("b").unwrap().is_some());
    }
    db.reclassify_all().unwrap();
    assert_ne!(before, current());
    drop(db);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cancelled_sync_discards_the_unpublished_generation_and_preserves_user_data() {
    let (store, dir) = temp_db();
    let root = dir.join("radio");
    let old = catalog_station("old", "Old");
    store.replace_synced(std::slice::from_ref(&old), 1).unwrap();
    store.toggle_favorite(&old).unwrap();
    let user = std::fs::read(root.join("user.bin")).unwrap();
    let current = std::fs::read(root.join("CURRENT")).unwrap();
    let generations = || {
        std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .filter(|p| valid_generation(&p.file_name().to_string_lossy()))
            .count()
    };
    for stop in 1..=5 {
        let mut stage = store.begin_sync().unwrap();
        stage.push(catalog_station("new", "New")).unwrap();
        // Cancel during the write, inspection of disappearing favorites or just before commit.
        let checks = std::cell::Cell::new(0);
        assert!(store
            .finish_sync(&mut stage, 2, false, &|| {
                if generations() > 1 {
                    checks.set(checks.get() + 1);
                }
                checks.get() >= stop
            })
            .is_err());
        assert_eq!(generations(), 1);
        assert_eq!(std::fs::read(root.join("user.bin")).unwrap(), user);
        assert_eq!(std::fs::read(root.join("CURRENT")).unwrap(), current);
    }
    drop(store);
    let reopened = RadioStore::open_impl(&dir.join("radio.db"), false).unwrap();
    assert!(reopened.is_favorite("old"));
    assert!(reopened.station("new").unwrap().is_none());
    drop(reopened);
    std::fs::remove_dir_all(dir).unwrap();
}
