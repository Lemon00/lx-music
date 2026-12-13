use super::*;
use std::io::Write;

struct BoundedJson {
    bytes: Vec<u8>,
    limit: usize,
}

impl Write for BoundedJson {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
            return Err(std::io::Error::other("同步快照超过大小限制"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

// Inspect borrowed SQLite values before copying or decoding a potentially huge
// metadata field. Only one bounded row is materialized at a time.
fn check_row(row: &rusqlite::Row<'_>, columns: usize, limit: usize) -> anyhow::Result<()> {
    let mut size = 0usize;
    for index in 0..columns {
        use rusqlite::types::ValueRef;
        size = size.saturating_add(match row.get_ref(index)? {
            ValueRef::Text(v) | ValueRef::Blob(v) => v.len(),
            _ => 0,
        });
        anyhow::ensure!(size <= limit, "同步记录超过大小限制");
    }
    Ok(())
}

impl Db {
    pub fn export_sync_snapshot(&self, limit: usize) -> anyhow::Result<String> {
        let mut conn = self.reader.lock().unwrap();
        let tx = conn.transaction()?;
        let mut out = BoundedJson {
            bytes: Vec::with_capacity(limit),
            limit,
        };
        out.write_all(br#"{"ok":true,"version":1,"lists":["#)?;
        {
            let mut lists = tx.prepare(
                "SELECT id,name,source,source_list_id FROM my_list ORDER BY position,name",
            )?;
            let mut rows = lists.query([])?;
            let mut first = true;
            while let Some(row) = rows.next()? {
                check_row(row, 4, limit.saturating_sub(out.bytes.len()))?;
                let id: String = row.get(0)?;
                anyhow::ensure!(!id.trim().is_empty(), "列表 ID 为空");
                let source: Option<String> = row.get(2)?;
                anyhow::ensure!(
                    source
                        .as_deref()
                        .is_none_or(|s| Source::try_from_id(s).is_some()),
                    "未知音源"
                );
                if !first {
                    out.write_all(b",")?;
                }
                first = false;
                out.write_all(b"{\"id\":")?;
                serde_json::to_writer(&mut out, &id)?;
                out.write_all(b",\"name\":")?;
                serde_json::to_writer(&mut out, &row.get::<_, String>(1)?)?;
                out.write_all(b",\"source\":")?;
                serde_json::to_writer(&mut out, &source)?;
                out.write_all(b",\"sourceListId\":")?;
                serde_json::to_writer(&mut out, &row.get::<_, Option<String>>(3)?)?;
                out.write_all(b",\"list\":[")?;
                let mut songs = tx.prepare("SELECT m.id,m.name,m.singer,m.album,m.source,m.interval,m.duration_ms,
                    m.pic_url,m.file_path,m.song_id,m.qualitys,m.meta FROM my_list_music_info m
                    LEFT JOIN my_list_music_info_order o ON o.list_id=m.list_id AND o.music_info_id=m.id
                    WHERE m.list_id=?1 ORDER BY COALESCE(o.ord,0),m.name")?;
                let mut songs = songs.query(params![id])?;
                let mut first_song = true;
                while let Some(row) = songs.next()? {
                    check_row(row, 12, limit.saturating_sub(out.bytes.len()))?;
                    if !first_song {
                        out.write_all(b",")?;
                    }
                    first_song = false;
                    serde_json::to_writer(&mut out, &map_music(row)?)?;
                }
                out.write_all(b"]}")?;
            }
        }
        out.write_all(b"],\"dislikes\":[")?;
        {
            let mut stmt = tx.prepare("SELECT rule FROM dislike ORDER BY rule")?;
            let mut rows = stmt.query([])?;
            let mut first = true;
            while let Some(row) = rows.next()? {
                check_row(row, 1, limit.saturating_sub(out.bytes.len()))?;
                if !first {
                    out.write_all(b",")?;
                }
                first = false;
                serde_json::to_writer(&mut out, &row.get::<_, String>(0)?)?;
            }
        }
        out.write_all(b"]}")?;
        tx.commit()?;
        Ok(String::from_utf8(out.bytes)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_export_matches_snapshot_and_counts_json_escaping() {
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        db.add_musics(
            LIST_DEFAULT,
            &[MusicInfo {
                id: "one".into(),
                name: "中文\"\n".repeat(50),
                ..Default::default()
            }],
            false,
        )
        .unwrap();
        db.try_add_dislike("test").unwrap();
        let raw = db.export_sync_snapshot(8192).unwrap();
        let (lists, dislikes) = db.export_library_snapshot().unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&raw).unwrap(),
            serde_json::json!({"ok":true,"version":1,"lists":lists,"dislikes":dislikes})
        );
        assert_eq!(db.export_sync_snapshot(raw.len()).unwrap(), raw);
        assert!(db.export_sync_snapshot(raw.len() - 1).is_err());
    }

    #[test]
    fn stops_before_decoding_later_corrupt_rows_and_oversized_metadata() {
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        db.add_musics(
            LIST_DEFAULT,
            &[MusicInfo {
                id: "one".into(),
                name: "x".repeat(2048),
                ..Default::default()
            }],
            false,
        )
        .unwrap();
        db.conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE my_list_music_info SET meta=?1",
                ["invalid".repeat(4096)],
            )
            .unwrap();
        let error = db.export_sync_snapshot(1024).unwrap_err().to_string();
        assert!(error.contains("大小限制"), "{error}");
    }
}
