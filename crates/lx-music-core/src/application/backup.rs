use super::*;
use crate::core::{db::backup::DatabaseBackup, storage};
use crate::radio::store::RadioStore;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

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
            assert!(state.restore_backup(&backup).is_err());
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
        let raw = storage::read_optional(path)?.ok_or_else(|| anyhow::anyhow!("备份文件不存在"))?;
        let backup: Self = serde_json::from_slice(&raw)?;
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
        self.settings.validate()?;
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
        let raw = serde_json::to_vec_pretty(self)?;
        anyhow::ensure!(
            raw.len() <= storage::MAX_JSON_BYTES,
            "备份超过 16 MiB 限制，尚未写入"
        );
        storage::atomic_write(path, &raw)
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
        let backup = Backup {
            format: "lx-music-user-backup".into(),
            version: 1,
            created_ms: crate::core::models::now_ms(),
            database: self.db.export_data_backup()?,
            settings: self.settings_snapshot(),
            radio: STANDARD.encode(self.radio.store()?.export_user_backup()?),
        };
        backup.validate()?;
        Ok(backup)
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
        let previous = self.capture_backup()?;
        let before = self.backup_directory().join(format!(
            "before-restore-{}-{}.json",
            previous.created_ms,
            uuid::Uuid::new_v4()
        ));
        previous.write(&before)?;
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
        storage::atomic_write(&journal_path, &serde_json::to_vec(&journal)?)?;
        self.player.stop();
        self.player.flush_listening_history();
        self.radio.cancel_sync();
        let result = self
            .db
            .restore_data_backup_marked(&backup.database, Some(&operation), || {
                self.radio.store()?.restore_user_backup(&radio)?;
                writer.save(&settings)?;
                Ok(())
            });
        if let Err(error) = result {
            let rollback_radio = self.radio.restore_user_backup(&previous.radio_bytes()?);
            let rollback_settings = writer.save(&previous.settings);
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
        }
        let cleanup = remove_journal(&journal_path);
        drop(writer);
        // The transaction already saved these settings. A second save would replace
        // the recovery copy with the newly restored configuration.
        self.install_settings(settings, serial);
        self.radio.notify_user_restored();
        cleanup.map_err(|error| {
            anyhow::anyhow!("数据已恢复，但清理恢复日志失败，请重启应用: {error}")
        })?;
        Ok(before)
    }
}
