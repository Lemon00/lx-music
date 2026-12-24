use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SmartKind {
    Frequent,
    UnheardFavorites,
    Rediscover,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SmartRule {
    pub name: String,
    pub kind: SmartKind,
    pub days: u32,
    pub min_plays: u32,
    pub local_only: bool,
}

impl SmartRule {
    pub fn presets() -> Vec<Self> {
        vec![
            Self {
                name: "最近常听".into(),
                kind: SmartKind::Frequent,
                days: 30,
                min_plays: 3,
                local_only: false,
            },
            Self {
                name: "收藏中未听".into(),
                kind: SmartKind::UnheardFavorites,
                days: 30,
                min_plays: 1,
                local_only: false,
            },
            Self {
                name: "久未重听".into(),
                kind: SmartKind::Rediscover,
                days: 90,
                min_plays: 1,
                local_only: false,
            },
        ]
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.name.trim().is_empty() && self.name.chars().count() <= 128,
            "智能歌单名称无效"
        );
        anyhow::ensure!(
            (1..=3650).contains(&self.days) && (1..=10000).contains(&self.min_plays),
            "智能歌单规则超出范围"
        );
        Ok(())
    }
}

impl Db {
    pub fn smart_rules(&self) -> anyhow::Result<Vec<SmartRule>> {
        let rules: Vec<SmartRule> = match self.read_kv("smart_playlist_rules")? {
            Some(raw) => serde_json::from_str(&raw)?,
            None => SmartRule::presets(),
        };
        anyhow::ensure!(rules.len() <= 100, "智能歌单过多");
        for rule in &rules {
            rule.validate()?;
        }
        Ok(rules)
    }

    pub fn save_smart_rule(&self, rule: &SmartRule) -> anyhow::Result<()> {
        rule.validate()?;
        let mut rules = self.smart_rules()?;
        if let Some(old) = rules.iter_mut().find(|r| r.name == rule.name) {
            *old = rule.clone();
        } else {
            anyhow::ensure!(rules.len() < 100, "智能歌单最多 100 个");
            rules.push(rule.clone());
        }
        self.try_set_kv("smart_playlist_rules", &serde_json::to_string(&rules)?)
    }

