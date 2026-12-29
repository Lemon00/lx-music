//! Exercise the public controls used by GTK, the TUI and remote playback.
//! A command channel replaces the audio device, and a controlled resolver feeds
//! local WAVE responses through the real stream decoder and load acknowledgement.
use super::*;
use crate::core::{models::Quality, settings::Settings};
use crate::test_support::{with_deadlock_timeout, TestDb};
use crossbeam_channel::Receiver;

const WAIT: Duration = Duration::from_secs(3);
type TrackLoadReply = StdSender<Result<(Option<Duration>, u64), String>>;
type TrackLoad = (u64, u64, TrackLoadReply);

#[test]
fn delayed_external_play_preserves_audio_generation_and_yields_to_controls() {
    with_deadlock_timeout(|| {
        let f = Fixture::new();
        f.player.play_music(MusicInfo {
            id: "current".into(),
            ..Default::default()
        });
        let (_, _, reply) = f.next_track_load();
        reply.send(Ok((Some(Duration::from_secs(60)), 0))).unwrap();
        f.wait_workers();
        let audio_generation = f.player.load_gen.load(Ordering::Relaxed);
        let first = f.player.reserve_external_play();
        assert_eq!(f.player.load_gen.load(Ordering::Relaxed), audio_generation);
        let second = f.player.reserve_external_play();
        assert!(!f.player.play_external_if_current(
            first,
            MusicInfo {
                id: "old".into(),
                ..Default::default()
            }
        ));
        f.player.pause();
        assert!(!f.player.play_external_if_current(
            second,
            MusicInfo {
                id: "late".into(),
                ..Default::default()
            }
        ));
        assert_eq!(f.player.current().unwrap().id, "current");
        f.drain();
        let newest = f.player.reserve_external_play();
        assert!(f.player.play_external_if_current(
            newest,
            MusicInfo {
                id: "scheme".into(),
                ..Default::default()
            }
        ));
        assert_eq!(f.player.current().unwrap().id, "scheme");
        let (_, _, reply) = f.next_track_load();
        f.player.stop();
        let _ = reply.send(Ok((None, 0)));
    });
}

#[test]
fn saturated_queue_clears_track_and_radio_loading_and_allows_retry() {
    with_deadlock_timeout(|| {
        let f = Fixture::new();
        let saturated = crate::core::worker::saturate_for_test();
        let music = MusicInfo {
            id: "busy-track".into(),
            ..Default::default()
        };
        f.player.play_list("busy-list", Arc::from([music]), 0);
        assert!(
            !f.player.is_loading(),
            "rejected track must leave loading state"
        );
        assert!(!f.player.is_playing());
        assert!(!f.player.desired_playing.load(Ordering::Relaxed));
        assert!(
            f.player.load_error.lock().is_none(),
            "pool pressure must not auto-skip songs"
        );
        assert_eq!(f.player.current().unwrap().id, "busy-track");
        f.player.play_radio(station("busy-radio"), Vec::new());
        assert!(
            !f.player.is_loading(),
            "rejected radio must leave loading state"
        );
        assert!(!f.player.desired_playing.load(Ordering::Relaxed));
        assert_eq!(f.player.current_radio().unwrap().uuid, "busy-radio");
        drop(saturated);
        f.player.toggle();
        let resolution = f.next_resolution("busy-radio");
        f.player.stop();
        resolution.reply.send(Vec::new()).unwrap();
    });
}

