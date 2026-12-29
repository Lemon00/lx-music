//! Progressive responses without a reliable HTTP length, and reconnection budgets.
use super::*;

fn chunked(bytes: Vec<u8>) -> Response<io::Cursor<Vec<u8>>> {
    Response::new(200.into(), vec![], io::Cursor::new(bytes), None, None)
}

#[test]
fn chunked_audio_ends_only_at_the_declared_container_boundary() {
    with_deadlock_timeout(|| {
        let server = Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let bytes = tone(8192, 512, 8000);
        for (path, body, expected_end) in [
            ("/short", bytes[..bytes.len() - 2].to_vec(), false),
            ("/extra", [bytes.as_slice(), b"other"].concat(), false),
            ("/raw", b"live stream".to_vec(), false),
            ("/full", bytes, true),
            ("/ogg", codecs::ogg_opus(), true),
        ] {
            let candidate = playlist::route(format!("{base}{path}"));
            let rx = start_feed(
                build_stream_client(None).unwrap(),
                candidate,
                Arc::default(),
                Arc::new(|| false),
                NETWORK_SLOTS.clone(),
            )
            .unwrap();
            let req = server
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .unwrap();
            assert_eq!(req.url(), path);
            req.respond(chunked(body.clone())).unwrap();
            let mut audio = Vec::new();
            let mut ended = false;
            for feed in rx {
                assert!(!ended);
                match feed {
                    Feed::Audio(bytes, _) => audio.extend_from_slice(&bytes),
                    Feed::End => ended = true,
                    Feed::Error(e) => panic!("{e}"),
                    _ => panic!("unexpected feed"),
                }
            }
            assert_eq!(audio, body);
            assert_eq!(ended, expected_end, "{path}");
        }
    });
}

#[test]
fn only_a_long_run_of_consumed_pcm_restores_the_live_retry_budget() {
    with_deadlock_timeout(|| {
        let server = Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        // Three short outages, a long run on the last attempt, then short
        // outages until the new budget runs out. No wall-clock 30 s sleep.
        let responder = std::thread::spawn(move || {
            let mut live_requests = 0;
            loop {
                let req = server
                    .recv_timeout(Duration::from_secs(4))
                    .unwrap()
                    .unwrap();
                if req.url() == "/backup" {
                    req.respond(Response::from_data(tone(-8192, 512, 8000)))
                        .unwrap();
                    return live_requests;
                }
                assert_eq!(req.url(), "/live");
                live_requests += 1;
                assert!(live_requests <= 7);
                // Losing a reconnect before it delivers PCM must spend one
                // retry, not discard every remaining retry on a proven route.
                if matches!(live_requests, 2 | 5) {
                    req.respond(Response::empty(503)).unwrap();
                    continue;
                }
                let frames = if live_requests == 4 { 320_000 } else { 4096 };
                let response = chunked(tone(8192, frames, 8000))
                    .with_header(tiny_http::Header::from_bytes("icy-name", "Fixture").unwrap());
                req.respond(response).unwrap();
            }
        });
        let (tx, rx) = mpsc::channel();
        let mut source = open_live_source(
            ["live", "backup"]
                .map(|path| playlist::route(format!("{base}/{path}")))
                .to_vec(),
            None,
            1,
            Arc::new(AtomicU64::new(1)),
            LiveCallbacks {
                on_route: Arc::new(move |index, attempt, phase| {
                    if matches!(phase, "连接中" | "已连接" | "播放稳定") {
                        tx.send((index, attempt, phase.to_owned())).unwrap();
                    }
                }),
                ..callbacks()
            },
        )
        .unwrap();
        let mut counts = [0, 0];
        loop {
            if source.local_pos == source.local_samples.len()
                && source.pcm.inner.lock().buf.is_empty()
            {
                if source.pcm.is_finished() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(2));
                continue;
            }
            let sample = source.next().unwrap();
            assert_eq!(sample.abs(), 0.25);
            counts[usize::from(sample < 0.0)] += 1;
        }
        assert_eq!(source.next(), None);
        assert_eq!(responder.join().unwrap(), 7);
        assert_eq!(counts, [320_000 + 4 * 4096, 512]);
        let events: Vec<_> = rx.try_iter().collect();
        let phases = |name| {
            events
                .iter()
                .filter(|(_, _, phase)| phase == name)
                .map(|(route, attempt, _)| (*route, *attempt))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            phases("连接中"),
            [
                (0, 1),
                (0, 2),
                (0, 3),
                (0, 4),
                (0, 2),
                (0, 3),
                (0, 4),
                (1, 1)
            ]
        );
        assert_eq!(
            phases("已连接"),
            [(0, 1), (0, 3), (0, 4), (0, 3), (0, 4), (1, 1)]
        );
        assert_eq!(phases("播放稳定"), [(0, 4)]);
    });
}

#[test]
fn unknown_length_needs_an_intact_final_marker_even_with_split_headers() {
    for bytes in [wav(), codecs::ogg_opus()] {
        for width in [1, 4, 12, 27, 32, 512] {
            let mut boundary = boundary::FileBoundary::default();
            for part in bytes.chunks(width) {
                assert!(!boundary.complete());
                boundary.observe(part);
            }
            assert!(boundary.complete());
            boundary.observe(&[0]);
            assert!(!boundary.complete());
        }
    }
    let mut body = codecs::ogg_opus();
    let mut boundary = boundary::FileBoundary::default();
    *body.last_mut().unwrap() ^= 1;
    boundary.observe(&body);
    assert!(!boundary.complete(), "bad EOS checksum");
}

#[test]
fn chunked_short_wave_drains_exact_pcm_without_reconnecting() {
    with_deadlock_timeout(|| {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file", server.server_addr());
        let responder = std::thread::spawn(move || {
            let req = server
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .unwrap();
            req.respond(chunked(tone(8192, 512, 8000))).unwrap();
            assert!(server
                .recv_timeout(Duration::from_millis(900))
                .unwrap()
                .is_none());
        });
        let source = open(RadioStation {
            url,
            ..Default::default()
        });
        assert_eq!(source.take(513).collect::<Vec<_>>(), vec![0.25; 512]);
        responder.join().unwrap();
    });
}

#[test]
fn delivered_tail_counts_when_the_last_read_fails_without_another_packet() {
    with_deadlock_timeout(|| {
        let (tx, rx) = bounded(1);
        let pcm = PcmRing::new();
        let decoder_pcm = pcm.clone();
        let decoder = std::thread::spawn(move || {
            let mut seen = Vec::new();
            let reader = StreamReader {
                rx,
                on_meta: callbacks().on_meta,
                boundary: Arc::default(),
                ended: Arc::default(),
                chunk: io::Cursor::new(tone(8192, 240_000, 8000).into_boxed_slice()),
                deadline: Arc::new(Mutex::new(Instant::now() + Duration::from_secs(3))),
                cancelled: Arc::new(|| false),
            };
            let result = decode_stream_loop(reader, None, &decoder_pcm, None, |_, phase| {
                seen.push(phase)
            });
            (result, seen)
        });
        let mut delivered = 0;
        let mut batch = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(3);
        while delivered < 240_000 {
            assert!(Instant::now() < deadline, "delivered only {delivered}");
            if pcm.pop_samples(1, &mut batch) {
                delivered += batch.len();
            } else {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        tx.send(Feed::Error("disconnect".into())).unwrap();
        let (result, seen) = decoder.join().unwrap();
        assert!(result.unwrap_err().contains("disconnect"));
        assert_eq!(
            seen,
            [Milestone::Ready, Milestone::Stable, Milestone::Recovered]
        );
    });
}