    /// Reevaluate on every visit. History describes only the retained 10,000 sessions.
    /// Cap results at 500, with stable ordering and deduplication before the limit.
    pub fn smart_songs(&self, rule: &SmartRule, now_ms: u64) -> anyhow::Result<Vec<MusicInfo>> {
        rule.validate()?;
        let cutoff = now_ms
            .saturating_sub(u64::from(rule.days) * 86_400_000)
            .min(i64::MAX as u64) as i64;
        let kind = match rule.kind {
            SmartKind::Frequent => 0,
            SmartKind::UnheardFavorites => 1,
            SmartKind::Rediscover => 2,
        };
        // Read the cached rules before taking the reader lock: cache misses
        // also use that connection. Filter before counting the 500 results.
        let dislikes = self.dislike_rules()?;
        let songs = {
            let conn = self.reader.lock().unwrap();
            let mut stmt = conn.prepare("WITH totals AS (
                SELECT music_id, MAX(played_at) last_played,
                    SUM(CASE WHEN played_at >= ?1 THEN 1 ELSE 0 END) recent_plays
                FROM listening_history GROUP BY music_id
            ), candidates AS (SELECT id FROM my_list_music_info UNION SELECT music_id FROM listening_history)
            SELECT c.id, (SELECT music_json FROM listening_history WHERE music_id=c.id ORDER BY played_at DESC, session DESC LIMIT 1)
            FROM candidates c LEFT JOIN totals h ON h.music_id=c.id
            WHERE ((?2=0 AND h.recent_plays>=?3)
                OR (?2=1 AND h.music_id IS NULL AND EXISTS(SELECT 1 FROM my_list_music_info WHERE id=c.id AND list_id='love'))
                OR (?2=2 AND h.last_played < ?1))
            ORDER BY CASE WHEN ?2=0 THEN h.recent_plays END DESC,
                CASE WHEN ?2=2 THEN h.last_played END ASC, h.last_played DESC, c.id")?;
            let rows = stmt.query_map(params![cutoff, kind, rule.min_plays], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
            })?;
            let mut songs = Vec::new();
            for row in rows {
                let (id, raw) = row?;
                let library = conn.query_row("SELECT id,name,singer,album,source,interval,duration_ms,pic_url,file_path,song_id,qualitys,meta
                    FROM my_list_music_info WHERE id=?1 ORDER BY (source='local') DESC, list_id LIMIT 1", [&id], map_music).optional()?;
                let song = if let Some(song) = library {
                    song
                } else if let Some(raw) = raw {
                    serde_json::from_str(&raw)?
                } else {
                    continue;
                };
                if (rule.local_only && song.source != Source::Local) || dislikes.matches(&song) {
                    continue;
                }
                songs.push(song);
                if songs.len() == 500 {
                    break;
                }
            }
            songs
        };
        Ok(songs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_dislikes_before_limiting_unique_results() {
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        let songs: Vec<_> = (0..1002)
            .map(|index| MusicInfo {
                id: format!("song-{index:04}"),
                name: if index < 500 { "blocked" } else { "allowed" }.into(),
                ..Default::default()
            })
            .collect();
        db.add_musics(LIST_LOVE, &songs, false).unwrap();
        db.create_playlist_snapshot("duplicates", &songs[500..])
            .unwrap();
        db.try_add_dislike("blocked").unwrap();
        let rule = SmartRule::presets()[1].clone();
        let result = db.smart_songs(&rule, 0).unwrap();
        assert_eq!(result.len(), 500);
        assert_eq!(result.first().unwrap().id, "song-0500");
        assert_eq!(result.last().unwrap().id, "song-0999");
        assert!(result.iter().all(|song| song.name == "allowed"));
        assert_eq!(
            result
                .iter()
                .map(|song| &song.id)
                .collect::<std::collections::HashSet<_>>()
                .len(),
            500
        );
    }

    #[test]
    fn local_filter_includes_local_history_without_a_library_entry() {
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        for (id, source) in [
            ("local-history", Source::Local),
            ("online-history", Source::Kw),
        ] {
            db.record_listening(&ListeningRecord {
                session: id.into(),
                epoch: db.history_epoch(),
                music: MusicInfo {
                    id: id.into(),
                    source,
                    file_path: (source == Source::Local).then(|| "song.wav".into()),
                    ..Default::default()
                },
                heard_ms: 30_000,
                played_at: 100,
            })
            .unwrap();
        }
        let mut rule = SmartRule::presets()[0].clone();
        rule.min_plays = 1;
        rule.local_only = true;
        let songs = db.smart_songs(&rule, 200).unwrap();
        assert_eq!(
            songs
                .iter()
                .map(|song| song.id.as_str())
                .collect::<Vec<_>>(),
            ["local-history"]
        );
    }

    #[test]
    fn review_history_cutoff_is_inclusive_and_library_metadata_takes_precedence() {
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        let now = 100 * 86_400_000;
        let cutoff = now - 30 * 86_400_000;
        for (id, time) in [("old", cutoff - 1), ("boundary", cutoff), ("recent", now)] {
            let music = MusicInfo {
                id: id.into(),
                name: "history title".into(),
                ..Default::default()
            };
            db.record_listening(&ListeningRecord {
                session: id.into(),
                epoch: db.history_epoch(),
                music,
                heard_ms: 30_000,
                played_at: time,
            })
            .unwrap();
        }
        db.create_playlist_snapshot(
            "updated library",
            &[MusicInfo {
                id: "boundary".into(),
                name: "library title".into(),
                ..Default::default()
            }],
        )
        .unwrap();
        let mut rule = SmartRule::presets()[0].clone();
        rule.min_plays = 1;
        let songs = db.smart_songs(&rule, now as u64).unwrap();
        assert_eq!(
            songs
                .iter()
                .map(|song| song.id.as_str())
                .collect::<Vec<_>>(),
            ["recent", "boundary"]
        );
        assert_eq!(songs[1].name, "library title");
        rule.kind = SmartKind::Rediscover;
        let songs = db.smart_songs(&rule, now as u64).unwrap();
        assert_eq!(
            songs
                .iter()
                .map(|song| song.id.as_str())
                .collect::<Vec<_>>(),
            ["old"]
        );
    }

    #[test]
    fn rules_recompute_deduplicate_and_use_history_window() {
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        let song = |id: &str| MusicInfo {
            id: id.into(),
            name: id.into(),
            ..Default::default()
        };
        let fresh = song("fresh");
        let old = song("old");
        let unheard = song("unheard");
        db.create_playlist_snapshot("one", &[fresh.clone(), old.clone(), unheard.clone()])
            .unwrap();
        db.create_playlist_snapshot("duplicate", std::slice::from_ref(&fresh))
            .unwrap();
        db.toggle_favorite(&unheard, false).unwrap();
        let now = 200 * 86_400_000;
        for (id, music, time) in [
            ("a", fresh.clone(), now - 1000),
            ("b", fresh.clone(), now - 2000),
            ("c", fresh.clone(), now - 3000),
            ("old", old, 1),
        ] {
            db.record_listening(&ListeningRecord {
                session: id.into(),
                epoch: db.history_epoch(),
                music,
                heard_ms: 30000,
                played_at: time as i64,
            })
            .unwrap();
        }
        let rules = SmartRule::presets();
        for (rule, expected) in rules.iter().zip(["fresh", "unheard", "old"]) {
            let result = db.smart_songs(rule, now).unwrap();
            assert_eq!(result.len(), 1);
            assert_eq!(result[0].id, expected);
        }
        let mut changed = rules[0].clone();
        changed.min_plays = 5;
        db.save_smart_rule(&changed).unwrap();
        assert!(db
            .smart_songs(&db.smart_rules().unwrap()[0], now)
            .unwrap()
            .is_empty());
        changed.days = 0;
        assert!(db.save_smart_rule(&changed).is_err());
    }
}