#[test]
fn saturated_output_reload_preserves_position_and_rejects_playing_intent() {
    with_deadlock_timeout(|| {
        let f = Fixture::new();
        f.player.play_music(MusicInfo {
            id: "busy-output".into(),
            duration_ms: 60_000,
            ..Default::default()
        });
        let (_, _, reply) = f.next_track_load();
        reply.send(Ok((Some(Duration::from_secs(60)), 0))).unwrap();
        f.wait_workers();
        f.player.pause();
        f.player.paused_at_ms.store(23_000, Ordering::Relaxed);
        f.player.resume();
        f.drain();
        let saturated = crate::core::worker::saturate_for_test();
        let mut settings = f.player.settings.snapshot();
        settings.output_device = "alternate output".into();
        f.player.apply_playback_settings(&settings);
        assert!(!f.player.is_loading());
        assert!(!f.player.is_playing());
        assert!(!f.player.desired_playing.load(Ordering::Relaxed));
        assert!(f.player.position_ms() >= 23_000);
        assert!(f.player.load_error.lock().is_none());
        drop(saturated);
        f.player.resume();
        let (_, start, reply) = f.next_track_load();
        assert!(start >= 23_000);
        reply
            .send(Ok((Some(Duration::from_secs(60)), start)))
            .unwrap();
        f.wait_workers();
        assert!(f.player.is_playing());
    });
}

struct Resources;
impl MediaResources for Resources {
    fn playable(&self, _: &MusicInfo, _: Quality, _: &dyn Fn() -> bool) -> Result<String, String> {
        Ok("test-device.wav".into())
    }
    fn lyric(&self, _: &MusicInfo) -> anyhow::Result<LyricInfo> {
        Ok(LyricInfo::default())
    }
}

struct Resolution {
    station: String,
    reply: StdSender<Vec<ResolvedStream>>,
}

struct PendingLive {
    generation: u64,
    source: stream::LiveAudioSource,
    reply: StdSender<Result<(), String>>,
}

struct Fixture {
    player: Arc<Player>,
    commands: mpsc::Receiver<AudioCmd>,
    events: Receiver<PlayerEvent>,
    resolutions: mpsc::Receiver<Resolution>,
    source: Mutex<Option<stream::LiveAudioSource>>,
    _db: TestDb,
}

impl Fixture {
    fn new() -> Self {
        let db = TestDb::new();
        let player = Player::unstarted(
            db.db(),
            Arc::new(Resources),
            Arc::new(RuntimeSettings::new(Settings::default())),
        );
        let (tx, commands) = mpsc::channel();
        *player.audio.lock() = Some(tx);
        let (tx, resolutions) = mpsc::channel();
        player.set_radio_hooks(
            Arc::new(move |station| {
                let (reply, result) = mpsc::channel();
                tx.send(Resolution {
                    station: station.uuid.clone(),
                    reply,
                })
                .unwrap();
                result
                    .recv_timeout(WAIT)
                    .expect("test must release the resolver")
            }),
            Arc::new(|_| {}),
        );
        let events = player.subscribe();
        Self {
            player,
            commands,
            events,
            resolutions,
            source: Mutex::new(None),
            _db: db,
        }
    }

    fn start_radio(&self) -> Resolution {
        self.player
            .play_radio(station("one"), vec![station("one"), station("two")]);
        self.next_resolution("one")
    }

    fn next_resolution(&self, station: &str) -> Resolution {
        let request = self
            .resolutions
            .recv_timeout(WAIT)
            .expect("radio did not resolve");
        assert_eq!(request.station, station);
        assert!(self.player.is_loading());
        request
    }

    fn decode(&self, resolution: Resolution) -> PendingLive {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/live.wav", server.server_addr());
        let response = std::thread::spawn(move || {
            let request = server
                .recv_timeout(WAIT)
                .unwrap()
                .expect("missing stream request");
            request
                .respond(
                    tiny_http::Response::from_data(crate::test_support::wav()).with_header(
                        tiny_http::Header::from_bytes("Content-Type", "audio/wav").unwrap(),
                    ),
                )
                .unwrap();
        });
        resolution
            .reply
            .send(vec![ResolvedStream {
                url,
                kind: StreamKind::Progressive,
            }])
            .unwrap();
        let pending = loop {
            match self
                .commands
                .recv_timeout(WAIT)
                .expect("decoder did not reach audio device")
            {
                AudioCmd::PlayLive {
                    generation,
                    source,
                    reply,
                    ..
                } => {
                    break PendingLive {
                        generation,
                        source,
                        reply,
                    };
                }
                AudioCmd::Stop | AudioCmd::ControlWake => {}
                _ => panic!("unexpected command during radio connection"),
            }
        };
        response.join().unwrap();
        pending
    }

