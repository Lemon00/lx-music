use super::*;
use crate::core::{db::backup::DatabaseBackup, storage};
use crate::radio::store::RadioStore;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

const MAX_BACKUP_BYTES: u64 = 256 * 1024 * 1024;
const BACKUP_TOO_LARGE: &str = "备份超过 256 MiB 限制";

struct BackupWriter<'a> {
    file: &'a mut std::fs::File,
    remaining: u64,
}

impl Write for BackupWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() as u64 > self.remaining {
            return Err(std::io::Error::other(BACKUP_TOO_LARGE));
        }
        let written = self.file.write(bytes)?;
        self.remaining -= written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Backup {
    pub format: String,
    pub version: u32,
    pub created_ms: u64,
    pub database: DatabaseBackup,
    pub settings: Settings,
    pub radio: String,
}

// Only a restore writes this journal. Startup does one existence check; no
// resident worker or timer is needed. SQLite records the operation in the same
// transaction as the library, deciding rollback versus completed publication.
#[derive(Serialize, Deserialize)]
struct RestoreJournal {
    operation: String,
    before: String,
}

fn journal_path(db: &Db) -> PathBuf {
    db.path().with_file_name("restore-pending.json")
}

fn remove_journal(path: &Path) -> anyhow::Result<()> {
    std::fs::remove_file(path)?;
    #[cfg(unix)]
    std::fs::File::open(path.parent().unwrap())?.sync_all()?;
    Ok(())
}

