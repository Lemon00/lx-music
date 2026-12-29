//! One-way, offline, read-only migration. The legacy file is never removed or opened for writing.
use super::{
    binary::{Catalog, Record},
    models::{RadioCatalogEntry, RadioCategory, RadioStation},
    user::UserData,
};
use anyhow::Context;
use std::{collections::BTreeMap, path::Path};

pub(crate) fn migrate(legacy: &Path, destination: &Path) -> anyhow::Result<(Catalog, UserData)> {
    use rusqlite::{Connection, OpenFlags};
    let conn = Connection::open_with_flags(legacy, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let has_catalog: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'radio_catalog_entries')", [], |r| r.get(0))?;
    let mut query = conn.prepare("SELECT uuid, name, url, url_resolved, country, country_code, state, province, language, codec, bitrate, favicon, tags, click_count, is_domestic, is_custom FROM radio_stations ORDER BY uuid")?;
    let rows = query.query_map([], |r| {
        Ok(RadioStation {
            uuid: r.get(0)?,
            name: r.get(1)?,
            url: r.get(2)?,
            url_resolved: r.get(3)?,
            country: r.get(4)?,
            country_code: r.get(5)?,
            state: r.get(6)?,
            province: r.get(7)?,
            language: r.get(8)?,
            codec: r.get(9)?,
            bitrate: r.get::<_, i64>(10)?.max(0) as u32,
            favicon: r.get(11)?,
            tags: r.get(12)?,
            click_count: r.get::<_, i64>(13)?.max(0) as u64,
            is_domestic: r.get(14)?,
            is_custom: r.get(15)?,
            alternate_urls: Vec::new(),
        })
    })?;
    let mut meta = BTreeMap::new();
    let mut statement = conn.prepare("SELECT k, v FROM radio_meta")?;
    for pair in statement.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (k, v) = pair?;
        meta.insert(k, v);
    }
    meta.extend(super::store::versions());
    let mut user = UserData::default();
    let records = rows.filter_map(|row| {
        let result = (|| -> anyhow::Result<Option<Record>> {
            let station = row?; let mut curated = Vec::new();
            if has_catalog {
                let mut entries = conn.prepare("SELECT category, group_name, position FROM radio_catalog_entries WHERE station_uuid = ?1 AND curated = 1")?;
                for entry in entries.query_map([&station.uuid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, u32>(2)?)))? {
                    let (cat, group, position) = entry?;
                    let category = RadioCategory::ALL.into_iter().find(|c| c.id() == cat).context("旧电台分类无效")?;
                    curated.push(RadioCatalogEntry { category, group, position });
                }
            }
            let record = Record { station, user_curated: !curated.is_empty(), curated };
            if record.station.is_custom { user.snapshots.insert(record.station.uuid.clone(), record); Ok(None) } else { Ok(Some(record)) }
        })();
        result.transpose()
    });
    let catalog = Catalog::write(destination, records, &meta)?;
    for (table, time, recent) in [
        ("radio_favorites", "added_at", false),
        ("radio_recent", "played_at", true),
    ] {
        let sql = format!(
            "SELECT station_json, {time}, {} FROM {table}",
            if recent { "play_count" } else { "1" }
        );
        let mut statement = conn.prepare(&sql)?;
        for row in statement.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })? {
            let (json, time, plays) = row?;
            let station: RadioStation =
                serde_json::from_str(&json).context("旧电台用户快照损坏，保留旧库")?;
            let time = (time.max(0) as u64).saturating_mul(1000);
            if recent {
                user.recent
                    .insert(station.uuid.clone(), (time, plays.max(0) as u64));
            } else {
                user.favorites_mut().insert(station.uuid.clone(), time);
            }
            if catalog.find(&station.uuid)?.is_none() {
                user.snapshots
                    .entry(station.uuid.clone())
                    .or_insert(Record {
                        station,
                        curated: Vec::new(),
                        user_curated: false,
                    });
            }
        }
    }
    user.prune();
    Ok((catalog, user))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_database_is_read_only_and_snapshots_and_curated_order_survive() {
        let dir = std::env::temp_dir().join(format!("radio-migrate-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let legacy = dir.join("radio.db");
        let conn = rusqlite::Connection::open(&legacy).unwrap();
        conn.execute_batch("CREATE TABLE radio_stations (uuid TEXT, name TEXT, url TEXT, url_resolved TEXT, country TEXT, country_code TEXT, state TEXT, province TEXT, language TEXT, codec TEXT, bitrate INTEGER, favicon TEXT, tags TEXT, click_count INTEGER, is_domestic INTEGER, is_custom INTEGER);
            CREATE TABLE radio_meta (k TEXT, v TEXT);
            CREATE TABLE radio_catalog_entries (station_uuid TEXT, category TEXT, group_name TEXT, position INTEGER, curated INTEGER);
            CREATE TABLE radio_favorites (station_uuid TEXT, station_json TEXT, added_at INTEGER);
            CREATE TABLE radio_recent (station_uuid TEXT, station_json TEXT, played_at INTEGER, play_count INTEGER);
            INSERT INTO radio_stations VALUES ('old', '上海交通广播', 'https://example.test/live', '', '中国', 'CN', '上海', '上海', 'chinese', 'AAC', 128, '', 'traffic', 7, 1, 0);
            INSERT INTO radio_stations VALUES ('custom:old', '我的台', 'https://example.test/custom', '', '', '', '', '', '', '', 0, '', '', 0, 0, 1);
            INSERT INTO radio_catalog_entries VALUES ('old', 'recommended', '', 17, 1);
            INSERT INTO radio_meta VALUES ('last_full_sync', '123');").unwrap();
        let snapshot = RadioStation {
            uuid: "removed".into(),
            name: "已下架的收藏".into(),
            url: "https://example.test/removed".into(),
            ..Default::default()
        };
        let json = serde_json::to_string(&snapshot).unwrap();
        conn.execute(
            "INSERT INTO radio_favorites VALUES ('removed', ?1, 9)",
            [&json],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO radio_recent VALUES ('removed', ?1, 10, 4)",
            [&json],
        )
        .unwrap();
        drop(conn);
        let original = std::fs::read(&legacy).unwrap();
        let (catalog, user) = migrate(&legacy, &dir.join("migrated.bin")).unwrap();
        assert_eq!(std::fs::read(&legacy).unwrap(), original);
        assert_eq!(catalog.count, 1);
        let old = catalog
            .record(catalog.find("old").unwrap().unwrap())
            .unwrap();
        assert_eq!(old.curated[0].position, 17);
        assert_eq!(old.station.name, "上海交通广播");
        assert_eq!(catalog.meta["last_full_sync"], "123");
        assert_eq!(user.snapshots["removed"].station, snapshot);
        assert_eq!(user.recent["removed"], (10000, 4));
        assert!(user.snapshots["custom:old"].station.is_custom);
        drop(catalog);
        // Opening through the public service also merges the packaged stations once.
        let store = super::super::store::RadioStore::open(&legacy).unwrap();
        assert!(store.station("old").unwrap().is_some());
        assert!(store.counts().unwrap().0 + store.counts().unwrap().1 > 900);
        assert!(store.is_favorite("removed"));
        assert_eq!(std::fs::read(&legacy).unwrap(), original);
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