    fn acknowledge(&self, pending: PendingLive) -> u64 {
        let generation = pending.generation;
        *self.source.lock() = Some(pending.source);
        pending.reply.send(Ok(())).unwrap();
        loop {
            match self
                .events
                .recv_timeout(WAIT)
                .expect("missing playback acknowledgement")
            {
                PlayerEvent::Play => break,
                PlayerEvent::LoadFailed => panic!("{}", self.player.status()),
                _ => {}
            }
        }
        assert!(self.player.is_loaded());
        assert!(self.player.is_playing());
        assert!(!self.player.is_loading());
        generation
    }

    fn connect(&self, request: Resolution) -> u64 {
        self.acknowledge(self.decode(request))
    }

    fn drain(&self) {
        self.commands.try_iter().for_each(drop);
        self.events.try_iter().for_each(drop);
    }

    fn next_track_load(&self) -> TrackLoad {
        loop {
            match self
                .commands
                .recv_timeout(WAIT)
                .expect("missing track load")
            {
                AudioCmd::Play {
                    generation,
                    start_ms,
                    reply,
                    ..
                } => return (generation, start_ms, reply),
                AudioCmd::Stop | AudioCmd::ControlWake | AudioCmd::ResetOutput => {}
                _ => panic!("unexpected command during track load"),
            }
        }
    }

    fn expect_disconnected(&self, paused: bool, generation: u64) {
        assert!(matches!(
            self.commands.recv_timeout(WAIT).unwrap(),
            AudioCmd::Stop
        ));
        self.source.lock().take();
        assert!(!self.player.is_playing());
        assert!(!self.player.is_loaded());
        assert!(!self.player.is_loading());
        assert!(!self.player.is_buffering());
        assert!(!self.player.desired_playing.load(Ordering::Relaxed));
        assert!(self.player.load_gen.load(Ordering::Relaxed) > generation);
        assert!(self.events.try_iter().any(|event| if paused {
            matches!(event, PlayerEvent::Pause)
        } else {
            matches!(event, PlayerEvent::Stop)
        }));
        let snapshot = self.player.now_playing_snapshot();
        assert!(snapshot.is_live);
        assert!(!snapshot.can_seek);
        assert!(!snapshot.is_playing);
        assert_eq!(snapshot.station.unwrap().uuid, "one");
    }

    fn wait_workers(&self) {
        // The fixture is the sole long-lived owner: resolver/ack workers each
        // hold an Arc until their generation check and state update complete.
        let deadline = Instant::now() + WAIT;
        while Arc::strong_count(&self.player) != 1 {
            assert!(Instant::now() < deadline, "playback worker did not return");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.player.shutdown();
    }
}

fn station(id: &str) -> RadioStation {
    RadioStation {
        uuid: id.into(),
        name: format!("Station {id}"),
        ..Default::default()
    }
}

#[test]
fn radio_recent_requires_a_successful_current_audio_ack() {
    with_deadlock_timeout(|| {
        let f = Fixture::new();
        let (tx, rx) = mpsc::channel();
        *f.player.on_radio_played.lock() = Some(Arc::new(move |station| {
            tx.send(station.uuid.clone()).unwrap()
        }));
        f.start_radio().reply.send(Vec::new()).unwrap();
        f.wait_workers();
        assert!(rx.try_recv().is_err());
        f.drain();
        let pending = f.decode(f.start_radio());
        f.player.stop();
        let _ = pending.reply.send(Ok(()));
        f.wait_workers();
        assert!(rx.try_recv().is_err());
        f.drain();
        let pending = f.decode(f.start_radio());
        assert!(rx.try_recv().is_err());
        f.acknowledge(pending);
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), "one");
        assert!(rx.try_recv().is_err());
    });
}

