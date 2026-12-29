use super::*;
use crossbeam_channel::Receiver;
use lx_music_core::{
    core::{
        db::Db,
        models::{Page, LIST_DEFAULT, LIST_DOWNLOAD, LIST_LOCAL, LIST_LOVE, LIST_TEMP},
        runtime_settings::{RuntimeHints, RuntimeSettings},
        settings::{LightweightMode, Settings, SettingsFile},
    },
    player::Player,
    source::SourceHub,
};
use ratatui::{backend::TestBackend, Terminal};
#[path = "../../../../tests/common/worker_saturation.rs"]
mod worker_saturation;

#[test]
fn saturated_pools_clear_frontend_loading_and_allow_retry() {
    worker_saturation::isolated(|| {
        with_app(|app, rx| {
            let saturated = worker_saturation::Saturation::new();
            app.refresh_library();
            assert!(!app.library_loading);
            app.refresh_playlist_songs();
            assert!(!app.playlist_loading);
            app.refresh_radio();
            assert!(!app.radio.loading);
            app.run_search("busy".into());
            assert!(!app.search_loading);
            app.fetch_boards();
            assert!(!app.board_loading);
            app.fetch_board_songs(Board {
                id: "busy".into(),
                name: "busy".into(),
                source: Source::Kw,
            });
            assert!(!app.board_loading);
            app.fetch_songlists();
            assert!(!app.songlist_loading);
            app.open_songlist_detail(OnlineSongList {
                id: "busy".into(),
                name: "busy".into(),
                author: String::new(),
                desc: String::new(),
                img: String::new(),
                source: Source::Kw,
                play_count: String::new(),
                total: 0,
            });
            assert!(!app.songlist_loading);
            app.execute_tool(lx_music_core::application::commands::Command::Toggle);
            assert!(!app.tool_busy);
            drop(saturated);
            app.refresh_playlist_songs();
            finish_load(app, rx);
            assert!(!app.playlist_songs.is_empty());
        })
    });
}

#[test]
fn radio_tool_navigation_opens_radio_tab() {
    with_app(|app, _| {
        app.on_tool_command_done(
            app.tool_generation,
            Ok(CommandOutcome::Navigate(Page::Radio)),
        );
        assert_eq!(app.tab, Tab::Radio);
    });
}

#[test]
fn startup_search_opens_terminal_results_for_the_selected_source() {
    with_app(|app, _| {
        assert_eq!(app.tab, Tab::Playlists);
        *app.state.navigation.search_text.lock() = "其他歌曲".into();
        *app.state.navigation.search_source.lock() = "local".into();
        app.state.request_search();
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut startup = App::new(app.state.clone(), tx, true);
        assert_eq!(startup.tab, Tab::Search);
        assert_eq!(startup.search_query, "其他歌曲");
        assert_eq!(
            SEARCH_SOURCES[startup.search_source_idx],
            Some(Source::Local)
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while startup.search_loading || startup.playlist_loading {
            startup.on_async(rx.recv_deadline(deadline).unwrap());
        }
        assert_eq!(startup.search_results.len(), 1);
        assert_eq!(startup.search_results[0].id, "favorite");
        let mut terminal = Terminal::new(TestBackend::new(40, 16)).unwrap();
        terminal
            .draw(|frame| crate::ui::draw(frame, &startup))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol.as_str())
            .collect();
        assert!(
            screen.contains("本 地") || screen.contains("本地"),
            "{screen}"
        );
    });
}

#[test]
fn clearing_terminal_search_discards_visible_and_pending_results() {
    with_app(|app, rx| {
        app.switch_tab(Tab::Search);
        app.search_source_idx = SEARCH_SOURCES
            .iter()
            .position(|s| *s == Some(Source::Local))
            .unwrap();
        search(app, "Artist");
        while app.search_loading {
            app.on_async(rx.recv_timeout(Duration::from_secs(5)).unwrap());
        }
        assert!(!app.search_results.is_empty());
        search(app, "其他歌曲");
        assert!(app.search_results.is_empty());
        search(app, "");
        assert!(!app.search_loading);
        loop {
            let msg = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let done = matches!(msg, AsyncMsg::SearchDone { .. });
            app.on_async(msg);
            if done {
                break;
            }
        }
        assert!(app.search_results.is_empty());
        assert_eq!(app.search_total, 0);
    });
}

fn with_app(test: impl FnOnce(&mut App, &Receiver<AsyncMsg>)) {
    // Concurrent tests can see the same Windows clock tick. Reserve a fresh
    // directory for each database before opening any SQLite connections.
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(Db::open(dir.path().join("test.sqlite")).unwrap());
    let songs: Vec<_> = (0..201)
        .map(|i| MusicInfo {
            id: format!("song-{i:03}"),
            name: format!("音乐 %_ {i:03}"),
            singer: "Artist".into(),
            album: "专辑".into(),
            song_id: Some(format!("sdk-{i}")),
            ..Default::default()
        })
        .collect();
    db.add_musics(LIST_DEFAULT, &songs, false).unwrap();
    db.add_musics(
        LIST_LOVE,
        &[MusicInfo {
            id: "favorite".into(),
            name: "其他歌曲".into(),
            ..Default::default()
        }],
        false,
    )
    .unwrap();
    let settings = Arc::new(RuntimeSettings::new(Settings::default()));
    let sources = Arc::new(SourceHub::new(db.clone(), settings.clone()));
    let player = Player::new(db.clone(), sources.clone(), settings.clone()).unwrap();
    let state = AppState::from_components(
        db,
        settings,
        sources,
        player,
        SettingsFile::new(dir.path().join("config.json")),
    );
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut app = App::new(state.clone(), tx, true);
    finish_load(&mut app, &rx);
    app.playlist_idx = app
        .playlists
        .iter()
        .position(|(pl, _)| pl.id == LIST_DEFAULT)
        .unwrap();
    app.refresh_playlist_songs();
    finish_load(&mut app, &rx);
    test(&mut app, &rx);
    finish_load(&mut app, &rx);
    state.player.shutdown();
}

