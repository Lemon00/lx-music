//! Library commands shared by GTK, hotkeys and other application entry points.
use crate::core::{db::Db, models::MusicInfo, runtime_settings::RuntimeSettings};
use std::sync::Arc;

pub struct LibraryService {
    db: Arc<Db>,
    settings: Arc<RuntimeSettings>,
}

impl LibraryService {
    pub fn new(db: Arc<Db>, settings: Arc<RuntimeSettings>) -> Self {
        Self { db, settings }
    }

    pub fn add(&self, list: &str, music: &MusicInfo) -> anyhow::Result<()> {
        self.add_many(list, std::slice::from_ref(music))
    }

    pub fn add_many(&self, list: &str, musics: &[MusicInfo]) -> anyhow::Result<()> {
        let to_top = self.settings.read().list_add_location == "top";
        self.db.add_musics(list, musics, to_top)
    }

    pub(super) fn import_tracks(&self, list: &str, tracks: &mut [MusicInfo]) -> anyhow::Result<()> {
        let to_top = self.settings.read().list_add_location == "top";
        for (index, id) in self.db.add_musics_resolving_ids(list, tracks, to_top)? {
            tracks[index].id = id;
        }
        Ok(())
    }

    pub fn toggle_favorite(&self, music: &MusicInfo) -> anyhow::Result<bool> {
        let to_top = self.settings.read().list_add_location == "top";
        self.db.toggle_favorite(music, to_top)
    }

    pub fn move_music(
        &self,
        list_id: &str,
        music_id: &str,
        direction: crate::core::db::MoveDirection,
    ) -> anyhow::Result<bool> {
        self.db.move_music(list_id, music_id, direction)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::models::LIST_LOVE;

    #[test]
    fn cross_module_favorites_are_atomic_across_independent_services() {
        let fixture = crate::test_support::TestDb::new();
        let settings = Arc::new(RuntimeSettings::new(Default::default()));
        let first = LibraryService::new(fixture.db(), settings.clone());
        let second = LibraryService::new(
            Arc::new(Db::open(fixture.dir.join("test.sqlite")).unwrap()),
            settings,
        );
        let song = MusicInfo {
            id: "shared".into(),
            ..Default::default()
        };
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            for library in [&first, &second] {
                let song = &song;
                let barrier = &barrier;
                scope.spawn(move || {
                    for _ in 0..20 {
                        barrier.wait();
                        library.toggle_favorite(song).unwrap();
                    }
                });
            }
        });
        assert!(fixture.db().list_musics(LIST_LOVE).unwrap().is_empty());
    }
    #[test]
    fn concurrent_favorite_toggles_are_serialized() {
        let fixture = crate::test_support::TestDb::new();
        let library = LibraryService::new(
            fixture.db(),
            Arc::new(RuntimeSettings::new(Default::default())),
        );
        let song = MusicInfo {
            id: "concurrent".into(),
            ..Default::default()
        };
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    start.wait();
                    library.toggle_favorite(&song).unwrap();
                });
            }
        });
        assert_eq!(
            fixture.db().try_has_in_list(LIST_LOVE, &song.id).unwrap(),
            Some(false)
        );
    }
    #[test]
    fn favorite_commands_share_the_configured_insert_order() {
        let fixture = crate::test_support::TestDb::new();
        let settings = Arc::new(RuntimeSettings::new(
            crate::core::settings::Settings::default(),
        ));
        let library = LibraryService::new(fixture.db(), settings.clone());
        let song = |id: &str| MusicInfo {
            id: id.into(),
            name: id.into(),
            ..Default::default()
        };
        assert!(library.toggle_favorite(&song("one")).unwrap());
        settings.update(|settings| settings.list_add_location = "bottom".into());
        assert!(library.toggle_favorite(&song("two")).unwrap());
        assert_eq!(
            fixture
                .db()
                .list_musics(LIST_LOVE)
                .unwrap()
                .iter()
                .map(|song| song.id.as_str())
                .collect::<Vec<_>>(),
            ["one", "two"]
        );
        assert!(!library.toggle_favorite(&song("one")).unwrap());
    }
}