#[test]
fn radio_playing_toggle_disconnects_and_preserves_song_queue() {
    with_deadlock_timeout(|| {
        let f = Fixture::new();
        let songs: Arc<[MusicInfo]> = vec![MusicInfo {
            id: "song".into(),
            ..Default::default()
        }]
        .into();
        *f.player.queue.lock() = songs.clone().into();
        let generation = f.connect(f.start_radio());
        f.drain();
        f.player.toggle();
        f.expect_disconnected(true, generation);
        assert!(Arc::ptr_eq(&songs, &f.player.queue()));
        assert!(f.player.current().is_none());
    });
}

#[test]
fn radio_loading_toggle_cancels_and_ignores_late_resolution() {
    with_deadlock_timeout(|| {
        let f = Fixture::new();
        let request = f.start_radio();
        let generation = f.player.load_gen.load(Ordering::Relaxed);
        f.drain();
        f.player.toggle();
        f.expect_disconnected(true, generation);
        let status = f.player.status();
        request.reply.send(Vec::new()).unwrap();
        f.wait_workers();
        assert_eq!(f.player.status(), status);
        assert!(f.commands.try_recv().is_err());
        assert!(f.events.try_recv().is_err());
    });
}

fn reconnect(restart: fn(&Arc<Player>)) {
    for state in ["paused", "stopped", "failed", "ended"] {
        let f = Fixture::new();
        let generation = f.connect(f.start_radio());
        match state {
            "paused" => f.player.pause(),
            "stopped" => f.player.stop(),
            "failed" => {
                f.player
                    .report_load_error(generation, "fixture disconnect".into());
                f.player.advance_playback(None);
            }
            "ended" => f.player.advance_playback(Some(generation)),
            _ => unreachable!(),
        }
        assert!(!f.player.is_playing(), "{state}");
        f.drain();
        restart(&f.player);
        let next_generation = f.connect(f.next_resolution("one"));
        assert!(next_generation > generation, "{state}");
        assert_eq!(f.player.current_radio().unwrap().uuid, "one");
    }
}

#[test]
fn radio_toggle_reconnects_after_pause_stop_failure_and_end() {
    with_deadlock_timeout(|| reconnect(Player::toggle));
}

#[test]
fn radio_resume_reconnects_after_pause_stop_failure_and_end() {
    with_deadlock_timeout(|| reconnect(Player::resume));
}

#[test]
fn radio_late_audio_ack_cannot_restart_after_toggle_stop_or_shutdown() {
    with_deadlock_timeout(|| {
        for action in ["toggle", "stop", "shutdown"] {
            let f = Fixture::new();
            let pending = f.decode(f.start_radio());
            f.drain();
            match action {
                "toggle" => f.player.toggle(),
                "stop" => f.player.stop(),
                "shutdown" => f.player.shutdown(),
                _ => unreachable!(),
            }
            f.expect_disconnected(action == "toggle", pending.generation);
            let status = f.player.status();
            pending.reply.send(Ok(())).unwrap();
            f.wait_workers();
            assert!(!f.player.is_playing(), "{action}");
            assert!(!f.player.is_loaded(), "{action}");
            assert_eq!(f.player.status(), status, "{action}");
            assert!(f.events.try_recv().is_err(), "{action}");
        }
    });
}

#[test]
fn radio_repeated_toggles_and_station_switches_cancel_old_loads() {
    with_deadlock_timeout(|| {
        let f = Fixture::new();
        let mut request = f.start_radio();
        for _ in 0..4 {
            f.player.toggle();
            request.reply.send(Vec::new()).unwrap();
            f.wait_workers();
            f.player.toggle();
            request = f.next_resolution("one");
        }
        f.player.next();
        let second = f.next_resolution("two");
        request.reply.send(Vec::new()).unwrap();
        f.player.prev();
        let first = f.next_resolution("one");
        second.reply.send(Vec::new()).unwrap();
        f.connect(first);
        f.wait_workers();
        assert_eq!(f.player.current_radio().unwrap().uuid, "one");
        assert!(f.player.is_playing());
        f.drain();
        f.player.toggle();
        assert!(!f.player.is_playing());
    });
}