fn finish_load(app: &mut App, rx: &Receiver<AsyncMsg>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.playlist_loading || app.library_loading {
        let msg = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
        app.on_async(msg);
    }
}

fn finish_tools(app: &mut App, rx: &Receiver<AsyncMsg>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.tool_busy || app.tools.as_ref().is_some_and(|view| view.loading) {
        app.on_async(
            rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap(),
        );
    }
}

#[test]
fn radio_catalog_switching_discards_stale_results_and_keeps_search_scoped() {
    use lx_music_core::radio::{RadioCategory, RadioPage, RadioStation};
    with_app(|app, rx| {
        let stations = [
            RadioStation {
                uuid: "cnr".into(),
                name: "CNR 中国之声".into(),
                country_code: "CN".into(),
                is_domestic: true,
                ..Default::default()
            },
            RadioStation {
                uuid: "bbc".into(),
                name: "BBC News".into(),
                country: "United Kingdom".into(),
                ..Default::default()
            },
        ];
        app.state
            .radio
            .store()
            .unwrap()
            .replace_synced(&stations, 1)
            .unwrap();
        app.tab = Tab::Radio;
        assert_eq!(app.radio.category(), RadioCategory::Domestic);
        app.refresh_radio();
        let old_generation = app.radio_gen.load(Ordering::Relaxed);
        app.radio.page = 3;
        app.handle_radio_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
        assert_eq!(app.radio.category(), RadioCategory::Foreign);
        assert_eq!(app.radio.page, 1);
        app.on_async(AsyncMsg::RadioLoaded {
            gen: old_generation,
            cat: RadioCategory::Domestic,
            group: "央广".into(),
            online: false,
            groups: Vec::new(),
            result: Ok(RadioPage {
                stations: vec![stations[0].clone()],
                total: 1,
                has_more: false,
            }),
        });
        assert!(app.radio.loading);
        let finish_radio = |app: &mut App| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while app.radio.loading {
                app.on_async(
                    rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                        .unwrap(),
                );
            }
        };
        finish_radio(app);
        assert_eq!(app.radio.stations[0].uuid, "bbc");
        app.radio.query = "CNR".into();
        app.refresh_radio();
        finish_radio(app);
        assert!(app.radio.stations.is_empty());
        app.radio.query.clear();
        for _ in 0..4 {
            app.handle_radio_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
        }
        finish_radio(app);
        assert_eq!(app.radio.category(), RadioCategory::Recommended);
        assert!(app.radio.stations.is_empty());
        for (width, height) in [(48, 16), (100, 30)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal.draw(|frame| crate::ui::draw(frame, app)).unwrap();
        }
    });
}

#[test]
fn command_tools_cancel_stale_results_and_require_history_clear_confirmation() {
    use lx_music_core::{
        application::commands::{ToolPage, ToolRequest},
        core::db::{HistoryOrder, ListeningRecord},
    };
    with_app(|app, rx| {
        app.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
        finish_tools(app, rx);
        assert!(app
            .tools
            .as_ref()
            .unwrap()
            .page
            .rows
            .iter()
            .any(|row| row.label == "最近播放"));
        let old = app.tool_generation;
        app.load_tools(ToolRequest::Palette("不存在".into()));
        app.on_async(AsyncMsg::ToolsDone {
            generation: old,
            result: Ok(ToolPage {
                title: "stale".into(),
                ..Default::default()
            }),
        });
        assert_ne!(app.tools.as_ref().unwrap().page.title, "stale");
        finish_tools(app, rx);
        app.state
            .db
            .record_listening(&ListeningRecord {
                session: "test".into(),
                epoch: app.state.db.history_epoch(),
                music: MusicInfo {
                    id: "history".into(),
                    ..Default::default()
                },
                heard_ms: 30_000,
                played_at: 1,
            })
            .unwrap();
        app.open_tools(ToolRequest::History(HistoryOrder::Recent, 1));
        finish_tools(app, rx);
        let view = app.tools.as_mut().unwrap();
        view.selected = view.page.rows.len() - 1;
        key(app, KeyCode::Enter);
        assert!(app.tools.as_ref().unwrap().confirmation.is_some());
        assert_eq!(
            app.state
                .db
                .listening_history(HistoryOrder::Recent, 1)
                .unwrap()
                .0
                .len(),
            1
        );
        let mut terminal = Terminal::new(TestBackend::new(48, 16)).unwrap();
        terminal.draw(|frame| crate::ui::draw(frame, app)).unwrap();
        key(app, KeyCode::Enter);
        finish_tools(app, rx);
        assert!(app
            .state
            .db
            .listening_history(HistoryOrder::Recent, 1)
            .unwrap()
            .0
            .is_empty());
        key(app, KeyCode::Esc);
        assert!(app.tools.is_none());
        app.on_async(AsyncMsg::ToolsDone {
            generation: old,
            result: Ok(ToolPage::default()),
        });
        assert!(app.tools.is_none());
    });
}

#[test]
fn queue_tools_save_and_reorder_the_selected_occurrence() {
    with_app(|app, rx| {
        let song = |id: &str| MusicInfo {
            id: id.into(),
            name: id.into(),
            ..Default::default()
        };
        app.state.player.enqueue_later(song("a"), false).unwrap();
        app.state.player.enqueue_later(song("b"), false).unwrap();
        let events = app.state.player.subscribe();
        key(app, KeyCode::Char('L'));
        key(app, KeyCode::Char('D'));
        app.on_player_event(events.recv_timeout(Duration::from_secs(5)).unwrap());
        assert_eq!(app.state.player.later_queue()[0].id, "b");
        key(app, KeyCode::Char('s'));
        key(app, KeyCode::Char('Q'));
        key(app, KeyCode::Enter);
        finish_tools(app, rx);
        let list = app
            .state
            .db
            .lists()
            .unwrap()
            .into_iter()
            .find(|list| list.name == "Q")
            .unwrap();
        assert_eq!(
            app.state
                .db
                .list_musics(&list.id)
                .unwrap()
                .iter()
                .map(|song| song.id.as_str())
                .collect::<Vec<_>>(),
            ["b", "a"]
        );
        let mut terminal = Terminal::new(TestBackend::new(48, 16)).unwrap();
        terminal.draw(|frame| crate::ui::draw(frame, app)).unwrap();
        key(app, KeyCode::Esc);
        assert!(app.queue_view.is_none());
    });
}