pub(super) fn recover_pending_restore(db: &Db, file: &SettingsFile) -> anyhow::Result<()> {
    let path = journal_path(db);
    let Some(raw) = storage::read_optional(&path)? else {
        return Ok(());
    };
    let journal: RestoreJournal = serde_json::from_slice(&raw)?;
    if db.read_kv("restore_committed")?.as_deref() != Some(&journal.operation) {
        let name = Path::new(&journal.before);
        anyhow::ensure!(
            name.components().count() == 1 && journal.before.starts_with("before-restore-"),
            "恢复日志快照路径无效"
        );
        let previous = Backup::read(&db.path().with_file_name("backups").join(name))?;
        let radio = RadioStore::open(&db.path().with_file_name("radio.db"))?;
        radio.restore_user_backup(&previous.radio_bytes()?)?;
        // The settings baseline is loaded only after recovery succeeds.
        let _lock = storage::lock(file.path())?;
        storage::atomic_write(file.path(), previous.settings.export_json()?.as_bytes())?;
    }
    remove_journal(&path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::models::LIST_DEFAULT;

    #[test]
    fn startup_and_restore_serialize_before_reading_navigation() {
        crate::test_support::with_deadlock_timeout(|| {
            let fixture = crate::test_support::TestDb::new();
            let state = super::super::tests::app(&fixture);
            let backup = state.capture_backup().unwrap();
            let list = state.navigation.current_list_id.lock().clone();
            let (ready, started) = crossbeam_channel::bounded(0);
            let (enter, restoring) = crossbeam_channel::bounded(0);
            std::thread::scope(|scope| {
                let nav = state.navigation.current_list_id.lock();
                let startup = scope.spawn(|| {
                    let songs = Arc::from([MusicInfo {
                        id: "startup".into(),
                        ..Default::default()
                    }]);
                    state.player.play_startup_list_if(&list, songs, || {
                        ready.send(()).unwrap();
                        *state.navigation.current_list_id.lock() == list
                    })
                });
                started.recv().unwrap();
                let restore = scope.spawn(|| {
                    enter.send(()).unwrap();
                    state.restore_backup(&backup).unwrap();
                });
                restoring.recv().unwrap();
                drop(nav);
                assert!(startup.join().unwrap());
                restore.join().unwrap();
            });
            assert!(state.player.current().is_none());
            assert_eq!(state.player.queue_len(), 0);
            state.player.shutdown();
        });
    }

    #[test]
    fn restore_rejects_another_frontends_late_shutdown_but_accepts_new_playback() {
        crate::test_support::with_deadlock_timeout(|| {
            let fixture = crate::test_support::TestDb::new();
            let owner = super::super::tests::app(&fixture);
            owner.settings.update(|s| s.is_save_play_time = true);
            owner.persist_now().unwrap();
            let backup = owner.capture_backup().unwrap();
            let other = super::super::tests::app_with_db(
                &fixture,
                Arc::new(Db::open(owner.db.path().to_owned()).unwrap()),
            );
            other.player.play_music(MusicInfo {
                id: "old".into(),
                ..Default::default()
            });
            assert!(other.player.current_id_eq("old"));
            owner.restore_backup(&backup).unwrap();
            other.player.shutdown();
            assert!(owner
                .db
                .read_kv(crate::core::db::backup::PLAYBACK_SESSION_KEY)
                .unwrap()
                .is_none());
            owner.player.play_music(MusicInfo {
                id: "new".into(),
                ..Default::default()
            });
            owner.player.shutdown();
            let restarted = super::super::tests::app(&fixture);
            assert!(restarted.player.restore_session(false).unwrap());
            assert!(restarted.player.current_id_eq("new"));
            restarted.player.shutdown();
        });
    }

    #[test]
    fn restore_and_clear_invalidate_delayed_radio_jobs() {
        let fixture = crate::test_support::TestDb::new();
        let state = super::super::tests::app(&fixture);
        let backup = state.capture_backup().unwrap();
        let station = crate::radio::models::RadioStation {
            uuid: "external".into(),
            name: "station".into(),
            url: "https://example.invalid/live".into(),
            ..Default::default()
        };
        let late = state.radio.recent_job(station.clone());
        state.restore_backup(&backup).unwrap();
        late();
        let store = state.radio.store().unwrap();
        assert!(store.recent("").unwrap().is_empty());
        state.radio.recent_job(station.clone())();
        assert_eq!(store.recent("").unwrap().len(), 1);
        let late = state.radio.recent_job(station);
        state.radio.clear_recent().unwrap();
        late();
        assert!(store.recent("").unwrap().is_empty());
        state.player.shutdown();
    }

    #[test]
    fn invalid_song_duration_fails_preview_before_stopping_or_snapshotting() {
        let fixture = crate::test_support::TestDb::new();
        let state = super::super::tests::app(&fixture);
        let mut backup = state.capture_backup().unwrap();
        backup.database.lists[0].list.push(MusicInfo {
            id: "long".into(),
            duration_ms: u64::MAX,
            ..Default::default()
        });
        let path = fixture.dir.join("bad-duration.json");
        std::fs::write(&path, serde_json::to_vec(&backup).unwrap()).unwrap();
        assert!(Backup::read(&path)
            .unwrap_err()
            .to_string()
            .contains("时长"));
        state.player.set_stop_after_current(true);
        assert!(state.restore_backup(&backup).is_err());
        assert!(state.player.stop_after_current());
        assert!(!state.backup_directory().exists());
        state.player.shutdown();
    }

    #[test]
    fn oversized_settings_are_rejected_before_preview_or_snapshot() {
        let fixture = crate::test_support::TestDb::new();
        let state = super::super::tests::app(&fixture);
        let mut backup = state.capture_backup().unwrap();
        backup.settings.font = "x".repeat(storage::MAX_JSON_BYTES);
        let path = fixture.dir.join("oversized-settings.json");
        std::fs::write(&path, serde_json::to_vec(&backup).unwrap()).unwrap();
        assert!(path.metadata().unwrap().len() < MAX_BACKUP_BYTES);
        assert!(Backup::read(&path).is_err());
        assert!(state.restore_backup(&backup).is_err());
        assert!(!state.backup_directory().exists());
        assert!(backup.write(&fixture.dir.join("snapshot.json")).is_err());
        state.player.shutdown();
    }

    #[test]
    fn large_library_can_export_restore_and_snapshot_before_restore() {
        let fixture = crate::test_support::TestDb::new();
        let state = super::super::tests::app(&fixture);
        let empty = state.capture_backup().unwrap();
        let songs = (0..17)
            .map(|index| MusicInfo {
                id: format!("large-{index}"),
                meta: Some(serde_json::json!({"data": "x".repeat(1024 * 1024)})),
                ..Default::default()
            })
            .collect::<Vec<_>>();
        state.db.add_musics(LIST_DEFAULT, &songs, false).unwrap();
        drop(songs);
        let path = state.export_backup().unwrap();
        assert!(path.metadata().unwrap().len() > storage::MAX_JSON_BYTES as u64);
        let snapshot = state.restore_backup(&empty).unwrap();
        assert!(state.db.list_musics(LIST_DEFAULT).unwrap().is_empty());
        assert_eq!(
            Backup::read(&snapshot).unwrap().database.lists[0]
                .list
                .len(),
            17
        );
        state.restore_backup(&Backup::read(&path).unwrap()).unwrap();
        let restored = state.db.list_musics(LIST_DEFAULT).unwrap();
        assert_eq!(restored.len(), 17);
        assert_eq!(
            restored[16].meta.as_ref().unwrap()["data"]
                .as_str()
                .unwrap()
                .len(),
            1024 * 1024
        );
        state.player.shutdown();
    }

    #[test]
    fn backup_limits_and_truncation_never_publish_partial_output() {
        let fixture = crate::test_support::TestDb::new();
        let path = fixture.dir.join("backup.json");
        std::fs::write(&path, b"{\"version\": 1").unwrap();
        assert!(Backup::read(&path).is_err());
        let result = storage::atomic_write_with(&path, |file| {
            let mut writer = BackupWriter { file, remaining: 1 };
            writer.write_all(b"{")?;
            writer.write_all(b"}")?;
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"{\"version\": 1");
        std::fs::File::create(&path)
            .unwrap()
            .set_len(MAX_BACKUP_BYTES + 1)
            .unwrap();
        assert_eq!(
            Backup::read(&path).unwrap_err().to_string(),
            BACKUP_TOO_LARGE
        );
    }

    #[test]
    fn restore_clears_playback_and_prevents_old_session_from_resuming() {
        let fixture = crate::test_support::TestDb::new();
        let state = super::super::tests::app(&fixture);
        state.update_settings(|settings| settings.is_save_play_time = true);
        let backup = state.capture_backup().unwrap();
        let song = MusicInfo {
            id: "old".into(),
            ..Default::default()
        };
        state
            .player
            .play_list("old-list", Arc::from([song.clone()]), 0);
        state.player.enqueue_later(song, false).unwrap();
        state.player.adjust_lyric_offset("old", Some(600)).unwrap();
        state.player.set_stop_after_current(true);
        let events = state.player.subscribe();
        state.restore_backup(&backup).unwrap();
        let queue = state.player.queue_snapshot();
        assert!(queue.songs.is_empty() && queue.later.is_empty() && !queue.temporary);
        assert_eq!(state.player.queue_list_id(), LIST_DEFAULT);
        assert_eq!(state.player.lyric_offset_ms(), 0);
        assert!(state.player.current().is_none());
        assert!(!state.player.stop_after_current());
        assert!(events.try_iter().any(
            |event| matches!(event, crate::player::PlayerEvent::TrackChange(id) if id.is_empty())
        ));
        assert!(state
            .db
            .read_kv(crate::core::db::backup::PLAYBACK_SESSION_KEY)
            .unwrap()
            .is_none());
        state.player.shutdown();
        drop(state);
        let restarted = super::super::tests::app(&fixture);
        assert!(restarted.settings.read().is_save_play_time);
        assert!(!restarted.player.restore_session(false).unwrap());
        restarted.player.shutdown();
    }

    #[test]
    fn restore_keeps_the_previous_disk_settings_as_recovery_copy() {
        let fixture = crate::test_support::TestDb::new();
        let state = super::super::tests::app(&fixture);
        state.persist_now().unwrap();
        let previous = std::fs::read(state.settings_file.path()).unwrap();
        let mut backup = state.capture_backup().unwrap();
        backup.settings.theme_id = "restored-theme".into();
        backup.settings.volume = 0.25;
        state.restore_backup(&backup).unwrap();
        state.persist_now().unwrap();
        assert_eq!(state.player.volume(), 0.25);
        assert_eq!(
            state.settings_file.load().unwrap().theme_id,
            "restored-theme"
        );
        assert!(
            std::fs::read(state.settings_file.path().with_extension("json.bak")).unwrap()
                == previous
        );
        state.player.shutdown();
    }

    #[test]
    fn rejected_restore_preserves_external_settings_after_restart() {
        let fixture = crate::test_support::TestDb::new();
        let state = super::super::tests::app(&fixture);
        state.persist_now().unwrap();
        let backup = state.capture_backup().unwrap();
        let file = SettingsFile::new(fixture.dir.join("settings.json"));
        let mut external = file.load().unwrap();
        external.theme_id = "external-theme".into();
        file.save(&external).unwrap();
        state.player.set_stop_after_current(true);
        assert!(state.restore_backup(&backup).is_err());
        assert!(state.player.stop_after_current());
        state.player.shutdown();
        drop(state);
        recover_pending_restore(&fixture.db(), &file).unwrap();
        assert_eq!(file.load().unwrap().theme_id, "external-theme");
    }

    #[test]
    fn startup_recovers_interrupted_restore_and_keeps_committed_restore() {
        crate::test_support::with_deadlock_timeout(|| {
            let fixture = crate::test_support::TestDb::new();
            let state = super::super::tests::app(&fixture);
            state.update_settings(|s| s.replay_gain = crate::core::settings::ReplayGainMode::Track);
            state.persist_now().unwrap();
            let before = state.export_backup().unwrap();
            let before_name = "before-restore-fixture.json";
            std::fs::copy(before, state.backup_directory().join(before_name)).unwrap();
            state
                .radio
                .store()
                .unwrap()
                .add_custom_station(&crate::radio::models::CustomStationInput {
                    name: "partial restore".into(),
                    url: "https://example.com/live".into(),
                    country: String::new(),
                    tags: String::new(),
                    favicon: String::new(),
                })
                .unwrap();
            state.update_settings(|s| s.replay_gain = crate::core::settings::ReplayGainMode::Album);
            state.persist_now().unwrap();
            let file = SettingsFile::new(state.settings_file.path().to_owned());
            let path = journal_path(&state.db);
            let journal = RestoreJournal {
                operation: "interrupted".into(),
                before: before_name.into(),
            };
            storage::atomic_write(&path, &serde_json::to_vec(&journal).unwrap()).unwrap();
            state.player.shutdown();
            drop(state);
            recover_pending_restore(&fixture.db(), &file).unwrap();
            assert_eq!(
                file.load().unwrap().replay_gain,
                crate::core::settings::ReplayGainMode::Track
            );
            assert_eq!(
                RadioStore::validate_user_backup(
                    &RadioStore::open(&fixture.dir.join("radio.db"))
                        .unwrap()
                        .export_user_backup()
                        .unwrap()
                )
                .unwrap()
                .1,
                0
            );
            assert!(!path.exists());
            fixture
                .db()
                .try_set_kv("restore_committed", "committed")
                .unwrap();
            let committed = RestoreJournal {
                operation: "committed".into(),
                before: "before-restore-missing.json".into(),
            };
            storage::atomic_write(&path, &serde_json::to_vec(&committed).unwrap()).unwrap();
            recover_pending_restore(&fixture.db(), &file).unwrap();
            assert!(!path.exists());
            assert_eq!(
                file.load().unwrap().replay_gain,
                crate::core::settings::ReplayGainMode::Track
            );
        });
    }

    #[test]
    fn review_restore_snapshot_failure_preserves_current_data_and_settings() {
        crate::test_support::with_deadlock_timeout(|| {
            let fixture = crate::test_support::TestDb::new();
            let state = super::super::tests::app(&fixture);
            let backup = state.capture_backup().unwrap();
            state
                .db
                .create_playlist_snapshot(
                    "keep",
                    &[MusicInfo {
                        id: "keep".into(),
                        ..Default::default()
                    }],
                )
                .unwrap();
            state.update_settings(|s| s.replay_gain = crate::core::settings::ReplayGainMode::Track);
            state.persist_now().unwrap();
            let before = state.capture_backup().unwrap();
            let epoch = state.db.history_epoch();
            let disk_settings = std::fs::read(fixture.dir.join("settings.json")).unwrap();
            // A regular file at the backup directory makes the mandatory snapshot fail.
            std::fs::write(state.backup_directory(), b"keep this file").unwrap();
            assert!(state.restore_backup(&backup).is_err());
            let after = state.capture_backup().unwrap();
            assert_eq!(
                serde_json::to_value(&after.database).unwrap(),
                serde_json::to_value(&before.database).unwrap()
            );
            assert_eq!(after.radio, before.radio);
            assert_eq!(
                after.settings.export_json().unwrap(),
                before.settings.export_json().unwrap()
            );
            assert_eq!(state.db.history_epoch(), epoch);
            assert_eq!(
                std::fs::read(fixture.dir.join("settings.json")).unwrap(),
                disk_settings
            );
            assert_eq!(
                std::fs::read(state.backup_directory()).unwrap(),
                b"keep this file"
            );
            state.player.shutdown();
        });
    }

    #[test]
    fn review_radio_write_failure_rolls_back_database_and_preserves_disk_settings() {
        crate::test_support::with_deadlock_timeout(|| {
            let fixture = crate::test_support::TestDb::new();
            let state = super::super::tests::app(&fixture);
            let backup = state.capture_backup().unwrap();
            state
                .db
                .create_playlist_snapshot(
                    "keep",
                    &[MusicInfo {
                        id: "keep".into(),
                        ..Default::default()
                    }],
                )
                .unwrap();
            let custom = state
                .radio
                .store()
                .unwrap()
                .add_custom_station(&crate::radio::models::CustomStationInput {
                    name: "keep radio".into(),
                    url: "https://example.com/live".into(),
                    country: String::new(),
                    tags: String::new(),
                    favicon: String::new(),
                })
                .unwrap();
            state.persist_now().unwrap();
            let before = state.capture_backup().unwrap();
            let epoch = state.db.history_epoch();
            let disk_settings = std::fs::read(fixture.dir.join("settings.json")).unwrap();
            // UserData saves its previous binary before replacing it. A directory
            // at that exact path fails deterministically on every platform.
            let blocked = fixture.dir.join("radio/user.bin.bak");
            std::fs::remove_file(&blocked).unwrap();
            std::fs::create_dir(blocked).unwrap();
            state
                .player
                .enqueue_later(
                    MusicInfo {
                        id: "pending".into(),
                        ..Default::default()
                    },
                    false,
                )
                .unwrap();
            assert!(state.restore_backup(&backup).is_err());
            assert_eq!(state.player.later_queue()[0].id, "pending");
            assert_eq!(
                serde_json::to_value(state.db.export_data_backup().unwrap()).unwrap(),
                serde_json::to_value(&before.database).unwrap()
            );
            assert_eq!(state.db.history_epoch(), epoch);
            assert_eq!(
                state.radio.store().unwrap().export_user_backup().unwrap(),
                before.radio_bytes().unwrap()
            );
            assert!(state.radio.store().unwrap().is_favorite(&custom.uuid));
            assert_eq!(
                std::fs::read(fixture.dir.join("settings.json")).unwrap(),
                disk_settings
            );
            let snapshots: Vec<_> = std::fs::read_dir(state.backup_directory())
                .unwrap()
                .collect();
            assert_eq!(snapshots.len(), 1);
            let snapshot = Backup::read(&snapshots[0].as_ref().unwrap().path()).unwrap();
            assert_eq!(snapshot.radio, before.radio);
            state.player.shutdown();
        });
    }

    #[test]
    fn review_tool_commands_preserve_backup_paths_and_cancel_before_mutation() {
        crate::test_support::with_deadlock_timeout(|| {
            use crate::application::{
                commands::{
                    self,
                    features::{Action, Request},
                    Command, ToolRequest,
                },
                relink::Cancellation,
            };
            let fixture = crate::test_support::TestDb::new();
            let state = super::super::tests::app(&fixture);
            let backup = state.capture_backup().unwrap();
            let path = fixture.dir.join("备份 Mixed Case.json");
            backup.write(&path).unwrap();
            let cancel = Cancellation::default();
            let page = commands::query(
                &state,
                &ToolRequest::Palette(format!("  恢复备份 \"{}\"  ", path.display())),
                &cancel,
            )
            .unwrap();
            let preview = page
                .rows
                .iter()
                .find_map(|row| match &row.command {
                    Some(Command::View(ToolRequest::Feature(Request::Preview(path)))) => Some(path),
                    _ => None,
                })
                .expect("missing preview command");
            assert_eq!(preview, &path);
            let before = state.capture_backup().unwrap();
            cancel.cancel();
            for action in [
                Action::CreateBackup,
                Action::Restore(Arc::new(backup)),
                Action::Gain(crate::core::settings::ReplayGainMode::Album),
                Action::SaveRule(crate::core::db::smart::SmartRule::presets()[0].clone()),
            ] {
                assert!(commands::execute(&state, Command::Feature(action), &cancel).is_err());
            }
            assert!(!state.backup_directory().exists());
            assert_eq!(
                state.settings_snapshot().export_json().unwrap(),
                before.settings.export_json().unwrap()
            );
            assert_eq!(
                serde_json::to_value(state.db.export_data_backup().unwrap()).unwrap(),
                serde_json::to_value(before.database).unwrap()
            );
            state.player.shutdown();
        });
    }

    #[test]
    fn tool_restore_uses_validated_preview_even_when_file_changes() {
        crate::test_support::with_deadlock_timeout(|| {
            use crate::application::{
                commands::{
                    self,
                    features::{Action, Request},
                    Command, CommandOutcome, ToolRequest,
                },
                relink::Cancellation,
            };
            let fixture = crate::test_support::TestDb::new();
            let state = super::super::tests::app(&fixture);
            let cancel = Cancellation::default();
            let palette =
                commands::query(&state, &ToolRequest::Palette(String::new()), &cancel).unwrap();
            assert_eq!(
                palette
                    .rows
                    .iter()
                    .filter(|r| matches!(r.command, Some(Command::View(ToolRequest::Feature(_)))))
                    .count(),
                6
            );
            let path = state.export_backup().unwrap();
            let page = commands::query(
                &state,
                &ToolRequest::Feature(Request::Preview(path.clone())),
                &cancel,
            )
            .unwrap();
            let restore = page.rows.last().unwrap().command.clone().unwrap();
            assert!(restore.needs_confirmation());
            std::fs::write(&path, b"corrupt replacement after preview").unwrap();
            state
                .db
                .create_playlist_snapshot(
                    "after preview",
                    &[MusicInfo {
                        id: "new".into(),
                        ..Default::default()
                    }],
                )
                .unwrap();
            assert!(matches!(
                commands::execute(&state, restore, &cancel).unwrap(),
                CommandOutcome::Done(_)
            ));
            assert!(!state
                .db
                .lists()
                .unwrap()
                .iter()
                .any(|l| l.name == "after preview"));
            commands::execute(&state, Command::Feature(Action::ExportDiagnostics), &cancel)
                .unwrap();
            assert_eq!(
                std::fs::read_dir(fixture.dir.join("diagnostics"))
                    .unwrap()
                    .count(),
                1
            );
            state.player.shutdown();
        });
    }

    #[test]
    fn unified_roundtrip_previews_snapshots_and_rejects_corruption() {
        crate::test_support::with_deadlock_timeout(|| {
            let fixture = crate::test_support::TestDb::new();
            let state = super::super::tests::app(&fixture);
            let music = MusicInfo {
                id: "favorite".into(),
                ..Default::default()
            };
            state.db.toggle_favorite(&music, false).unwrap();
            state.update_settings(|s| {
                s.replay_gain = crate::player::diagnostics::ReplayGainMode::Album
            });
            let custom = state
                .radio
                .store()
                .unwrap()
                .add_custom_station(&crate::radio::models::CustomStationInput {
                    name: "test radio".into(),
                    url: "https://example.com/live".into(),
                    country: "China".into(),
                    tags: String::new(),
                    favicon: String::new(),
                })
                .unwrap();
            let path = state.export_backup().unwrap();
            let backup = Backup::read(&path).unwrap();
            assert!(backup.summary().unwrap().contains("电台收藏 1"));
            state.db.toggle_favorite(&music, false).unwrap();
            state
                .radio
                .store()
                .unwrap()
                .toggle_favorite(&custom)
                .unwrap();
            state.update_settings(|s| {
                s.replay_gain = crate::player::diagnostics::ReplayGainMode::Off
            });
            let before = state.capture_backup().unwrap();
            let snapshot_path = state.restore_backup(&backup).unwrap();
            let snapshot = Backup::read(&snapshot_path).unwrap();
            assert_eq!(
                serde_json::to_value(snapshot.database).unwrap(),
                serde_json::to_value(before.database).unwrap()
            );
            assert_eq!(
                state.settings.read().replay_gain,
                crate::player::diagnostics::ReplayGainMode::Album
            );
            assert!(state.radio.store().unwrap().is_favorite(&custom.uuid));
            assert_eq!(
                serde_json::to_value(state.db.export_data_backup().unwrap()).unwrap(),
                serde_json::to_value(&backup.database).unwrap()
            );
            let mut bad = backup.clone();
            bad.version = 99;
            assert!(state.restore_backup(&bad).is_err());
            bad = backup.clone();
            bad.radio = "corrupt".into();
            assert!(state.restore_backup(&bad).is_err());
            state.db.toggle_favorite(&music, false).unwrap();
            state
                .radio
                .store()
                .unwrap()
                .toggle_favorite(&custom)
                .unwrap();
            state.update_settings(|s| {
                s.replay_gain = crate::player::diagnostics::ReplayGainMode::Off
            });
            state.persist_now().unwrap();
            let before_failure = state.capture_backup().unwrap();
            let disk_lock = crate::core::storage::lock(&fixture.dir.join("settings.json")).unwrap();
            assert!(state.restore_backup(&backup).is_err());
            drop(disk_lock);
            assert_eq!(
                serde_json::to_value(state.db.export_data_backup().unwrap()).unwrap(),
                serde_json::to_value(&before_failure.database).unwrap()
            );
            assert!(!state.radio.store().unwrap().is_favorite(&custom.uuid));
            assert_eq!(
                state.settings.read().replay_gain,
                crate::player::diagnostics::ReplayGainMode::Off
            );
            state.player.shutdown();
        });
    }
}

impl Backup {
    pub fn read(path: &Path) -> anyhow::Result<Self> {
        let file = std::fs::File::open(path)?;
        anyhow::ensure!(file.metadata()?.len() <= MAX_BACKUP_BYTES, BACKUP_TOO_LARGE);
        let mut reader = BufReader::new(file.take(MAX_BACKUP_BYTES + 1));
        let backup: Self = serde_json::from_reader(&mut reader)?;
        anyhow::ensure!(reader.get_ref().limit() > 0, BACKUP_TOO_LARGE);
        backup.validate()?;
        Ok(backup)
    }

    fn radio_bytes(&self) -> anyhow::Result<Vec<u8>> {
        Ok(STANDARD.decode(&self.radio)?)
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.format == "lx-music-user-backup" && self.version == 1,
            "不支持的备份格式或版本"
        );
        self.database.validate()?;
        // Settings still have to fit their own file, including on journal recovery.
        self.settings.export_json()?;
        RadioStore::validate_user_backup(&self.radio_bytes()?)?;
        Ok(())
    }

    pub fn summary(&self) -> anyhow::Result<String> {
        let (favorites, custom, recent) = RadioStore::validate_user_backup(&self.radio_bytes()?)?;
        Ok(format!("{} 个歌单 / {} 首条目 / {} 条播放记录 / {} 份手动歌词 / {} 项歌词偏移 / {} 条屏蔽规则；电台收藏 {}、自建 {}、最近 {}；含应用设置、智能歌单和线路偏好",
            self.database.lists.len(), self.database.lists.iter().map(|l| l.list.len()).sum::<usize>(),
            self.database.history.len(), self.database.lyrics_and_rules.keys().filter(|k| k.starts_with("manual_lyric:")).count(),
            self.database.offsets.len(), self.database.dislikes.len(), favorites, custom, recent))
    }

    pub fn write(&self, path: &Path) -> anyhow::Result<()> {
        self.validate()?;
        storage::atomic_write_with(path, |file| {
            let mut writer = BufWriter::new(BackupWriter {
                file,
                remaining: MAX_BACKUP_BYTES,
            });
            serde_json::to_writer(&mut writer, self)?;
            writer.flush()?;
            Ok(())
        })
    }
}

impl AppState {
    pub fn backup_directory(&self) -> PathBuf {
        self.db
            .path()
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("backups")
    }

    fn capture_backup(&self) -> anyhow::Result<Backup> {
        self.player.flush_listening_history();
        let backup = self.assemble_backup(
            self.db.export_data_backup()?,
            &self.radio.store()?.export_user_backup()?,
        );
        backup.validate()?;
        Ok(backup)
    }

    fn assemble_backup(&self, database: DatabaseBackup, radio: &[u8]) -> Backup {
        Backup {
            format: "lx-music-user-backup".into(),
            version: 1,
            created_ms: crate::core::models::now_ms(),
            database,
            settings: self.settings_snapshot(),
            radio: STANDARD.encode(radio),
        }
    }

    pub fn export_backup(&self) -> anyhow::Result<PathBuf> {
        let _operation = self.backup_lock.lock();
        let backup = self.capture_backup()?;
        let path = self.backup_directory().join(format!(
            "backup-{}-{}.json",
            backup.created_ms,
            uuid::Uuid::new_v4()
        ));
        backup.write(&path)?;
        Ok(path)
    }

    /// Uses the already validated, immutable preview. Never rereads a changed file.
    pub fn restore_backup(&self, backup: &Backup) -> anyhow::Result<PathBuf> {
        let _operation = self.backup_lock.lock();
        let _lyrics = self.manual_lyric_lock.lock();
        backup.validate()?;
        let before = self.backup_directory().join(format!(
            "before-restore-{}-{}.json",
            crate::core::models::now_ms(),
            uuid::Uuid::new_v4()
        ));
        let radio = backup.radio_bytes()?;
        let mut settings = backup.settings.clone();
        settings.normalize();
        // Serialize disk writes with the settings debounce worker. Do not apply
        // runtime settings while SQLite's writer is held (player may read it).
        let serial = self.persist_lock.lock();
        let journal_path = journal_path(&self.db);
        anyhow::ensure!(
            !journal_path.try_exists()?,
            "上次恢复尚未完成，请重启以修复后重试"
        );
        let mut writer = self.settings_file.begin_write()?;
        let operation = uuid::Uuid::new_v4().to_string();
        let journal = RestoreJournal {
            operation: operation.clone(),
            before: before.file_name().unwrap().to_str().unwrap().to_owned(),
        };
        let store = self.radio.store()?;
        self.radio.cancel_sync();
        self.player.restore_library(&operation, || {
            // Player has flushed history and session writes. Keep radio edits and
            // SQLite writers out until the restore (or its rollback) is durable.
            let mut user = store.lock_user_backup();
            let previous_radio = user.export()?;
            let mut previous_settings = None;
            let mut external_started = false;
            let result = self.db.restore_data_backup_marked(
                &backup.database,
                Some(&operation),
                |database| {
                    let previous = self.assemble_backup(database, &previous_radio);
                    previous.write(&before)?;
                    storage::atomic_write(&journal_path, &serde_json::to_vec(&journal)?)?;
                    previous_settings = Some(previous.settings);
                    Ok(())
                },
                || {
                    external_started = true;
                    user.restore(&radio)?;
                    writer.save(&settings)?;
                    Ok(())
                },
            );
            let Err(error) = result else {
                self.radio.invalidate_pending_recent();
                return Ok(());
            };
            let Some(previous_settings) = previous_settings else {
                return Err(error);
            };
            if !external_started {
                remove_journal(&journal_path)?;
                return Err(error);
            }
            let rollback_radio = user.restore(&previous_radio);
            let rollback_settings = writer.save(&previous_settings);
            if rollback_radio.is_ok() && rollback_settings.is_ok() {
                remove_journal(&journal_path)?;
            }
            anyhow::bail!(
                "恢复失败: {error}；电台回滚: {}；设置回滚: {}；恢复前快照: {}",
                rollback_radio
                    .err()
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "完成".into()),
                rollback_settings
                    .err()
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "完成".into()),
                before.display()
            );
        })?;
        let cleanup = remove_journal(&journal_path);
        drop(writer);
        *self.last_play_req.lock() = None;
        // The transaction already saved these settings. A second save would replace
        // the recovery copy with the newly restored configuration.
        self.install_settings(settings, serial);
        self.db.bump();
        self.radio.notify_user_restored();
        cleanup.map_err(|error| {
            anyhow::anyhow!("数据已恢复，但清理恢复日志失败，请重启应用: {error}")
        })?;
        Ok(before)
    }
}