#[test]
fn radio_resume_while_playing_or_loading_is_idempotent() {
    with_deadlock_timeout(|| {
        let f = Fixture::new();
        let request = f.start_radio();
        let generation = f.player.load_gen.load(Ordering::Relaxed);
        f.drain();
        f.player.resume();
        assert!(f.player.is_loading());
        assert_eq!(f.player.load_gen.load(Ordering::Relaxed), generation);
        assert!(f.commands.try_recv().is_err());
        assert!(f.resolutions.try_recv().is_err());
        f.connect(request);
        f.drain();
        f.player.resume();
        assert!(f.player.is_playing());
        assert_eq!(f.player.load_gen.load(Ordering::Relaxed), generation);
        assert!(f.commands.try_recv().is_err());
        assert!(f.resolutions.try_recv().is_err());
    });
}

#[test]
fn track_toggle_pauses_and_resumes_without_reloading() {
    with_deadlock_timeout(|| {
        let f = Fixture::new();
        f.player.play_music(MusicInfo {
            id: "song".into(),
            ..Default::default()
        });
        let generation = loop {
            match f.commands.recv_timeout(WAIT).unwrap() {
                AudioCmd::Play {
                    generation, reply, ..
                } => {
                    reply.send(Ok((Some(Duration::from_secs(60)), 0))).unwrap();
                    break generation;
                }
                AudioCmd::Stop | AudioCmd::ControlWake => {}
                _ => panic!("unexpected track load command"),
            }
        };
        f.wait_workers();
        assert!(f.player.is_playing());
        f.drain();
        f.player.toggle();
        assert!(matches!(
            f.commands.recv_timeout(WAIT).unwrap(),
            AudioCmd::Pause
        ));
        assert!(!f.player.is_playing());
        assert!(f.player.is_loaded());
        assert!(f.events.try_iter().any(|e| matches!(e, PlayerEvent::Pause)));
        f.player.toggle();
        assert!(matches!(
            f.commands.recv_timeout(WAIT).unwrap(),
            AudioCmd::Resume
        ));
        assert!(f.player.is_playing());
        assert!(f.events.try_iter().any(|e| matches!(e, PlayerEvent::Play)));
        assert_eq!(f.player.load_gen.load(Ordering::Relaxed), generation);
    });
}

#[test]
fn radio_simultaneous_toggles_serialize_pause_then_reconnect() {
    with_deadlock_timeout(|| {
        let f = Fixture::new();
        let generation = f.connect(f.start_radio());
        f.drain();
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    start.wait();
                    f.player.toggle();
                });
            }
        });
        let request = f.next_resolution("one");
        assert_eq!(
            f.events
                .try_iter()
                .filter(|event| matches!(event, PlayerEvent::Pause))
                .count(),
            1
        );
        assert!(f.connect(request) > generation);
        f.wait_workers();
        assert!(f.resolutions.try_recv().is_err());
        assert!(f.player.is_playing());
    });
}

#[test]
fn radio_shutdown_ignores_late_controls_and_resolver_results() {
    with_deadlock_timeout(|| {
        let f = Fixture::new();
        let request = f.start_radio();
        f.player.shutdown();
        f.drain();
        let generation = f.player.load_gen.load(Ordering::Relaxed);
        f.player.toggle();
        f.player.resume();
        f.player.pause();
        f.player.stop();
        f.player.play_radio(station("two"), Vec::new());
        request.reply.send(Vec::new()).unwrap();
        f.wait_workers();
        assert_eq!(f.player.load_gen.load(Ordering::Relaxed), generation);
        assert_eq!(f.player.current_radio().unwrap().uuid, "one");
        assert!(!f.player.is_playing());
        assert!(!f.player.is_loading());
        assert!(f.commands.try_recv().is_err());
        assert!(f.events.try_recv().is_err());
        assert!(f.resolutions.try_recv().is_err());
    });
}