fn key(app: &mut App, code: KeyCode) {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
}

#[test]
fn repeated_seeks_coalesce_and_a_stopped_playback_rejects_the_pending_target() {
    with_app(|app, rx| {
        app.state
            .update_settings(|settings| settings.is_save_play_time = true);
        app.state.db.try_set_kv("playback_session_v1", r#"{
            "music":{"id":"song-000","name":"test","singer":"","album":"","source":"local","duration_ms":18000,"qualitys":[]},
            "list_id":"default","temporary":false,"position_ms":5000,"playing":false
        }"#).unwrap();
        assert!(app.state.player.restore_session(false).unwrap());
        let (_, generation) = app.state.player.current_request().unwrap();
        key(app, KeyCode::Right);
        key(app, KeyCode::Right);
        key(app, KeyCode::Right);
        assert_eq!(app.seek_target, Some((generation, 18000)));
        key(app, KeyCode::Left);
        assert_eq!(app.seek_target, Some((generation, 13000)));
        app.state.player.stop();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut replies = Vec::new();
        while app.seek_target.is_some() {
            let msg = rx.recv_deadline(deadline).unwrap();
            if let AsyncMsg::SeekDone { target, .. } = &msg {
                replies.push(target.1);
            }
            app.on_async(msg);
        }
        assert_eq!(replies, [10000, 13000]);
        assert!(!app.state.player.seek_generation(13000, generation));
        assert_ne!(app.state.player.position_ms(), 13000);
    });
}

#[test]
fn builtin_playlists_reject_delete_and_rename_without_false_success() {
    with_app(|app, _| {
        app.playlist_focus_right = false;
        let revision = app.state.db.revision();
        for id in [
            LIST_DEFAULT,
            LIST_LOCAL,
            LIST_LOVE,
            LIST_TEMP,
            LIST_DOWNLOAD,
        ] {
            app.playlist_idx = app
                .playlists
                .iter()
                .position(|(pl, _)| pl.id == id)
                .unwrap();
            key(app, KeyCode::Delete);
            assert_eq!(app.toast.as_ref().unwrap().0, "内置歌单不可删除");
            key(app, KeyCode::Char('r'));
            assert_eq!(app.input_mode, InputMode::Normal);
            assert!(app.state.db.remove_list(id).is_err());
        }
        assert!(app.state.db.remove_list("missing").is_err());
        assert_eq!(app.state.db.revision(), revision);
    });
}

#[test]
fn failed_board_switch_and_late_same_id_results_never_show_old_songs() {
    with_app(|app, _| {
        app.tab = Tab::Leaderboard;
        app.boards = ["one", "two"]
            .into_iter()
            .map(|name| Board {
                id: "same".into(),
                name: name.into(),
                source: Source::Local,
            })
            .collect();
        app.board_songs = app.playlist_songs[..2].to_vec();
        app.board_song_idx = 1;
        key(app, KeyCode::Down);
        assert!(app.board_songs.is_empty());
        assert_eq!(app.board_song_idx, 0);
        let old = app.board_gen.load(Ordering::Relaxed);
        key(app, KeyCode::Up);
        app.on_async(AsyncMsg::BoardSongsDone {
            gen: old,
            board_id: "same".into(),
            result: Ok(app.playlist_songs[..1].to_vec()),
        });
        assert!(app.board_loading && app.board_songs.is_empty());
        app.on_async(AsyncMsg::BoardSongsDone {
            gen: app.board_gen.load(Ordering::Relaxed),
            board_id: "same".into(),
            result: Err(anyhow::anyhow!("offline")),
        });
        assert!(!app.board_loading && app.board_songs.is_empty());
        assert!(app.toast.as_ref().unwrap().0.contains("offline"));
    });
}

#[test]
fn radio_paging_commits_only_on_success_and_category_switch_clears_stations() {
    with_app(|app, _| {
        app.tab = Tab::Radio;
        app.radio.stations = vec![Default::default(), Default::default()];
        app.radio.station_idx = 1;
        app.radio.has_more = true;
        let complete = |app: &mut App, result| {
            app.on_radio_loaded(
                app.radio_gen.load(Ordering::Relaxed),
                app.radio.category(),
                String::new(),
                false,
                vec![],
                result,
            )
        };
        key(app, KeyCode::PageDown);
        assert_eq!(app.radio.page, 1);
        complete(app, Err("offline".into()));
        assert_eq!(
            (
                app.radio.page,
                app.radio.station_idx,
                app.radio.stations.len()
            ),
            (1, 1, 2)
        );
        key(app, KeyCode::PageDown);
        complete(
            app,
            Ok(RadioPage {
                stations: vec![Default::default()],
                total: 51,
                has_more: false,
            }),
        );
        assert_eq!((app.radio.page, app.radio.station_idx), (2, 0));
        key(app, KeyCode::Char('c'));
        assert!(app.radio.stations.is_empty());
        complete(app, Err("offline".into()));
        assert!(app.radio.stations.is_empty() && !app.radio.has_more);
        assert_eq!(app.radio.total, 0);
    });
}

