use super::*;

const SCHEMA_VERSION: i64 = 2;

pub(super) fn migrate(conn: &mut Connection) -> anyhow::Result<()> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    anyhow::ensure!(
        version <= SCHEMA_VERSION,
        "数据库由更新版本创建，拒绝降级打开"
    );
    if version < SCHEMA_VERSION {
        initialize(&tx)?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }
    // Also install these optional indexes on existing v2 databases.
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_download_status ON download_list(status);
        CREATE INDEX IF NOT EXISTS idx_music_list_ord ON my_list_music_info_order(list_id, ord);
        CREATE INDEX IF NOT EXISTS idx_music_search ON my_list_music_info(list_id, id, name, singer, album);
        CREATE INDEX IF NOT EXISTS idx_local_song_path ON my_list_music_info(id, file_path)
        WHERE source='local' AND file_path IS NOT NULL;",
    )?;
    // Additive, rebuildable extension: existing v2 clients can still open the library.
    folders::install(&tx)?;
    tx.commit()?;
    Ok(())
}

fn initialize(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "
            CREATE TABLE IF NOT EXISTS my_list (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                source TEXT,
                source_list_id TEXT,
                position INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS my_list_music_info (
                id TEXT NOT NULL,
                list_id TEXT NOT NULL,
                name TEXT NOT NULL,
                singer TEXT NOT NULL,
                album TEXT NOT NULL DEFAULT '',
                source TEXT NOT NULL,
                interval TEXT,
                duration_ms INTEGER NOT NULL DEFAULT 0,
                pic_url TEXT,
                file_path TEXT,
                song_id TEXT,
                qualitys TEXT NOT NULL DEFAULT '[]',
                UNIQUE(id, list_id)
            );
            CREATE TABLE IF NOT EXISTS my_list_music_info_order (
                list_id TEXT NOT NULL,
                music_info_id TEXT NOT NULL,
                ord INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS lyric (
                id TEXT PRIMARY KEY,
                lyric TEXT NOT NULL,
                tlyric TEXT,
                rlyric TEXT,
                lxlyric TEXT
            );
            CREATE TABLE IF NOT EXISTS lyric_offset (
                id TEXT PRIMARY KEY,
                offset_ms INTEGER NOT NULL CHECK(offset_ms BETWEEN -600000 AND 600000)
            );
            CREATE TABLE IF NOT EXISTS music_url (
                id TEXT PRIMARY KEY,
                url TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS download_list (
                id TEXT PRIMARY KEY,
                status TEXT NOT NULL,
                status_text TEXT NOT NULL,
                downloaded INTEGER NOT NULL,
                total INTEGER NOT NULL,
                quality TEXT NOT NULL,
                save_path TEXT NOT NULL,
                music_json TEXT NOT NULL,
                music_id TEXT NOT NULL DEFAULT ''
            );
            CREATE TABLE IF NOT EXISTS kv (
                k TEXT PRIMARY KEY,
                v TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS search_history (
                keyword TEXT PRIMARY KEY,
                ts INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS dislike (
                rule TEXT PRIMARY KEY
            );
            ",
    )?;
    // Only an already-present column is harmless; other migration errors
    // must prevent opening a partially upgraded database.
    for (table, column, sql) in [
        (
            "my_list_music_info",
            "meta",
            "ALTER TABLE my_list_music_info ADD COLUMN meta TEXT",
        ),
        (
            "download_list",
            "music_id",
            "ALTER TABLE download_list ADD COLUMN music_id TEXT NOT NULL DEFAULT ''",
        ),
    ] {
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
            params![table, column],
            |row| row.get(0),
        )?;
        if !exists {
            conn.execute(sql, [])?;
        }
    }
    Db::backfill_download_music_ids(conn)?;
    Db::init_listening_history(conn)?;
    Db::migrate_music_order(conn)?;
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_music_list ON my_list_music_info(list_id);
             CREATE INDEX IF NOT EXISTS idx_local_path ON my_list_music_info(file_path) WHERE source='local';
             CREATE INDEX IF NOT EXISTS idx_download_music ON download_list(music_id, status);
             CREATE INDEX IF NOT EXISTS idx_download_path ON download_list(save_path, status);",
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_v2_databases_gain_queue_and_inspection_indexes_idempotently() {
        let mut conn = Connection::open_in_memory().unwrap();
        initialize(&conn).unwrap();
        conn.pragma_update(None, "user_version", 2).unwrap();
        for _ in 0..2 {
            migrate(&mut conn).unwrap();
            let count: usize = conn.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name IN ('idx_download_status','idx_local_song_path')", [], |row| row.get(0)).unwrap();
            assert_eq!(count, 2);
            for end in ["MIN", "MAX"] {
                let plan: String = conn.query_row(&format!(
                    "EXPLAIN QUERY PLAN SELECT COALESCE({end}(ord),0) FROM my_list_music_info_order WHERE list_id=?"
                ), [LIST_LOCAL], |row| row.get(3)).unwrap();
                assert!(
                    plan.contains("SEARCH") && plan.contains("idx_music_list_ord"),
                    "{plan}"
                );
            }
        }
    }

    #[test]
    fn version_one_upgrade_indexes_local_paths_without_changing_existing_songs() {
        let mut conn = Connection::open_in_memory().unwrap();
        initialize(&conn).unwrap();
        conn.execute_batch(
            "DROP INDEX idx_local_path;
             PRAGMA user_version = 1;
             INSERT INTO my_list_music_info(id,list_id,name,singer,source,file_path)
             VALUES ('old-id','list','song','','local','old.wav');
             INSERT INTO my_list_music_info_order VALUES ('list','old-id',42);",
        )
        .unwrap();

        migrate(&mut conn).unwrap();
        assert_eq!(
            conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                .unwrap(),
            SCHEMA_VERSION
        );
        let ord: i64 = conn
            .query_row(
                "SELECT o.ord FROM my_list_music_info m INDEXED BY idx_local_path
                 JOIN my_list_music_info_order o ON o.list_id=m.list_id AND o.music_info_id=m.id
                 WHERE m.source='local' AND m.file_path='old.wav' AND m.list_id='list'
                   AND m.id='old-id' AND m.meta IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(ord, 42);
    }

    #[test]
    fn failed_upgrade_rolls_back_schema_version_and_legacy_rows_then_retries() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE my_list_music_info_order(list_id TEXT, music_info_id TEXT, ord INTEGER);
            INSERT INTO my_list_music_info_order VALUES('list','song',5),('list','song',9);
            CREATE TRIGGER fail_upgrade BEFORE UPDATE ON my_list_music_info_order
            BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;",
        )
        .unwrap();
        assert!(migrate(&mut conn).is_err());
        assert_eq!(
            conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM my_list_music_info_order", [], |r| r
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            2
        );
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name='kv'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        conn.execute_batch("DROP TRIGGER fail_upgrade").unwrap();
        migrate(&mut conn).unwrap();
        migrate(&mut conn).unwrap();
        assert_eq!(
            conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                .unwrap(),
            SCHEMA_VERSION
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM my_list_music_info_order", [], |r| r
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            1
        );
    }

    #[test]
    fn newer_schema_is_rejected_without_initializing_tables() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
        assert!(migrate(&mut conn).is_err());
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM sqlite_master", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                .unwrap(),
            SCHEMA_VERSION + 1
        );
    }
}