#[test]
fn output_change_retains_paused_track_position_and_late_acknowledgement() {
    with_deadlock_timeout(|| {
        let f = Fixture::new();
        f.player.play_music(MusicInfo {
            id: "paused-output".into(),
            duration_ms: 60_000,
            ..Default::default()
        });
        loop {
            if let AudioCmd::Play { reply, .. } = f.commands.recv_timeout(WAIT).unwrap() {
                reply.send(Ok((Some(Duration::from_secs(60)), 0))).unwrap();
                break;
            }
        }
        f.wait_workers();
        f.player.pause();
        f.player.paused_at_ms.store(23_000, Ordering::Relaxed);
        f.drain();
        let mut settings = f.player.settings.snapshot();
        settings.output_device = "alternate output".into();
        f.player.apply_playback_settings(&settings);
        assert!(!f.player.desired_playing.load(Ordering::Relaxed));
        assert!(matches!(
            f.commands.recv_timeout(WAIT).unwrap(),
            AudioCmd::ResetOutput
        ));
        loop {
            if let AudioCmd::Play {
                start_ms, reply, ..
            } = f.commands.recv_timeout(WAIT).unwrap()
            {
                assert_eq!(start_ms, 23_000);
                reply
                    .send(Ok((Some(Duration::from_secs(60)), start_ms)))
                    .unwrap();
                break;
            }
        }
        f.wait_workers();
        assert!(!f.player.is_playing());
        assert!(f.player.is_loaded());
        assert_eq!(f.player.position_ms(), 23_000);
        assert!(!f
            .events
            .try_iter()
            .any(|event| matches!(event, PlayerEvent::Play)));
        f.player.resume();
        assert!(f.player.is_playing());
    });
}

#[test]
fn paused_radio_route_and_device_changes_preserve_pause_and_reject_stale_updates() {
    with_deadlock_timeout(|| {
        let f = Fixture::new();
        let generation = f.connect(f.start_radio());
        assert!(f._db.db().get_kv("radio_route:one").is_none());
        f.player.update_radio_route(generation, 0, 1, "播放稳定");
        f.player.pause();
        f.wait_workers();
        let routes = f.player.radio_routes();
        assert_eq!(routes.phase, "已暂停");
        assert_eq!(routes.candidates.len(), 1);
        let preferred = f._db.db().get_kv("radio_route:one").unwrap();
        assert_eq!(preferred, routes.candidates[0].url);
        f.player.update_radio_route(generation, 0, 99, "已连接");
        assert_eq!(f.player.radio_routes().phase, "已暂停");
        assert!(f.player.select_radio_route("one", generation, 0).is_err());
        f.player
            .select_radio_route("one", routes.generation, 0)
            .unwrap();
        let mut settings = f.player.settings.snapshot();
        settings.output_device = "new output".into();
        f.player.apply_playback_settings(&settings);
        assert!(!f.player.is_playing());
        assert!(!f.player.is_loading());
        assert!(f.resolutions.try_recv().is_err());
        assert_eq!(f._db.db().get_kv("radio_route:one").unwrap(), preferred);
    });
}

#[test]
fn successful_radio_preference_is_tried_before_default_route() {
    with_deadlock_timeout(|| {
        let f = Fixture::new();
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let preferred = format!("http://{}/preferred.wav", server.server_addr());
        let fallback = format!("http://{}/default.wav", server.server_addr());
        let response = std::thread::spawn(move || {
            let request = server.recv_timeout(WAIT).unwrap().unwrap();
            assert_eq!(request.url(), "/preferred.wav");
            request
                .respond(tiny_http::Response::from_data(crate::test_support::wav()))
                .unwrap();
        });
        f._db
            .db()
            .try_set_kv("radio_route:one", &preferred)
            .unwrap();
        let request = f.start_radio();
        request
            .reply
            .send(vec![
                ResolvedStream {
                    url: fallback,
                    kind: StreamKind::Progressive,
                },
                ResolvedStream {
                    url: preferred.clone(),
                    kind: StreamKind::Progressive,
                },
            ])
            .unwrap();
        loop {
            if let AudioCmd::PlayLive {
                generation,
                source,
                reply,
                ..
            } = f.commands.recv_timeout(WAIT).unwrap()
            {
                f.acknowledge(PendingLive {
                    generation,
                    source,
                    reply,
                });
                break;
            }
        }
        response.join().unwrap();
        assert_eq!(f.player.radio_routes().candidates[0].url, preferred);
        f.player.pause();
        f.wait_workers();
    });
}