#[test]
fn hidden_library_ignores_changes_and_old_results_then_reloads_requested_list() {
    with_app(|app, rx| {
        app.refresh_library();
        let generation = app.library_generation;
        assert!(app.library_loading);
        app.on_async(AsyncMsg::LibraryChanged);
        assert_eq!(app.library_generation, generation);
        app.switch_tab(Tab::Search);
        app.on_async(AsyncMsg::LibraryChanged);
        assert!(!app.library_loading);
        app.on_async(AsyncMsg::LibraryLoaded {
            generation,
            revision: app.state.db.revision(),
            result: Ok(vec![]),
        });
        assert!(!app.playlists.is_empty());
        *app.state.navigation.current_list_id.lock() = LIST_LOVE.to_owned();
        app.on_tool_command_done(
            app.tool_generation,
            Ok(CommandOutcome::Navigate(Page::List)),
        );
        finish_load(app, rx);
        assert_eq!(app.playlists[app.playlist_idx].0.id, LIST_LOVE);
        assert_eq!(app.playlist_songs[0].id, "favorite");
    });
}

#[test]
fn only_visible_downloads_schedule_idle_peer_checks() {
    with_app(|app, _| {
        app.switch_tab(Tab::Downloads);
        let now = Instant::now();
        assert!(app.next_redraw(now, now).unwrap() <= Duration::from_secs(2));
        app.switch_tab(Tab::Search);
        assert_eq!(app.next_redraw(now, now), None);
    });
}

#[test]
fn download_progress_survives_inflight_reads_and_does_not_revive_paused_rows() {
    with_app(|app, rx| {
        let db = app.state.db.clone();
        let task = DownloadTask {
            id: "job".into(),
            music: app.playlist_songs[0].clone(),
            status: DownloadStatus::Run,
            status_text: "下载中".into(),
            downloaded: 0,
            total: 100,
            quality: Quality::Wav,
            save_path: "test.wav".into(),
        };
        db.save_download(&task).unwrap();
        app.on_async(AsyncMsg::DownloadsChanged);
        assert!(!app.download_loading);
        app.switch_tab(Tab::Downloads);
        let loaded = loop {
            let message = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            if matches!(message, AsyncMsg::DownloadsLoaded { .. }) {
                break message;
            }
            app.on_async(message);
        };
        let progress = |downloaded| AsyncMsg::DownloadProgress {
            id: "job".into(),
            downloaded,
            total: 100,
        };
        db.try_set_download_progress("job", 75, 100).unwrap();
        app.on_async(rx.recv_timeout(Duration::from_secs(5)).unwrap());
        app.on_async(loaded);
        assert_eq!(app.downloads[0].downloaded, 75);
        app.on_async(progress(80));
        assert_eq!(app.downloads[0].downloaded, 80);
        assert!(!app.download_loading);
        db.set_download_status("job", DownloadStatus::Pause, "暂停")
            .unwrap();
        app.on_async(AsyncMsg::DownloadsChanged);
        while app.download_loading {
            app.on_async(rx.recv_timeout(Duration::from_secs(5)).unwrap());
        }
        app.on_async(progress(99));
        assert_eq!(app.downloads[0].status, DownloadStatus::Pause);
        assert_eq!(app.downloads[0].downloaded, 75);
        app.switch_tab(Tab::Lyrics);
        assert!(app.download_progress.is_none());
    });
}

#[test]
fn song_viewport_tracks_selection_and_invalidates_favorites_on_mutation() {
    with_app(|app, _| {
        let mut terminal = Terminal::new(TestBackend::new(120, 32)).unwrap();
        app.playlist_song_idx = app.playlist_songs.len() - 1;
        Arc::make_mut(&mut app.playlist_songs)
            .last_mut()
            .unwrap()
            .name = "last-visible".into();
        let mut render = |app: &App| {
            terminal.draw(|frame| crate::ui::draw(frame, app)).unwrap();
            terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|cell| cell.symbol.as_str())
                .collect::<String>()
        };
        let last = app.playlist_songs.last().unwrap();
        let screen = render(app);
        assert!(screen.contains("last-visible"));
        assert!(!app.favorite_cache.borrow().favorites.contains(&last.id));
        assert!(app.favorite_cache.borrow().ids.len() < 32);
        app.state.db.toggle_favorite(last, false).unwrap();
        render(app);
        assert!(app.favorite_cache.borrow().favorites.contains(&last.id));
        app.playlist_song_idx = 0;
        assert!(!render(app).contains("last-visible"));
    });
}

fn offline_songlist() -> OnlineSongList {
    OnlineSongList {
        id: "same-id".into(),
        name: "offline".into(),
        author: String::new(),
        desc: String::new(),
        img: String::new(),
        source: Source::Local,
        play_count: String::new(),
        total: 201,
    }
}

fn songlist_result(app: &mut App, result: anyhow::Result<MusicPage>) {
    app.on_async(AsyncMsg::SongListDetailDone {
        gen: app.songlist_gen.load(Ordering::Relaxed),
        result,
    });
}

#[test]
fn closing_and_reopening_the_same_songlist_discards_late_results() {
    with_app(|app, _| {
        app.tab = Tab::SongList;
        app.songlists.push(offline_songlist());
        let grid_gen = app.songlist_gen.load(Ordering::Relaxed);
        key(app, KeyCode::Enter);
        let first = app.songlist_gen.load(Ordering::Relaxed);
        assert!(app.songlist_loading);
        key(app, KeyCode::Esc);
        assert!(app.active_songlist.is_none());
        assert!(!app.songlist_loading);
        let now = Instant::now();
        assert_eq!(app.next_redraw(now, now), None);
        key(app, KeyCode::Enter);
        app.on_async(AsyncMsg::SongListsDone {
            gen: grid_gen,
            result: Ok(Vec::new()),
        });
        app.on_async(AsyncMsg::SongListDetailDone {
            gen: first,
            result: Err(anyhow::anyhow!("stale")),
        });
        assert!(app.songlist_loading && app.toast.is_none());
        assert_eq!(app.songlists.len(), 1);
        songlist_result(
            app,
            Ok(MusicPage {
                songs: app.playlist_songs[..2].to_vec(),
                has_more: true,
            }),
        );
        key(app, KeyCode::Backspace);
        assert!(app.songlist_detail_songs.is_empty());
        assert_eq!(app.next_redraw(now, now), None);
        key(app, KeyCode::Char('1'));
        app.search_is_songlist = true;
        app.search_songlists.push(offline_songlist());
        key(app, KeyCode::Enter);
        assert_eq!(app.tab, Tab::SongList);
        key(app, KeyCode::Esc);
        assert_eq!(app.tab, Tab::Search);
        assert!(!app.songlist_loading);
    });
}

#[test]
fn empty_intermediate_pages_can_be_crossed_manually_without_auto_fetching() {
    with_app(|app, _| {
        app.tab = Tab::SongList;
        let songs = app.playlist_songs.clone();
        let empty = || {
            Ok(MusicPage {
                songs: vec![],
                has_more: true,
            })
        };
        app.open_songlist_detail(offline_songlist());
        songlist_result(app, empty());
        assert!(!app.songlist_loading && app.songlist_has_more);
        key(app, KeyCode::PageDown);
        assert_eq!(app.songlist_requested_page, 2);
        songlist_result(app, Ok(MusicPage::default()));
        assert!(!app.songlist_has_more);

        app.open_songlist_detail(offline_songlist());
        songlist_result(
            app,
            Ok(MusicPage {
                songs: songs[..100].to_vec(),
                has_more: true,
            }),
        );
        app.songlist_detail_idx = 59;
        key(app, KeyCode::Char('c'));
        songlist_result(app, empty());
        assert_eq!(
            (app.loaded_pages.count(), app.songlist_detail_idx),
            (100, 59)
        );
        assert!(!app.songlist_loading);
        key(app, KeyCode::PageDown);
        songlist_result(app, empty());
        assert!(!app.songlist_loading && app.songlist_has_more);
        key(app, KeyCode::PageDown);
        assert!(app.songlist_loading);
        assert_eq!(app.songlist_requested_page, 3);
        songlist_result(app, Err(anyhow::anyhow!("timeout")));
        key(app, KeyCode::Char('r'));
        assert_eq!(app.songlist_requested_page, 3);
        songlist_result(
            app,
            Ok(MusicPage {
                songs: songs[100..105].to_vec(),
                has_more: false,
            }),
        );
        assert_eq!((app.songlist_page, app.loaded_pages.count()), (3, 5));
        assert!(!app.songlist_has_more);
        key(app, KeyCode::PageUp);
        songlist_result(app, empty());
        key(app, KeyCode::PageUp);
        assert_eq!(app.songlist_requested_page, 1);
    });
}

#[test]
fn terminal_empty_append_closes_continuation_without_changing_selection() {
    with_app(|app, _| {
        app.tab = Tab::SongList;
        app.open_songlist_detail(offline_songlist());
        songlist_result(
            app,
            Ok(MusicPage {
                songs: app.playlist_songs[..100].to_vec(),
                has_more: true,
            }),
        );
        app.songlist_detail_idx = 73;
        key(app, KeyCode::Char('c'));
        songlist_result(app, Ok(MusicPage::default()));
        assert_eq!(
            (app.songlist_detail_idx, app.loaded_pages.count()),
            (73, 100)
        );
        assert_eq!(app.loaded_pages.next(), None);
        assert!(!app.songlist_has_more && !app.appending);
        key(app, KeyCode::Char('c'));
        key(app, KeyCode::PageDown);
        assert!(!app.songlist_loading);
    });
}

#[test]
fn songlist_pagination_retries_and_keeps_the_last_good_selection() {
    with_app(|app, _| {
        app.tab = Tab::SongList;
        app.open_songlist_detail(offline_songlist());
        let first_songs = app.playlist_songs[..2].to_vec();
        let first_page = || MusicPage {
            songs: first_songs.clone(),
            has_more: true,
        };
        songlist_result(app, Ok(first_page()));
        let old_cache = app.detail_cache.clone();
        key(app, KeyCode::Char('r'));
        assert!(!Arc::ptr_eq(&old_cache, &app.detail_cache));
        songlist_result(app, Ok(first_page()));
        let cache = app.detail_cache.clone();
        key(app, KeyCode::Down);
        key(app, KeyCode::PageDown);
        let requested = app.songlist_gen.load(Ordering::Relaxed);
        key(app, KeyCode::Char(']'));
        key(app, KeyCode::Enter);
        assert_eq!(app.songlist_gen.load(Ordering::Relaxed), requested);
        assert!(app.state.player.queue().is_empty());
        assert_eq!(app.songlist_requested_page, 2);
        songlist_result(app, Err(anyhow::anyhow!("offline")));
        assert_eq!((app.songlist_page, app.songlist_detail_idx), (1, 1));
        assert!(!app.songlist_loading && app.songlist_has_more);
        key(app, KeyCode::Char('r'));
        assert!(Arc::ptr_eq(&cache, &app.detail_cache));
        assert_eq!(app.songlist_requested_page, 2);
        assert!(app.songlist_loading);
        songlist_result(
            app,
            Ok(MusicPage {
                songs: app.playlist_songs[2..4].to_vec(),
                has_more: true,
            }),
        );
        assert_eq!((app.songlist_page, app.songlist_detail_idx), (2, 0));
        assert_eq!(app.songlist_detail_songs[0].id, "song-002");
        key(app, KeyCode::Char(']'));
        songlist_result(app, Ok(MusicPage::default()));
        assert_eq!(app.songlist_page, 2);
        assert!(!app.songlist_has_more);
        assert_eq!(app.songlist_detail_songs[0].id, "song-002");
        key(app, KeyCode::PageDown);
        assert!(!app.songlist_loading);
        key(app, KeyCode::PageUp);
        assert_eq!(app.songlist_requested_page, 1);
        songlist_result(app, Ok(first_page()));
        assert_eq!(app.songlist_page, 1);
        key(app, KeyCode::Char('['));
        assert!(!app.songlist_loading);
        key(app, KeyCode::Char(']'));
        key(app, KeyCode::Char('1'));
        assert!(!app.songlist_loading);
        key(app, KeyCode::Char('4'));
        assert_eq!(app.songlist_detail_songs[0].id, "song-000");
        assert!(!app.songlist_loading);
    });
}