#[test]
fn radio_retry_command_reconnects_without_holding_station_mutex() {
    with_deadlock_timeout(|| {
        let f = Fixture::new();
        let first = f.connect(f.start_radio());
        f.player.retry_current().unwrap();
        let request = f.next_resolution("one");
        let second = f.connect(request);
        assert!(second > first);
        f.player.report_load_error(second, "network failure".into());
        assert!(f
            .events
            .try_iter()
            .any(|event| matches!(event, PlayerEvent::LoadFailed)));
        let routes = f.player.radio_routes();
        assert_eq!(routes.phase, "连接失败");
        f.player
            .select_radio_route("one", routes.generation, 0)
            .unwrap();
        let request = f.next_resolution("one");
        assert!(f.connect(request) > second);
        f.player.stop();
        let routes = f.player.radio_routes();
        f.player
            .select_radio_route("one", routes.generation, 0)
            .unwrap();
        assert!(!f.player.is_loading());
        f.player.pause();
        f.wait_workers();
    });
}

#[test]
fn review_default_output_change_reloads_paused_track_and_ignores_stale_notifications() {
    with_deadlock_timeout(|| {
        let f = Fixture::new();
        f.player.play_music(MusicInfo {
            id: "song".into(),
            ..Default::default()
        });
        let (generation, _, reply) = f.next_track_load();
        reply
            .send(Ok((Some(Duration::from_secs(60)), 21_000)))
            .unwrap();
        f.wait_workers();
        f.player.pause();
        let position = f.player.position_ms();
        f.drain();
        f.player.default_output_changed(generation + 1);
        assert!(f.commands.try_recv().is_err());
        f.player.default_output_changed(generation);
        let (replacement, start_ms, reply) = f.next_track_load();
        assert!(replacement > generation);
        assert_eq!(start_ms, position);
        f.player.output_failed(generation);
        f.player.default_output_changed(generation);
        assert!(f.commands.try_recv().is_err());
        reply
            .send(Ok((Some(Duration::from_secs(60)), start_ms)))
            .unwrap();
        f.wait_workers();
        assert!(f.player.is_loaded());
        assert!(!f.player.is_playing());
        assert_eq!(f.player.position_ms(), position);
        assert!(!f
            .events
            .try_iter()
            .any(|event| matches!(event, PlayerEvent::Play)));

        let mut settings = f.player.settings.snapshot();
        settings.output_device = "explicit device".into();
        f.player.apply_playback_settings(&settings);
        let (generation, start_ms, reply) = f.next_track_load();
        reply
            .send(Ok((Some(Duration::from_secs(60)), start_ms)))
            .unwrap();
        f.wait_workers();
        f.drain();
        f.player.default_output_changed(generation);
        assert!(f.commands.try_recv().is_err());
        assert_eq!(f.player.position_ms(), position);
    });
}

#[test]
fn review_repeated_output_changes_revoke_pending_track_acknowledgements() {
    with_deadlock_timeout(|| {
        let f = Fixture::new();
        f.player.play_music(MusicInfo {
            id: "song".into(),
            ..Default::default()
        });
        let (first_generation, _, first_reply) = f.next_track_load();
        let mut settings = f.player.settings.snapshot();
        settings.output_device = "second device".into();
        f.player.apply_playback_settings(&settings);
        let (second_generation, _, second_reply) = f.next_track_load();
        settings.output_device = "third device".into();
        f.player.apply_playback_settings(&settings);
        let (third_generation, _, third_reply) = f.next_track_load();
        assert!(first_generation < second_generation && second_generation < third_generation);
        f.player.pause();
        f.drain();
        first_reply
            .send(Ok((Some(Duration::from_secs(120)), 9_000)))
            .unwrap();
        second_reply
            .send(Err("old device disconnected".into()))
            .unwrap();
        third_reply
            .send(Ok((Some(Duration::from_secs(60)), 0)))
            .unwrap();
        f.wait_workers();
        assert!(f.player.is_loaded());
        assert!(!f.player.is_playing());
        assert_eq!(f.player.duration_ms(), 60_000);
        assert_eq!(f.player.position_ms(), 0);
        assert_eq!(f.player.load_gen.load(Ordering::Relaxed), third_generation);
        assert!(!f
            .events
            .try_iter()
            .any(|event| matches!(event, PlayerEvent::Play | PlayerEvent::LoadFailed)));
    });
}