fn search(app: &mut App, query: &str) {
    key(app, KeyCode::Char('/'));
    app.input_buf = query.into();
    key(app, KeyCode::Enter);
}

#[test]
fn playlist_search_is_literal_paged_and_clear_restores_whole_list() {
    with_app(|app, rx| {
        assert_eq!(app.playlist_songs.len(), 201);
        search(app, "%_");
        assert!(
            app.playlist_songs.is_empty(),
            "actions must not target the previous view"
        );
        finish_load(app, rx);
        assert_eq!(app.tab, Tab::Playlists);
        assert_eq!(app.playlist_songs.len(), 100);
        assert_eq!(app.playlist_songs[0].song_id.as_deref(), Some("sdk-0"));
        assert!(app.playlist_has_more);
        key(app, KeyCode::PageDown);
        finish_load(app, rx);
        assert_eq!(app.playlist_page, 2);
        assert_eq!(app.playlist_songs[0].id, "song-100");
        key(app, KeyCode::Char(']'));
        finish_load(app, rx);
        assert_eq!(app.playlist_songs.len(), 1);
        assert!(!app.playlist_has_more);
        key(app, KeyCode::PageDown);
        assert_eq!(app.playlist_page, 3);
        key(app, KeyCode::PageUp);
        finish_load(app, rx);
        assert_eq!(app.playlist_page, 2);
        key(app, KeyCode::Esc);
        finish_load(app, rx);
        assert_eq!(app.playlist_page, 1);
        assert!(app.playlist_query.is_empty());
        assert_eq!(app.playlist_songs.len(), 201);
    });
}

#[test]
fn stale_searches_cannot_overwrite_a_new_query_or_another_playlist() {
    with_app(|app, rx| {
        search(app, "Artist");
        let stale = app.playlist_gen.load(Ordering::Relaxed);
        search(app, "专辑");
        app.on_async(AsyncMsg::PlaylistSongsDone {
            gen: stale,
            result: Err(anyhow::anyhow!("old failure")),
        });
        assert!(app.playlist_loading);
        assert!(app.toast.is_none());
        finish_load(app, rx);
        assert_eq!(app.playlist_songs.len(), 100);
        let stale = app.playlist_gen.load(Ordering::Relaxed);
        app.playlist_idx = app
            .playlists
            .iter()
            .position(|(pl, _)| pl.id == LIST_LOVE)
            .unwrap();
        app.refresh_playlist_songs();
        app.on_async(AsyncMsg::PlaylistSongsDone {
            gen: stale,
            result: Ok(MusicPage::default()),
        });
        assert!(app.playlist_loading);
        finish_load(app, rx);
        assert!(app.playlist_query.is_empty());
        assert_eq!(app.playlist_songs[0].id, "favorite");
    });
}

#[test]
fn deleting_the_only_result_on_the_last_page_returns_to_previous_page() {
    with_app(|app, rx| {
        search(app, "音乐");
        finish_load(app, rx);
        for _ in 0..2 {
            key(app, KeyCode::PageDown);
            finish_load(app, rx);
        }
        key(app, KeyCode::Delete);
        finish_load(app, rx);
        assert_eq!(app.playlist_page, 2);
        assert_eq!(app.playlist_songs.len(), 100);
        assert!(!app.playlist_has_more);
        assert!(app.playlist_songs.iter().all(|song| song.id != "song-200"));
    });
}

#[test]
fn search_input_cancels_and_renders_in_narrow_terminals() {
    with_app(|app, rx| {
        search(app, "音乐");
        finish_load(app, rx);
        app.handle_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL));
        assert_eq!(app.input_mode, InputMode::PlaylistSearch);
        app.input_buf = "字".repeat(256);
        key(app, KeyCode::Char('x'));
        assert_eq!(app.input_buf.chars().count(), 256);
        for (width, height) in [(30, 12), (50, 20), (100, 30)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal.draw(|frame| crate::ui::draw(frame, app)).unwrap();
        }
        key(app, KeyCode::Esc);
        assert_eq!(app.playlist_query, "音乐");
        search(app, "missing");
        finish_load(app, rx);
        assert!(app.playlist_songs.is_empty());
        assert!(!app.playlist_has_more);
        app.switch_tab(Tab::Search);
        key(app, KeyCode::Char('/'));
        assert_eq!(app.input_mode, InputMode::SearchQuery);
    });
}

#[test]
fn idle_redraw_blocks_but_toasts_loading_and_spectrum_decay_finish() {
    with_app(|app, _| {
        let now = Instant::now();
        assert_eq!(app.next_redraw(now, now), None);
        app.toast = Some(("message".into(), now));
        assert_eq!(
            app.next_redraw(now, now + Duration::from_secs(1)),
            Some(Duration::from_secs(2))
        );
        app.toast = Some(("expired".into(), now - Duration::from_secs(4)));
        assert_eq!(app.next_redraw(now, now), Some(Duration::ZERO));
        app.on_tick();
        assert_eq!(app.next_redraw(now, now), None);
        app.tab = Tab::Search;
        app.search_loading = true;
        assert_eq!(
            app.next_redraw(now, now + Duration::from_millis(10)),
            Some(Duration::from_millis(55))
        );
        app.search_loading = false;
        app.fx.fx_enabled = true;
        app.spectrum = [1.0; 16];
        app.spectrum_peaks = [1.0; 16];
        assert!(app.next_redraw(now, now).is_some());
        for _ in 0..200 {
            app.on_tick();
        }
        assert_eq!(app.spectrum, [0.0; 16]);
        assert_eq!(app.spectrum_peaks, [0.0; 16]);
        assert_eq!(app.next_redraw(now, now), None);
    });
}

#[test]
fn leaving_lightweight_restores_session_fx_preference() {
    with_app(|app, _| {
        // --no-fx remains disabled across policy changes.
        app.state
            .update_settings(|s| s.lightweight_mode = LightweightMode::On);
        app.on_async(AsyncMsg::SettingsChanged);
        app.state
            .update_settings(|s| s.lightweight_mode = LightweightMode::Off);
        app.on_async(AsyncMsg::SettingsChanged);
        assert!(!app.fx.fx_enabled);

        app.toggle_fx();
        assert!(app.fx.fx_enabled);
        app.state
            .update_settings(|s| s.lightweight_mode = LightweightMode::On);
        app.on_async(AsyncMsg::SettingsChanged);
        assert!(!app.fx.fx_enabled);
        assert!(app.state.settings.read().is_show_animation);
        app.state
            .update_settings(|s| s.lightweight_mode = LightweightMode::Off);
        app.on_async(AsyncMsg::SettingsChanged);
        assert!(app.fx.fx_enabled);
    });
}

#[test]
fn lightweight_mode_disables_fx_and_slows_lyric_redraw_without_mutating_settings() {
    with_app(|app, _| {
        app.tab = Tab::Lyrics;
        assert_eq!(app.playing_redraw_ms(), 200);

        // Runtime force_lightweight (--lightweight) preserves persisted Off mode.
        app.state.set_hints(RuntimeHints {
            window_visible: true,
            in_tray: false,
            force_lightweight: true,
        });
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut lw_app = App::new(app.state.clone(), tx, false);
        lw_app.tab = Tab::Lyrics;
        assert!(!lw_app.fx.fx_enabled);
        assert_eq!(lw_app.playing_redraw_ms(), 1000);
        lw_app.toggle_fx();
        assert!(!lw_app.fx.fx_enabled);
        assert!(lw_app.toast.is_some());
        assert_eq!(
            app.state.settings.read().lightweight_mode,
            LightweightMode::Off
        );

        // Switching settings to LightweightMode::On disables already-active FX.
        app.state.set_hints(RuntimeHints::default());
        app.fx.fx_enabled = true;
        app.state
            .update_settings(|s| s.lightweight_mode = LightweightMode::On);
        app.on_async(AsyncMsg::SettingsChanged);
        assert!(!app.fx.fx_enabled);
        assert_eq!(app.playing_redraw_ms(), 1000);
    });
}

#[test]
fn append_retry_keeps_page_selection_and_plays_only_explicitly_loaded_rows() {
    with_app(|app, _| {
        app.tab = Tab::SongList;
        app.open_songlist_detail(offline_songlist());
        let songs = app.playlist_songs.clone();
        songlist_result(
            app,
            Ok(MusicPage {
                songs: songs[..100].to_vec(),
                has_more: true,
            }),
        );
        app.songlist_detail_idx = 98;
        key(app, KeyCode::Char('c'));
        let stale = app.songlist_gen.load(Ordering::Relaxed);
        key(app, KeyCode::Char('c'));
        assert_eq!(stale, app.songlist_gen.load(Ordering::Relaxed));
        songlist_result(app, Err(anyhow::anyhow!("offline")));
        assert_eq!(app.loaded_pages.count(), 100);
        key(app, KeyCode::Char('r'));
        songlist_result(
            app,
            Ok(MusicPage {
                songs: songs[100..200].to_vec(),
                has_more: true,
            }),
        );
        app.on_async(AsyncMsg::SongListDetailDone {
            gen: stale,
            result: Ok(MusicPage::default()),
        });
        key(app, KeyCode::Char('c'));
        assert_eq!(app.songlist_requested_page, 3);
        songlist_result(
            app,
            Ok(MusicPage {
                songs: songs[200..].to_vec(),
                has_more: false,
            }),
        );
        assert_eq!(app.songlist_detail_idx, 98);
        assert_eq!(app.loaded_pages.count(), 201);
        assert!(app.state.player.queue().is_empty());
        key(app, KeyCode::Enter);
        assert_eq!(app.state.player.queue_len(), 100);
        key(app, KeyCode::Char('g'));
        assert_eq!(app.state.player.queue_len(), 201);
        assert_eq!(app.state.player.queue()[100].id, "song-100");
        key(app, KeyCode::Esc);
        assert_eq!(app.loaded_pages.count(), 0);
    });
}

#[test]
fn folder_shortcuts_cancel_and_confirm_before_remembering() {
    with_app(|app, rx| {
        let dir = app.state.db.path().parent().unwrap().join("empty music");
        std::fs::create_dir(&dir).unwrap();
        for commit in [false, true] {
            app.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
            key(app, KeyCode::F(7));
            finish_tools(app, rx);
            for ch in dir.to_str().unwrap().chars() {
                key(app, KeyCode::Char(ch));
            }
            key(app, KeyCode::Enter);
            finish_tools(app, rx);
            assert!(app.tools.as_ref().unwrap().page.title.contains("新增 0"));
            key(app, KeyCode::Enter);
            assert!(app.tools.as_ref().unwrap().confirmation.is_some());
            assert!(app.state.db.music_folders().unwrap().is_empty());
            if commit {
                key(app, KeyCode::Enter);
                finish_tools(app, rx);
                assert_eq!(
                    app.state.db.music_folders().unwrap(),
                    [dir.canonicalize().unwrap()]
                );
                key(app, KeyCode::F(8));
                finish_tools(app, rx);
                assert!(app.tools.as_ref().unwrap().page.title.contains("旧根目录"));
                key(app, KeyCode::Enter);
                finish_tools(app, rx);
                assert!(app.tools.as_ref().unwrap().page.title.contains("新目录"));
            }
            key(app, KeyCode::Esc);
        }
    });
}