#[test]
fn radio_short_end_neither_promotes_nor_resurrects_a_route() {
    with_deadlock_timeout(|| {
        let f = Fixture::new();
        let pending = f.decode(f.start_radio());
        let generation = pending.generation;
        f.player.advance_playback(Some(generation));
        let _ = pending.reply.send(Ok(()));
        f.wait_workers();
        assert!(!f.player.is_playing());
        assert!(!f.player.is_loading());
        assert!(!f.player.is_buffering());
        assert_eq!(f.player.status(), "电台播放结束");
        assert_eq!(f.player.radio_routes().phase, "播放结束");
        assert!(f._db.db().get_kv("radio_route:one").is_none());
    });
}

#[test]
fn radio_late_events_cannot_replace_a_new_station_or_restart_ended_buffering() {
    with_deadlock_timeout(|| {
        let f = Fixture::new();
        let first = f.connect(f.start_radio());
        let old = f.player.radio_callbacks(first);
        (old.on_meta)("Old title".into());
        assert_eq!(f.player.now_playing_snapshot().subtitle, "Old title");
        f.player.next();
        let second = f.connect(f.next_resolution("two"));
        let current = f.player.radio_callbacks(second);
        (current.on_meta)("New title".into());
        f.drain();
        (old.on_meta)("Late title".into());
        (old.on_buffering)(true);
        (old.on_fatal)("old failure".into());
        assert_eq!(f.player.now_playing_snapshot().subtitle, "New title");
        assert!(f.player.is_playing() && !f.player.is_buffering());
        assert!(f.events.try_recv().is_err());
        f.player.advance_playback(Some(second));
        f.drain();
        (current.on_buffering)(true);
        (current.on_meta)("After end".into());
        assert!(!f.player.is_buffering());
        assert_eq!(f.player.now_playing_snapshot().subtitle, "New title");
        assert!(f.events.try_recv().is_err());
    });
}

#[test]
fn failed_icy_candidate_does_not_label_its_fallback() {
    with_deadlock_timeout(|| {
        let f = Fixture::new();
        let resolution = f.start_radio();
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        resolution
            .reply
            .send(
                ["bad", "good.wav"]
                    .into_iter()
                    .map(|name| ResolvedStream {
                        url: format!("{base}/{name}"),
                        kind: StreamKind::Progressive,
                    })
                    .collect(),
            )
            .unwrap();
        let request = server.recv_timeout(WAIT).unwrap().unwrap();
        assert_eq!(request.url(), "/bad");
        let mut body = b"no audio\x02StreamTitle='Wrong';".to_vec();
        body.resize(8 + 1 + 32, 0);
        body.extend(b"invalid!");
        request
            .respond(
                tiny_http::Response::from_data(body)
                    .with_header(tiny_http::Header::from_bytes("icy-metaint", "8").unwrap()),
            )
            .unwrap();
        let next = server.recv_timeout(WAIT).unwrap().unwrap();
        assert_eq!(next.url(), "/good.wav");
        next.respond(tiny_http::Response::from_data(crate::test_support::wav()))
            .unwrap();
        loop {
            if let AudioCmd::PlayLive { reply, .. } = f.commands.recv_timeout(WAIT).unwrap() {
                reply.send(Ok(())).unwrap();
                break;
            }
        }
        f.wait_workers();
        assert_eq!(f.player.radio_routes().active, Some(1));
        assert_eq!(
            f.player.now_playing_snapshot().subtitle,
            station("one").subtitle()
        );
    });
}