#[test]
fn source_event_refreshes_tui_guidance_without_starting_a_search() {
    with_app(|app, _| {
        use lx_music_core::source::PlaybackBlock;
        assert_eq!(app.playback_hint, Some(PlaybackBlock::Missing));
        app.state
            .sources
            .set_endpoint("https://example.invalid/api")
            .unwrap();
        app.on_async(AsyncMsg::SourceChanged);
        assert_eq!(app.playback_hint, Some(PlaybackBlock::HttpOnly));
        assert!(!app.search_loading && !app.songlist_loading);
    });
}

#[test]
fn radio_group_navigation_previews_until_confirmation() {
    with_app(|app, _| {
        app.tab = Tab::Radio;
        app.radio.focus_right = false;
        app.radio.groups = ["a", "b", "c"]
            .into_iter()
            .map(|name| lx_music_core::radio::RadioGroupSummary {
                name: name.into(),
                count: 1,
            })
            .collect();
        let before = app.radio_gen.load(Ordering::Relaxed);
        for c in ['j', 'j', 'k'] {
            app.handle_radio_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        assert_eq!(app.radio_gen.load(Ordering::Relaxed), before);
        assert_eq!(app.radio.active_group(), "a");
        app.handle_radio_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.radio.active_group(), "b");
        assert!(app.radio.focus_right);
        assert_eq!(app.radio_gen.load(Ordering::Relaxed), before + 1);
    });
}

#[test]
fn radio_custom_fields_are_editable_optional_and_cancel_safe() {
    with_app(|app, _| {
        app.tab = Tab::Radio;
        for (name, country, tags, icon) in [
            (
                "Custom One",
                "Canada",
                "talk,news",
                "http://127.0.0.1:9/icon",
            ),
            ("Custom Two", "", "", ""),
        ] {
            app.handle_radio_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
            for value in [name, "http://127.0.0.1:9/stream", country, tags, icon] {
                assert_ne!(app.input_mode, InputMode::Normal);
                app.input_buf = value.into();
                key(app, KeyCode::Enter);
            }
            assert_eq!(app.input_mode, InputMode::Normal);
            let result = app
                .state
                .radio
                .search(name, false, 1, 10, &|| false)
                .unwrap();
            let station = app
                .state
                .radio
                .store()
                .unwrap()
                .station(&result.stations[0].uuid)
                .unwrap()
                .unwrap();
            assert_eq!(
                station.country,
                if country.is_empty() {
                    "自定义"
                } else {
                    country
                }
            );
            assert_eq!(
                (station.tags.as_str(), station.favicon.as_str()),
                (tags, icon)
            );
            assert!(app.state.radio.is_favorite(&station.uuid));
        }
        app.handle_radio_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        for value in ["Cancelled Fixture", "http://127.0.0.1:9/stream"] {
            app.input_buf = value.into();
            key(app, KeyCode::Enter);
        }
        key(app, KeyCode::Esc);
        assert!(app
            .state
            .radio
            .search("Cancelled Fixture", false, 1, 10, &|| false)
            .unwrap()
            .stations
            .is_empty());
    });
}

#[test]
fn radio_preview_tracks_group_identity_across_refresh_and_late_replies() {
    with_app(|app, _| {
        app.tab = Tab::Radio;
        app.radio.focus_right = false;
        let groups = |names: &[&str]| {
            names
                .iter()
                .map(|name| RadioGroupSummary {
                    name: name.to_string(),
                    count: 1,
                })
                .collect::<Vec<_>>()
        };
        app.radio.groups = groups(&["a", "b", "c"]);
        let reply = |gen, group: &str, names: &[&str]| AsyncMsg::RadioLoaded {
            gen,
            cat: RadioCategory::Domestic,
            group: group.to_string(),
            online: false,
            groups: groups(names),
            result: Ok(RadioPage {
                stations: vec![lx_music_core::radio::RadioStation {
                    uuid: group.to_string(),
                    ..Default::default()
                }],
                total: 1,
                has_more: false,
            }),
        };
        app.refresh_radio();
        let first = app.radio_gen.load(Ordering::Relaxed);
        for c in ['j', 'j', 'k'] {
            key(app, KeyCode::Char(c));
        }
        assert_eq!(app.radio_gen.load(Ordering::Relaxed), first);
        assert_eq!(app.radio.preview_group, Some(1));
        app.on_async(reply(first, "a", &["c", "a", "b"]));
        assert_eq!(app.radio.active_group(), "a");
        assert_eq!(app.radio.preview_group, Some(2));
        app.refresh_radio(); // A library change also must not commit or discard the preview.
        assert_eq!(app.radio.preview_group, Some(2));
        key(app, KeyCode::Enter);
        let committed = app.radio_gen.load(Ordering::Relaxed);
        assert_eq!(committed, first + 2);
        assert!(app.radio.loading && app.radio.stations.is_empty());
        app.on_async(reply(committed - 1, "a", &["a"]));
        assert!(app.radio.loading && app.radio.stations.is_empty());
        app.on_async(reply(committed, "b", &["b", "c"]));
        app.on_async(reply(first, "a", &["a"]));
        assert_eq!(app.radio.active_group(), "b");
        assert_eq!(app.radio.stations[0].uuid, "b");
        key(app, KeyCode::Char('h'));
        key(app, KeyCode::Char('j'));
        app.refresh_radio();
        app.on_async(reply(committed + 1, "b", &["b", "another"]));
        assert_eq!(
            app.radio.preview_group, None,
            "removed group must not select its replacement"
        );
    });
}
