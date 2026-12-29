//! Local HTTP regressions for startup, route failover and live buffering.
use super::*;
use crate::radio::RadioStation;
use crate::test_support::{wav, with_deadlock_timeout};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener};
use tiny_http::{Response, Server};

fn callbacks() -> LiveCallbacks {
    LiveCallbacks {
        on_route: Arc::new(|_, _, _| {}),
        on_candidate: Arc::new(|index, _| index),
        on_meta: Arc::new(|_| {}),
        on_buffering: Arc::new(|_| {}),
        on_fatal: Arc::new(|_| {}),
    }
}

fn test_live_source(callbacks: LiveCallbacks) -> LiveAudioSource {
    let pcm = PcmRing::new();
    LiveAudioSource {
        events: LiveEvents::spawn(pcm.clone(), callbacks).unwrap(),
        pcm,
        local_samples: Vec::with_capacity(LOCAL_SAMPLE_BATCH),
        local_pos: 0,
        channels: 1,
        sample_rate: 8000,
        last_sample: 0.0,
        conceal_remaining: 0,
        buffering: false,
        resume_samples: 1,
        generation: 1,
        load_gen: Arc::new(AtomicU64::new(1)),
        stopped: Arc::new(AtomicBool::new(false)),
    }
}

#[test]
fn slow_live_callback_cannot_block_pcm_or_lose_the_terminal_error() {
    with_deadlock_timeout(|| {
        let (send, received) = bounded(4);
        let (release, wait) = bounded(1);
        let mut callbacks = callbacks();
        let status = send.clone();
        callbacks.on_buffering = Arc::new(move |buffering| {
            status
                .send((
                    std::thread::current().id(),
                    if buffering { "start" } else { "end" },
                ))
                .unwrap();
            if buffering {
                wait.recv().unwrap();
            }
        });
        callbacks.on_fatal = Arc::new(move |error| {
            assert_eq!(error, "decoder failed");
            send.send((std::thread::current().id(), "fatal")).unwrap();
        });
        let mut source = test_live_source(callbacks);
        let recv = || received.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(source.next(), Some(0.0));
        let (worker, event) = recv();
        assert_ne!(worker, std::thread::current().id());
        assert_eq!(event, "start");

        // Hold the dispatcher across more transitions than fit in its queue.
        for _ in 0..32 {
            assert!(source.pcm.push_samples(&[0.25], &|| false));
            assert_eq!(source.next(), Some(0.25));
            assert!(source.next().is_some());
        }
        source.pcm.finish(Some("decoder failed".into()));
        assert_eq!(source.next(), None);
        assert_eq!(source.next(), None);
        drop(source);
        release.send(()).unwrap();
        assert_eq!(recv(), (worker, "end"));
        assert_eq!(recv(), (worker, "fatal"));
        assert_eq!(
            received.recv_timeout(Duration::from_secs(2)),
            Err(RecvTimeoutError::Disconnected)
        );
    });
}

#[test]
fn live_events_report_recovery_but_not_a_cancelled_stream_error() {
    let (send, received) = bounded(4);
    let mut callbacks = callbacks();
    let status = send.clone();
    callbacks.on_buffering = Arc::new(move |buffering| status.send(Some(buffering)).unwrap());
    callbacks.on_fatal = Arc::new(move |_| send.send(None).unwrap());
    let mut source = test_live_source(callbacks);
    let recv = || received.recv_timeout(Duration::from_secs(2));
    assert_eq!(source.next(), Some(0.0));
    assert_eq!(recv(), Ok(Some(true)));
    assert!(source.pcm.push_samples(&[0.25, 0.5], &|| false));
    assert_eq!(source.next(), Some(0.25));
    assert_eq!(recv(), Ok(Some(false)));
    source.pcm.finish(Some("old station".into()));
    assert_eq!(source.next(), Some(0.5));
    source.load_gen.store(2, Ordering::Relaxed);
    assert_eq!(source.next(), None);
    drop(source);
    assert_eq!(recv(), Err(RecvTimeoutError::Disconnected));
}

fn open(station: RadioStation) -> LiveAudioSource {
    open_live_source(
        playlist::station_routes(&station),
        None,
        1,
        Arc::new(AtomicU64::new(1)),
        callbacks(),
    )
    .unwrap()
}

fn serve(server: &Server, path: &str, data: impl Into<Vec<u8>>) {
    let request = server
        .recv_timeout(Duration::from_secs(3))
        .unwrap()
        .unwrap();
    assert_eq!(request.url(), path);
    request.respond(Response::from_data(data)).unwrap();
}

#[test]
fn large_hls_segment_starts_before_eof_without_fetching_backup_or_reloading() {
    with_deadlock_timeout(|| {
        let server = Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let (release, hold) = mpsc::channel();
        let responder = std::thread::spawn(move || {
            serve(
                &server,
                "/live.m3u8",
                "#EXTM3U\n#EXT-X-TARGETDURATION:30\n#EXTINF:30,\npart.wav\n",
            );
            let request = server
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .unwrap();
            assert_eq!(request.url(), "/part.wav");
            let mut output = request.into_writer();
            let size = 512 * 1024u32;
            let mut data = wav();
            data[4..8].copy_from_slice(&(size + 36).to_le_bytes());
            data[40..44].copy_from_slice(&size.to_le_bytes());
            data.truncate(44);
            // Send more than both bounded queues can hold, but withhold EOF.
            data.extend([0u8, 64].into_iter().cycle().take(384 * 1024));
            write!(
                output,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                size + 44
            )
            .unwrap();
            output.write_all(&data).unwrap();
            output.flush().unwrap();
            hold.recv_timeout(Duration::from_secs(5))
                .expect("startup waited for the rest of the segment");
            assert!(server.try_recv().unwrap().is_none());
        });
        let mut source = open(RadioStation {
            url: format!("{base}/live.m3u8"),
            alternate_urls: vec![format!("{base}/backup.m3u8")],
            ..Default::default()
        });
        for _ in 0..1000 {
            assert_eq!(source.next(), Some(0.5));
        }
        release.send(()).unwrap();
        responder.join().unwrap();
    });
}

#[test]
fn lazy_playlists_preserve_relative_urls_and_fallback_order() {
    with_deadlock_timeout(|| {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/dir/list.pls", server.server_addr());
        let responder = std::thread::spawn(move || {
            serve(
                &server,
                "/dir/list.pls",
                "[playlist]\nFile1=stations.m3u\nFile2=unused.wav\n",
            );
            serve(
                &server,
                "/dir/stations.m3u",
                "#EXTM3U\nlist.pls\n../live.wav\n",
            );
            serve(&server, "/live.wav", wav());
        });
        let source = open(RadioStation {
            url,
            ..Default::default()
        });
        assert_eq!(source.take(2).count(), 2);
        responder.join().unwrap();
    });
}

#[test]
fn headers_without_audio_leave_time_for_backup() {
    with_deadlock_timeout(|| {
        let server = Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let responder = std::thread::spawn(move || {
            let request = server
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .unwrap();
            assert_eq!(request.url(), "/slow");
            let mut held = request.into_writer();
            held.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
            held.flush().unwrap();
            let next = server
                .recv_timeout(ROUTE_TIMEOUT + Duration::from_secs(3))
                .unwrap()
                .expect("no backup attempt");
            assert_eq!(next.url(), "/live.wav");
            next.respond(Response::from_data(wav())).unwrap();
        });
        let source = open(RadioStation {
            url: format!("{base}/slow"),
            alternate_urls: vec![format!("{base}/live.wav")],
            ..Default::default()
        });
        assert_eq!(source.take(2).count(), 2);
        responder.join().unwrap();
    });
}

mod fmp4;

fn assert_fmp4_playback(url: String) {
    // Compare the live source to the same synthetic file decoded directly on a
    // non-seekable input, not just to a non-empty queue or a successful GET.
    let (tx, rx) = bounded(1);
    drop(tx);
    let data = [fmp4::init(), fmp4::fragment(1), fmp4::fragment(2)].concat();
    let reader = StreamReader {
        on_meta: callbacks().on_meta,
        rx,
        boundary: Arc::default(),
        ended: Arc::default(),
        chunk: io::Cursor::new(data.into_boxed_slice()),
        deadline: Arc::new(Mutex::new(Instant::now() + Duration::from_secs(2))),
        cancelled: Arc::new(|| false),
    };
    let pcm = PcmRing::new();
    decode_stream_loop(reader, None, &pcm, None, |fmt, _| {
        assert_eq!(fmt, (1, 8000))
    })
    .unwrap();
    let expected = pcm.inner.lock().buf.clone();
    assert_eq!(expected.len(), 2048);
    assert!(expected.iter().any(|x| x.abs() > 1e-6));

    let mut source = open(RadioStation {
        url,
        ..Default::default()
    });
    assert_eq!((source.channels(), source.sample_rate()), (1, 8000));
    // Both frames are required to reach the 2000-sample startup threshold.
    for sample in expected {
        assert!(sample.is_finite());
        assert_eq!(source.next(), Some(sample));
    }
    assert!(!source.buffering);
}

#[test]
fn hls_map_initializes_aac_once_before_the_live_edge_and_decodes_both_fragments() {
    with_deadlock_timeout(|| {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/channel/live.m3u8", server.server_addr());
        let responder = std::thread::spawn(move || {
            serve(
                &server,
                "/channel/live.m3u8",
                "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:9\n\
                 #EXT-X-MAP:URI=\"../init.mp4?ch=a,b\"\n#EXTINF:0.128,\nold.m4s\n\
                 #EXTINF:0.128,\n1.m4s\n#EXTINF:0.128,\n2.m4s\n",
            );
            serve(&server, "/init.mp4?ch=a,b", fmp4::init());
            serve(&server, "/channel/1.m4s", fmp4::fragment(1));
            serve(&server, "/channel/2.m4s", fmp4::fragment(2));
        });
        assert_fmp4_playback(url);
        responder.join().unwrap();
    });
}

#[test]
fn hls_map_and_media_can_be_separate_ranges_of_one_mp4() {
    with_deadlock_timeout(|| {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/live.m3u8", server.server_addr());
        let responder = std::thread::spawn(move || {
            let mut file = fmp4::init();
            let init = file.len();
            let size = fmp4::fragment(1).len();
            file.extend(fmp4::fragment(1));
            file.extend(fmp4::fragment(2));
            serve(
                &server,
                "/live.m3u8",
                format!(
                    "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:1\n\
                 #EXT-X-MAP:URI=\"audio\",BYTERANGE=\"{init}@0\"\n\
                 #EXTINF:0.128,\n#EXT-X-BYTERANGE:{size}@{init}\naudio\n\
                 #EXTINF:0.128,\n#EXT-X-BYTERANGE:{size}\naudio\n"
                ),
            );
            for range in [0..init, init..init + size, init + size..file.len()] {
                serve_file_range(&server, &file, range);
            }
        });
        assert_fmp4_playback(url);
        responder.join().unwrap();
    });
}

#[test]
fn hls_map_ts_tables_initialize_the_extractor_without_feeding_tables_as_audio() {
    with_deadlock_timeout(|| {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/live.m3u8", server.server_addr());
        let [pat, pmt, pes] = super::tests::ts_audio_packets();
        let responder = std::thread::spawn(move || {
            serve(&server, "/tables.ts", [pat, pmt].concat());
            serve(&server, "/media.ts", pes);
            let request = server
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .unwrap();
            assert_eq!(request.url(), "/stop");
            request.respond(Response::empty(503)).unwrap();
        });
        let (tx, rx) = bounded(4);
        let text = "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MAP:URI=\"tables.ts\"\n\
                    #EXTINF:1,\nmedia.ts\n#EXTINF:1,\nstop\n";
        let error = stream_hls(
            &build_stream_client(None).unwrap(),
            url,
            text.into(),
            &Mutex::new(HlsCursor::default()),
            &tx,
            &|| false,
        )
        .unwrap_err();
        responder.join().unwrap();
        assert!(error.contains("503"));
        let Feed::Audio(audio, _) = rx.try_recv().unwrap() else {
            panic!("expected PES audio")
        };
        assert_eq!(&*audio, &pes[13..]);
        assert!(rx.is_empty());
    });
}

#[test]
fn hls_map_refresh_reuses_init_but_a_new_range_or_decoder_needs_it_again() {
    with_deadlock_timeout(|| {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/live.m3u8", server.server_addr());
        let responder = std::thread::spawn(move || {
            let file = b"..initnext..";
            let stop = || {
                let request = server
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap()
                    .unwrap();
                assert_eq!(request.url(), "/stop");
                request.respond(Response::empty(503)).unwrap();
            };
            serve_file_range(&server, file, 2..6);
            serve(&server, "/a", "a");
            serve(
                &server,
                "/live.m3u8",
                "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:101\n\
                 #EXT-X-MAP:URI=\"audio\",BYTERANGE=\"4@2\"\n#EXTINF:1,\nb\n\
                 #EXT-X-MAP:BYTERANGE=\"4@6\",URI=\"audio\"\n#EXTINF:1,\nc\n#EXTINF:1,\nstop\n",
            );
            serve(&server, "/b", "b");
            serve_file_range(&server, file, 6..10);
            serve(&server, "/c", "c");
            stop();
            serve_file_range(&server, file, 6..10);
            serve(&server, "/d", "d");
            stop();
        });
        let cursor = Mutex::new(HlsCursor::default());
        let client = build_stream_client(None).unwrap();
        let run = |text: &str| {
            let (tx, rx) = bounded(BYTE_QUEUE_LEN);
            let error =
                stream_hls(&client, url.clone(), text.into(), &cursor, &tx, &|| false).unwrap_err();
            assert!(error.contains("503"), "{error}");
            let mut bytes = vec![];
            for item in rx.try_iter() {
                let Feed::Audio(chunk, _) = item else {
                    panic!("expected audio")
                };
                bytes.extend_from_slice(&chunk);
            }
            bytes
        };
        let first = "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:100\n\
                     #EXT-X-MAP:URI=\"audio\",BYTERANGE=\"4@2\"\n#EXTINF:1,\na\n";
        let reconnect = "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:103\n\
                         #EXT-X-MAP:URI=\"audio\",BYTERANGE=\"4@6\"\n#EXTINF:1,\nd\n#EXTINF:1,\nstop\n";
        assert_eq!(run(first), b"initabnextc");
        assert_eq!(run(reconnect), b"nextd");
        responder.join().unwrap();
    });
}

#[test]
fn hls_map_rejects_incomplete_init_before_feeding_or_advancing_media() {
    with_deadlock_timeout(|| {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/live.m3u8", server.server_addr());
        let responder = std::thread::spawn(move || {
            range_request(&server, "bytes=2-5")
                .respond(
                    Response::from_data("ab")
                        .with_status_code(206)
                        .with_chunked_threshold(1)
                        .with_header(
                            tiny_http::Header::from_bytes("Content-Range", "bytes 2-5/10").unwrap(),
                        ),
                )
                .unwrap();
        });
        let (tx, rx) = bounded(4);
        let cursor = Mutex::new(HlsCursor::default());
        let text = "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MAP:URI=\"audio\",BYTERANGE=\"4@2\"\n\
                    #EXTINF:1,\nnot-requested\n";
        let result = stream_hls(
            &build_stream_client(None).unwrap(),
            url,
            text.into(),
            &cursor,
            &tx,
            &|| false,
        );
        responder.join().unwrap();
        assert!(result.unwrap_err().contains("初始化"));
        assert!(rx.is_empty());
        assert!(cursor.lock().pending.is_none());
        assert!(cursor.lock().last.is_none());
    });
}

#[test]
fn hls_map_rejects_empty_or_oversized_chunked_init_before_queueing_bytes() {
    with_deadlock_timeout(|| {
        let server = Server::http("127.0.0.1:0").unwrap();
        let map = playlist::HlsInitMap {
            key: None,
            url: format!("http://{}/init.mp4", server.server_addr()),
            byte_range: None,
        };
        let responder = std::thread::spawn(move || {
            for len in [0, HLS_INIT_LIMIT as usize + 1] {
                let request = server
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap()
                    .unwrap();
                request
                    .respond(Response::from_data(vec![0; len]).with_chunked_threshold(1))
                    .unwrap();
            }
        });
        let client = build_stream_client(None).unwrap();
        let (tx, rx) = bounded(BYTE_QUEUE_LEN);
        for expected in ["长度无效", "超过大小限制"] {
            let err = send_init_map(
                &client,
                &map,
                &mut hls_body::Keys::default(),
                &mut TsAudioExtractor::default(),
                &tx,
                &|| !rx.is_empty(),
            )
            .unwrap_err();
            assert!(err.contains(expected), "{err}");
            assert!(rx.is_empty());
        }
        responder.join().unwrap();
    });
}

fn range_request(server: &Server, expected: &str) -> tiny_http::Request {
    let request = server
        .recv_timeout(Duration::from_secs(3))
        .unwrap()
        .unwrap();
    assert_eq!(request.url(), "/audio");
    let range = request.headers().iter().find(|h| h.field.equiv("Range"));
    assert_eq!(range.map(|h| h.value.as_str()), Some(expected));
    request
}

fn serve_file_range(server: &Server, file: &[u8], range: std::ops::Range<usize>) {
    let bounds = format!("{}-{}", range.start, range.end - 1);
    let request = range_request(server, &format!("bytes={bounds}"));
    let content_range = format!("bytes {bounds}/{}", file.len());
    request
        .respond(
            Response::from_data(&file[range])
                .with_status_code(206)
                .with_header(
                    tiny_http::Header::from_bytes("Content-Range", content_range).unwrap(),
                ),
        )
        .unwrap();
}

#[test]
fn hls_byterange_decodes_only_explicit_and_contiguous_audio() {
    with_deadlock_timeout(|| {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/live.m3u8", server.server_addr());
        let responder = std::thread::spawn(move || {
            // A padded WAV split before the prebuffer threshold. Readiness requires
            // both ranges, and the sign change exposes a replayed first range.
            let mut header = wav();
            header.truncate(44);
            header[4..8].copy_from_slice(&(8192u32 + 36).to_le_bytes());
            header[40..44].copy_from_slice(&8192u32.to_le_bytes());
            let mut file = b"padding".to_vec();
            file.extend(header);
            file.extend([0, 64].repeat(512));
            file.extend([0, 192].repeat(3584));
            file.extend(b"tail");
            serve(
                &server,
                "/live.m3u8",
                "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:42\n\
                 #EXTINF:1,\n#EXT-X-BYTERANGE:1068@7\naudio\n\
                 #EXTINF:1,\n#EXT-X-BYTERANGE:7168\n./audio\n",
            );
            for range in [7..1075, 1075..8243] {
                serve_file_range(&server, &file, range);
            }
        });
        let mut source = open(RadioStation {
            url,
            ..Default::default()
        });
        responder.join().unwrap();
        for i in 0..1024 {
            assert_eq!(source.next(), Some(if i < 512 { 0.5 } else { -0.5 }));
        }
    });
}

#[test]
fn hls_byterange_never_feeds_whole_or_mismatched_responses() {
    with_deadlock_timeout(|| {
        for (status, content_range, body) in [
            (200, None, "0123456789"),
            (206, None, "0123"),
            (206, Some("bytes 0-3/10"), "0123"),
            (206, Some("bytes 2-5/5"), "2345"),
            (206, Some("bytes 2-5/10"), "234"),
        ] {
            let server = Server::http("127.0.0.1:0").unwrap();
            let url = format!("http://{}/live.m3u8", server.server_addr());
            let responder = std::thread::spawn(move || {
                let request = server
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap()
                    .unwrap();
                let mut response = Response::from_data(body).with_status_code(status);
                if let Some(value) = content_range {
                    response
                        .add_header(tiny_http::Header::from_bytes("Content-Range", value).unwrap());
                }
                request.respond(response).unwrap();
            });
            let (tx, rx) = bounded(4);
            let cursor = Mutex::new(HlsCursor::default());
            let result = stream_hls(
                &build_stream_client(None).unwrap(),
                url,
                "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\n#EXT-X-BYTERANGE:4@2\naudio\n"
                    .into(),
                &cursor,
                &tx,
                &|| !rx.is_empty(),
            );
            responder.join().unwrap();
            assert!(
                rx.is_empty(),
                "fed audio for {status} {content_range:?} {body}"
            );
            assert!(result.is_err());
            assert!(cursor.lock().last.is_none());
        }
    });
}

#[test]
fn hls_byterange_retries_short_chunked_body_without_replaying_the_prefix() {
    with_deadlock_timeout(|| {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/live.m3u8", server.server_addr());
        let responder = std::thread::spawn(move || {
            // There is no Content-Length to reveal the first short response.
            for body in ["ab", "abcd"] {
                let request = range_request(&server, "bytes=12-15");
                request
                    .respond(
                        Response::from_data(body)
                            .with_status_code(206)
                            .with_chunked_threshold(1)
                            .with_header(
                                tiny_http::Header::from_bytes("Content-Range", "bytes 12-15/*")
                                    .unwrap(),
                            ),
                    )
                    .unwrap();
            }
            // A following whole segment must not inherit Range. Stop here so
            // the test can examine the last committed segment without polling.
            let next = server
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .unwrap();
            assert_eq!(next.url(), "/next");
            assert!(!next.headers().iter().any(|h| h.field.equiv("Range")));
            next.respond(Response::empty(503)).unwrap();
        });
        let (tx, rx) = bounded(BYTE_QUEUE_LEN);
        let cursor = Mutex::new(HlsCursor::default());
        let result = stream_hls(
            &build_stream_client(None).unwrap(),
            url,
            "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\n#EXT-X-BYTERANGE:4@12\naudio\n#EXTINF:1,\nnext\n".into(),
            &cursor, &tx, &|| false,
        );
        responder.join().unwrap();
        assert!(result.unwrap_err().contains("503"));
        assert_eq!(
            cursor.lock().last.as_ref().unwrap().byte_range,
            Some(12..16)
        );
        let mut audio = Vec::new();
        for item in rx.try_iter() {
            let Feed::Audio(bytes, _) = item else {
                panic!("expected audio")
            };
            audio.extend_from_slice(&bytes);
        }
        assert_eq!(audio, b"abcd");
    });
}

#[test]
fn hls_byterange_unnumbered_refresh_matches_the_range_not_just_the_url() {
    let parse = |offset| {
        playlist::parse_hls_segments(
            &format!(
                "#EXTM3U\n#EXT-X-TARGETDURATION:1\n\
                  #EXTINF:1,\n#EXT-X-BYTERANGE:4@{offset}\naudio\n\
                  #EXTINF:1,\n#EXT-X-BYTERANGE:4\naudio\n\
                  #EXTINF:1,\n#EXT-X-BYTERANGE:4\naudio\n"
            ),
            "http://example.test/live.m3u8",
        )
    };
    let mut cursor = HlsCursor::default();
    let list = parse(0);
    let last = &list.segments[2];
    cursor.begin(last);
    cursor.commit(list.media_sequence);
    assert_eq!(cursor.first_new_playlist(&list), 3);
    let shifted = parse(4);
    assert_eq!(cursor.first_new_playlist(&shifted), 2);

    let mut pending = HlsCursor::default();
    pending.begin(last);
    pending.record_audio(last, 2);
    assert_eq!(pending.first_new_playlist(&shifted), 1);
    assert_eq!(pending.begin(&shifted.segments[1]).audio_bytes, 2);
    // Same relative index and URI, but a different byte range.
    assert_eq!(pending.begin(&list.segments[1]).audio_bytes, 0);
}

fn request_path(mut stream: std::net::TcpStream) -> (std::net::TcpStream, String) {
    let mut request = Vec::new();
    let mut buf = [0; 512];
    while !request.windows(4).any(|window| window == b"\r\n\r\n") {
        let n = stream.read(&mut buf).unwrap();
        assert!(n > 0);
        request.extend_from_slice(&buf[..n]);
    }
    let path = request
        .split(|&byte| byte == b' ')
        .nth(1)
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .unwrap();
    (stream, path)
}

#[test]
fn partial_hls_segment_resumes_after_already_sent_audio() {
    with_deadlock_timeout(|| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/live.m3u8", listener.local_addr().unwrap());
        let (retry_tx, retry_rx) = bounded(1);
        let responder = std::thread::spawn(move || {
            let playlist = b"#EXTM3U
#EXT-X-TARGETDURATION:1
#EXT-X-MEDIA-SEQUENCE:100
#EXTINF:1,
100.aac
#EXTINF:1,
101.aac
#EXTINF:1,
102.aac
#EXTINF:1,
103.aac
#EXTINF:1,
104.aac
";

            let (mut stream, path) = request_path(listener.accept().unwrap().0);
            assert_eq!(path, "/live.m3u8");
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                playlist.len()
            )
            .unwrap();
            stream.write_all(playlist).unwrap();
            stream.shutdown(Shutdown::Both).unwrap();

            let (mut stream, path) = request_path(listener.accept().unwrap().0);
            assert_eq!(path, "/103.aac");
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n12")
                .unwrap();
            stream.shutdown(Shutdown::Both).unwrap();

            let (stream, path) = request_path(listener.accept().unwrap().0);
            assert_eq!(path, "/103.aac");
            // Hand the retry socket to the test. It must observe the pending
            // prefix *before* the suffix can be delivered and committed.
            retry_tx.send(stream).unwrap();
            let (_, path) = request_path(listener.accept().unwrap().0);
            assert_eq!(path, "/104.aac");
        });
        let cursor = Arc::new(Mutex::new(HlsCursor::default()));
        let cancelled = Arc::new(AtomicBool::new(false));
        let feed = start_feed(
            build_stream_client(None).unwrap(),
            playlist::route(url),
            cursor.clone(),
            Arc::new({
                let cancelled = cancelled.clone();
                move || cancelled.load(Ordering::Acquire)
            }),
            NETWORK_SLOTS.clone(),
        )
        .unwrap();
        let Feed::Audio(prefix, _) = feed.recv_timeout(Duration::from_secs(3)).unwrap() else {
            panic!("expected the partial prefix")
        };
        assert_eq!(&*prefix, b"12");
        let mut retry = retry_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(
            cursor.lock().pending.as_ref().map(|p| p.audio_bytes),
            Some(2)
        );
        retry.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n\x01\x02\x03\x04").unwrap();
        retry.shutdown(Shutdown::Both).unwrap();
        let Feed::Audio(rest, _) = feed.recv_timeout(Duration::from_secs(3)).unwrap() else {
            panic!("expected the unplayed suffix")
        };
        assert_eq!(&*rest, &[3, 4]);
        responder.join().unwrap();
        assert_eq!(cursor.lock().last.as_ref().map(|s| s.sequence), Some(103));
        cancelled.store(true, Ordering::Release);
    });
}

#[test]
fn startup_budget_preserves_a_real_probe_for_long_fallback_lists() {
    let first_budget = startup_route_budget(START_TIMEOUT, playlist::MAX_CANDIDATES);
    assert!(first_budget <= ROUTE_TIMEOUT);
    assert!(first_budget >= Duration::from_secs(3));
    assert!(first_budget > Duration::from_millis(500));

    let short_remaining = Duration::from_millis(600);
    assert_eq!(
        startup_route_budget(short_remaining, playlist::MAX_CANDIDATES),
        short_remaining
    );

    let mut remaining = START_TIMEOUT;
    for pending in (0..5).rev() {
        let budget = startup_route_budget(remaining, pending);
        remaining = remaining.saturating_sub(budget);
    }
    assert!(remaining <= Duration::from_millis(1));

    let deadline = Instant::now() + START_TIMEOUT;
    let last = startup_route_deadline(deadline, 0).unwrap();
    assert!(last > Instant::now());
}

#[test]
fn cancelled_feed_writers_and_network_slots_are_bounded() {
    let slots = Arc::new(NetworkSlots {
        active: AtomicUsize::new(0),
    });
    let permits: Vec<_> = (0..MAX_NETWORK_WORKERS)
        .map(|_| slots.try_acquire().expect("slot should be available"))
        .collect();
    assert!(slots.try_acquire().is_none());
    drop(permits);
    assert!(slots.try_acquire().is_some());

    let (tx, rx) = bounded(1);
    tx.send(Feed::Audio(vec![1].into_boxed_slice(), None))
        .unwrap();
    let stopped = Arc::new(AtomicBool::new(false));
    let writer_stopped = stopped.clone();
    let writer = std::thread::spawn(move || {
        send_feed(Feed::Audio(vec![2].into_boxed_slice(), None), &tx, &|| {
            writer_stopped.load(Ordering::Acquire)
        })
        .unwrap_err()
    });
    std::thread::sleep(Duration::from_millis(20));
    stopped.store(true, Ordering::Release);
    assert_eq!(writer.join().unwrap(), "播放已取消");
    drop(rx);
}

fn window(start: u64) -> playlist::HlsMediaPlaylist {
    playlist::HlsMediaPlaylist {
        media_sequence: start,
        has_media_sequence: true,
        segments: (start..start + 5)
            .map(|sequence| HlsSegment {
                sequence,
                key: None,
                part: None,
                independent: true,
                gap: false,
                discontinuity: false,
                discontinuity_sequence: 0,
                url: String::new(),
                byte_range: None,
                init_map: None,
            })
            .collect(),
        ..Default::default()
    }
}

#[test]
fn hls_cursor_ignores_skipped_history_and_handles_restart() {
    let mut cursor = HlsCursor::default();
    let playlist = window(100);
    assert_eq!(cursor.first_new_playlist(&playlist), 3);
    cursor.begin(&playlist.segments[4]);
    cursor.commit(playlist.media_sequence);
    assert_eq!(cursor.first_new_playlist(&playlist), 5);
    assert_eq!(cursor.first_new_playlist(&window(101)), 4);
    assert_eq!(cursor.first_new_playlist(&window(99)), 5);
    assert_eq!(cursor.first_new_playlist(&window(0)), 3);
}

#[test]
fn hls_sends_only_new_audio_and_does_not_commit_a_failed_segment() {
    with_deadlock_timeout(|| {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/live.m3u8", server.server_addr());
        let responder = std::thread::spawn(move || {
            for first in [100, 101] {
                let mut list =
                    format!("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:{first}\n");
                for n in first..first + 5 {
                    list.push_str(&format!("#EXTINF:1,\n{n}.aac\n"));
                }
                serve(&server, "/live.m3u8", list);
                if first == 100 {
                    serve(&server, "/103.aac", vec![103]);
                    serve(&server, "/104.aac", vec![104]);
                } else {
                    let request = server
                        .recv_timeout(Duration::from_secs(3))
                        .unwrap()
                        .unwrap();
                    assert_eq!(request.url(), "/105.aac");
                    request.respond(Response::empty(503)).unwrap();
                }
            }
        });
        let cursor = Arc::new(Mutex::new(HlsCursor::default()));
        let feed = start_feed(
            build_stream_client(None).unwrap(),
            playlist::route(url),
            cursor.clone(),
            Arc::new(|| false),
            NETWORK_SLOTS.clone(),
        )
        .unwrap();
        for n in [103, 104] {
            let Feed::Audio(bytes, _) = feed.recv_timeout(Duration::from_secs(3)).unwrap() else {
                panic!("expected audio")
            };
            assert_eq!(&*bytes, &[n]);
        }
        assert!(matches!(
            feed.recv_timeout(Duration::from_secs(3)),
            Ok(Feed::Error(_))
        ));
        assert_eq!(cursor.lock().last.as_ref().map(|s| s.sequence), Some(104));
        responder.join().unwrap();
    });
}

#[test]
fn no_new_audio_expires_even_if_the_producer_stays_connected() {
    let (_tx, rx) = bounded(1);
    let mut reader = StreamReader {
        on_meta: callbacks().on_meta,
        rx,
        boundary: Arc::default(),
        ended: Arc::default(),
        chunk: io::Cursor::new(Box::new([])),
        deadline: Arc::new(Mutex::new(Instant::now())),
        cancelled: Arc::new(|| false),
    };
    assert_eq!(
        reader.read(&mut [0]).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
}

#[test]
fn rebuffer_waits_for_duration_but_drains_short_tail() {
    let pcm = PcmRing::new();
    let watermark = prebuffer_samples(2, 48_000);
    assert_eq!(watermark, 24_000);
    assert!(prebuffer_samples(8, 192_000) <= PCM_RING_CAP / 2);
    pcm.push_samples(&[0.5], &|| false);
    assert_eq!(pcm.pop_sample(watermark), None);
    pcm.push_samples(&vec![0.25; watermark - 1], &|| false);
    assert_eq!(pcm.pop_sample(watermark), Some(0.5));
    pcm.finish(None);
    assert_eq!(pcm.pop_sample(watermark), Some(0.25));
}

fn tone(value: i16, frames: u32, rate: u32) -> Vec<u8> {
    let mut data = wav();
    data.truncate(44);
    data[4..8].copy_from_slice(&(36 + 2 * frames).to_le_bytes());
    data[24..28].copy_from_slice(&rate.to_le_bytes());
    data[28..32].copy_from_slice(&(rate * 2).to_le_bytes());
    data[40..44].copy_from_slice(&(frames * 2).to_le_bytes());
    data.extend(value.to_le_bytes().repeat(frames as usize));
    data
}

mod hls;
mod progressive;

#[test]
fn icy_titles_decode_utf8_gb18030_and_western_bytes_without_mojibake() {
    for (encoding, title) in [
        (encoding_rs::UTF_8, "广播 🎵"),
        (encoding_rs::GB18030, "电台音乐"),
        (encoding_rs::WINDOWS_1252, "Café"),
    ] {
        let text = format!("StreamTitle='{title}';");
        let (bytes, _, errors) = encoding.encode(&text);
        assert!(!errors);
        assert_eq!(parse_icy_stream_title(&bytes).as_deref(), Some(title));
    }
}

mod codecs;

#[test]
fn audit_many_routes_give_delayed_first_pcm_time_and_stop_at_declared_end() {
    with_deadlock_timeout(|| {
        let server = Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let responder = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(800));
            serve(&server, "/first.wav", wav());
            assert!(server
                .recv_timeout(Duration::from_millis(900))
                .unwrap()
                .is_none());
        });
        let source = open(RadioStation {
            url: format!("{base}/first.wav"),
            alternate_urls: (1..=32).map(|i| format!("{base}/{i}")).collect(),
            ..Default::default()
        });
        assert_eq!(source.take(3).collect::<Vec<_>>(), [0.0, 0.0]);
        responder.join().unwrap();
    });
}

#[test]
fn audit_dynamic_playlist_and_binary_audio_are_distinguished_even_with_generic_mime() {
    with_deadlock_timeout(|| {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/dir/play.php", server.server_addr());
        let responder = std::thread::spawn(move || {
            let req = server
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .unwrap();
            let mut writer = req.into_writer();
            let text = "\u{feff}  <?xml version=\"1.0\"?>\n<AsX><Entry><Ref href=\"live.php\"/></Entry></AsX>";
            write!(writer,"HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",text.len()).unwrap();
            for part in text.as_bytes().chunks(4) {
                writer.write_all(part).unwrap();
                writer.flush().unwrap();
                std::thread::sleep(Duration::from_millis(3));
            }
            drop(writer);
            serve(&server, "/dir/live.php", wav());
        });
        let source = open(RadioStation {
            url,
            ..Default::default()
        });
        assert_eq!(source.take(3).collect::<Vec<_>>(), [0.0, 0.0]);
        responder.join().unwrap();
    });
}

#[test]
fn audit_icy_clean_transport_eof_is_still_a_live_disconnect() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/live", server.local_addr().unwrap());
    let responder = std::thread::spawn(move || {
        let mut output = server.accept().unwrap().0;
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            let mut b = [0];
            output.read_exact(&mut b).unwrap();
            request.push(b[0]);
        }
        output
            .write_all(b"HTTP/1.1 200 OK\r\nicy-name: Fixture\r\nConnection: close\r\n\r\nabc")
            .unwrap();
        output.flush().unwrap();
    });
    let (tx, rx) = bounded(4);
    let result = stream_route(
        &build_stream_client(None).unwrap(),
        &playlist::route(url),
        &Mutex::default(),
        &tx,
        &|| false,
    );
    responder.join().unwrap();
    assert!(matches!(rx.try_recv(), Ok(Feed::Audio(_, _))));
    result.unwrap();
    drop(tx);
    assert!(matches!(
        rx.try_recv(),
        Err(crossbeam_channel::TryRecvError::Disconnected)
    ));
}

#[test]
fn conversion_is_packet_invariant_in_both_directions_and_drains_once() {
    let input: Vec<_> = (0..4410).map(|n| n as f32 / 4410.0).collect();
    for (src, dst) in [(44100, 48000), (48000, 44100)] {
        let convert = |chunk| {
            let mut converter = PcmConverter::default();
            let mut output = Vec::new();
            for packet in input.chunks(chunk) {
                output.extend_from_slice(converter.convert(packet, (1, src), (2, dst)));
            }
            output.extend_from_slice(converter.finish((2, dst)));
            assert!(converter.finish((2, dst)).is_empty());
            output
        };
        let out = convert(input.len());
        assert_eq!(convert(1), out);
        assert_eq!(convert(37), out);
        assert_eq!(
            out.len(),
            2 * (input.len() * dst as usize).div_ceil(src as usize)
        );
        for (i, frame) in out.chunks(2).enumerate() {
            assert_eq!(frame[0], frame[1]);
            let expected = (i as f32 * src as f32 / dst as f32).min(4409.0) / 4410.0;
            assert!((frame[0] - expected).abs() < 1e-6);
        }
    }
}

#[test]
fn stable_and_retry_windows_are_measured_in_delivered_interleaved_samples() {
    use Milestone::*;
    for (current, seconds, next) in [(Ready, 5, Stable), (Stable, 30, Recovered)] {
        let threshold = seconds * 2 * 44100;
        assert_eq!(
            playback_milestone(current, threshold - 1, (2, 44100)),
            current
        );
        assert_eq!(playback_milestone(current, threshold, (2, 44100)), next);
    }
}

#[test]
#[ignore = "real 12-second production read timeout; run explicitly on loopback"]
fn audit_blocking_live_timeout_allows_progress_but_expires_a_stall() {
    let server = Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let client = build_stream_client(None).unwrap();
    let peer = std::thread::spawn(move || {
        let mut writers = Vec::new();
        for _ in 0..2 {
            let req = server
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .unwrap();
            let moving = req.url() == "/moving";
            let mut writer = req.into_writer();
            writer
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\na")
                .unwrap();
            writer.flush().unwrap();
            writers.push((moving, writer));
        }
        for byte in *b"bc" {
            std::thread::sleep(STREAM_READ_TIMEOUT / 2 + Duration::from_millis(500));
            for (moving, writer) in &mut writers {
                if *moving {
                    writer.write_all(&[byte]).unwrap();
                    writer.flush().unwrap();
                }
            }
        }
    });
    let get = |path: &str| {
        send_stream_request(&format!("{base}/{path}"), &|| false, |url| client.get(url)).unwrap()
    };
    let mut stalled = get("stalled");
    let mut moving = get("moving");
    let mut one = [0];
    stalled.read_exact(&mut one).unwrap();
    let start = Instant::now();
    let stall = std::thread::spawn(move || {
        let error = stalled.read_exact(&mut one).unwrap_err();
        (error.kind(), start.elapsed())
    });
    let mut body = Vec::new();
    moving.read_to_end(&mut body).unwrap();
    let elapsed = start.elapsed();
    let (kind, wait) = stall.join().unwrap();
    peer.join().unwrap();
    eprintln!("moving={elapsed:?}, stalled={wait:?}, kind={kind:?}");
    assert_eq!(body, b"abc");
    assert!(elapsed > STREAM_READ_TIMEOUT);
    assert!(wait >= STREAM_READ_TIMEOUT - Duration::from_millis(200) && wait < elapsed);
    assert_ne!(kind, io::ErrorKind::UnexpectedEof);
}

#[test]
fn cancelled_drip_playlists_release_all_slots_before_server_eof() {
    with_deadlock_timeout(|| {
        // Alternate the initial playlist and the next fetch inside stream_hls.
        // No server-side EOF or forced permit release before the WAV plays.
        let server = Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let client = build_stream_client(None).unwrap();
        let mut held = Vec::new();
        for n in 0..8 {
            let stop = Arc::new(AtomicBool::new(false));
            let signal = stop.clone();
            let rx = start_feed(
                client.clone(),
                playlist::route(format!("{base}/live.m3u8")),
                Arc::default(),
                Arc::new(move || signal.load(Ordering::Acquire)),
                NETWORK_SLOTS.clone(),
            )
            .unwrap();
            if n % 2 == 1 {
                serve(
                    &server,
                    "/live.m3u8",
                    "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=128000\nchild.m3u8\n",
                );
            }
            let req = server
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .unwrap();
            assert_eq!(
                req.url(),
                if n % 2 == 1 {
                    "/child.m3u8"
                } else {
                    "/live.m3u8"
                }
            );
            let mut out = req.into_writer();
            out.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n#EXTM3U\n")
                .unwrap();
            out.flush().unwrap();
            std::thread::sleep(Duration::from_millis(50));
            stop.store(true, Ordering::Release);
            drop(rx);
            let _ = out.write_all(b"# still here\n").and_then(|_| out.flush());
            held.push(out);
        }
        let until = Instant::now() + Duration::from_secs(1);
        while NETWORK_SLOTS.active.load(Ordering::Acquire) > 0 && Instant::now() < until {
            for writer in &mut held {
                let _ = writer.write_all(b"# drip\n").and_then(|_| writer.flush());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let remaining = NETWORK_SLOTS.active.load(Ordering::Acquire);
        let peer = std::thread::spawn(move || serve(&server, "/ok.wav", tone(8192, 512, 8000)));
        let source = open(RadioStation {
            url: format!("{base}/ok.wav"),
            ..Default::default()
        });
        assert_eq!(source.collect::<Vec<_>>(), vec![0.25; 512]);
        assert_eq!(remaining, 0);
        peer.join().unwrap();
        drop(held);
    });
}

#[test]
fn preferred_playlist_gets_one_child_before_fallback_even_at_route_limit() {
    with_deadlock_timeout(|| {
        for count in [2, playlist::MAX_CANDIDATES] {
            let server = Server::http("127.0.0.1:0").unwrap();
            let base = format!("http://{}", server.server_addr());
            let peer = std::thread::spawn(move || {
                serve(
                    &server,
                    "/first.pls",
                    "[playlist]\nFile1=preferred.wav\nFile2=unused.wav\n",
                );
                let next = server
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap()
                    .unwrap();
                let path = next.url().to_owned();
                next.respond(Response::from_data(wav())).unwrap();
                path
            });
            let source = open(RadioStation {
                url: format!("{base}/first.pls"),
                alternate_urls: (1..count).map(|n| format!("{base}/{n}.wav")).collect(),
                ..Default::default()
            });
            assert_eq!(source.count(), 2);
            assert_eq!(peer.join().unwrap(), "/preferred.wav");
        }
    });
}

#[test]
fn audio_magic_overrides_playlist_suffix_without_losing_the_prefix() {
    with_deadlock_timeout(|| {
        for mime in ["audio/wav", "application/octet-stream", "audio/x-mpegurl"] {
            let server = Server::http("127.0.0.1:0").unwrap();
            let url = format!("http://{}/audio.m3u", server.server_addr());
            let peer = std::thread::spawn(move || {
                let req = server
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap()
                    .unwrap();
                req.respond(
                    Response::from_data(tone(8192, 512, 8000))
                        .with_header(tiny_http::Header::from_bytes("Content-Type", mime).unwrap()),
                )
                .unwrap();
            });
            let source = open(RadioStation {
                url,
                ..Default::default()
            });
            assert_eq!(source.collect::<Vec<_>>(), vec![0.25; 512]);
            peer.join().unwrap();
        }
    });
}

#[test]
fn icy_alias_redirect_keeps_the_authority_path_and_query_across_hops() {
    with_deadlock_timeout(|| {
        for (scheme, extra) in [("icy", false), ("icyx", true), ("http", true)] {
            let server = Server::http("127.0.0.1:0").unwrap();
            let url = format!("http://{}/start", server.server_addr());
            let peer = std::thread::spawn(move || {
                let redirect =
                    |target: &str| {
                        let req = server
                            .recv_timeout(Duration::from_secs(2))
                            .unwrap()
                            .unwrap();
                        req.respond(Response::empty(302).with_header(
                            tiny_http::Header::from_bytes("Location", target).unwrap(),
                        ))
                        .unwrap();
                    };
                if extra {
                    redirect("/next");
                }
                redirect(&format!(
                    "{scheme}://{}/audio/a.wav?n=42",
                    server.server_addr()
                ));
                serve(&server, "/audio/a.wav?n=42", tone(8192, 512, 8000));
            });
            let source = open(RadioStation {
                url,
                ..Default::default()
            });
            assert_eq!(source.collect::<Vec<_>>(), vec![0.25; 512]);
            peer.join().unwrap();
        }
    });
}

#[test]
fn stereo_underrun_finishes_the_concealed_frame_before_resuming() {
    for missed in 1usize..=3 {
        let mut source = test_live_source(callbacks());
        source.channels = 2;
        let frame = [0.25, -0.25];
        source.pcm.push_samples(&frame, &|| false);
        assert_eq!(source.by_ref().take(2).collect::<Vec<_>>(), frame);
        for _ in 0..missed {
            assert!(source.next().is_some());
        }
        source.pcm.push_samples(&frame.repeat(3), &|| false);
        source.pcm.finish(None);
        let tail: Vec<_> = source.collect();
        assert_eq!(tail.len(), 6 + missed % 2);
        assert_eq!(&tail[missed % 2..], frame.repeat(3));
    }
}

#[test]
fn failed_preferred_child_yields_to_other_routes_and_empty_endlist_cannot_win() {
    with_deadlock_timeout(|| {
        let server = Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let peer = std::thread::spawn(move || {
            serve(&server, "/list.m3u", "list.m3u\nempty.m3u8\nunused.wav\n");
            serve(&server, "/empty.m3u8", "#EXTM3U\n#EXT-X-ENDLIST\n");
            serve(&server, "/backup.wav", wav());
        });
        let source = open(RadioStation {
            url: format!("{base}/list.m3u"),
            alternate_urls: vec![format!("{base}/backup.wav")],
            ..Default::default()
        });
        assert_eq!(source.count(), 2);
        peer.join().unwrap();
    });
}

#[test]
fn mixed_redirects_share_one_limit_and_reject_unsupported_schemes() {
    with_deadlock_timeout(|| {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/start", server.server_addr());
        let peer = std::thread::spawn(move || {
            for n in 0..12 {
                let target = match n {
                    0 => "ftp://127.0.0.1/unsupported".into(),
                    n if n % 2 == 0 => format!("icy://{}/hop", server.server_addr()),
                    _ => "/again".into(),
                };
                let req = server
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap()
                    .unwrap();
                req.respond(
                    Response::empty(302)
                        .with_header(tiny_http::Header::from_bytes("Location", target).unwrap()),
                )
                .unwrap();
            }
        });
        let client = build_stream_client(None).unwrap();
        let request = || {
            send_stream_request(&url, &|| false, |url| client.get(url))
                .err()
                .unwrap()
        };
        assert!(request().contains("不支持"));
        assert!(request().contains("次数过多"));
        peer.join().unwrap();
    });
}

#[test]
fn last_route_can_use_the_remaining_startup_budget() {
    assert_eq!(startup_route_budget(START_TIMEOUT, 0), START_TIMEOUT);
    let server = Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}/single.wav", server.server_addr());
    let peer = std::thread::spawn(move || {
        let req = server
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap();
        std::thread::sleep(ROUTE_TIMEOUT + Duration::from_millis(200));
        req.respond(Response::from_data(wav())).unwrap();
    });
    assert_eq!(
        open(RadioStation {
            url,
            ..Default::default()
        })
        .count(),
        2
    );
    peer.join().unwrap();
}

#[test]
fn cancellation_before_redirect_never_starts_another_request() {
    let server = Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let client = build_stream_client(None).unwrap();
    let slots = Arc::new(NetworkSlots {
        active: AtomicUsize::new(0),
    });
    let stop = Arc::new(AtomicBool::new(false));
    let mut requests = Vec::new();
    for _ in 0..MAX_NETWORK_WORKERS {
        let signal = stop.clone();
        let rx = start_feed(
            client.clone(),
            playlist::route(format!("{base}/list.m3u")),
            Arc::default(),
            Arc::new(move || signal.load(Ordering::Acquire)),
            slots.clone(),
        )
        .unwrap();
        requests.push(
            server
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .unwrap(),
        );
        drop(rx);
    }
    stop.store(true, Ordering::Release);
    for request in requests {
        request
            .respond(
                Response::empty(302)
                    .with_header(tiny_http::Header::from_bytes("Location", "/unexpected").unwrap()),
            )
            .unwrap();
    }
    let until = Instant::now() + Duration::from_secs(2);
    while slots.active.load(Ordering::Acquire) > 0 && Instant::now() < until {
        assert!(server
            .recv_timeout(Duration::from_millis(20))
            .unwrap()
            .is_none());
    }
    assert_eq!(slots.active.load(Ordering::Acquire), 0);
    let rx = start_feed(
        client,
        playlist::route(format!("{base}/new.wav")),
        Arc::default(),
        Arc::new(|| false),
        slots,
    )
    .unwrap();
    serve(&server, "/new.wav", wav());
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(2)),
        Ok(Feed::Audio(..))
    ));
}

#[test]
fn cancelled_silent_requests_release_slots_without_waiting_for_peer() {
    let server = Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let slots = Arc::new(NetworkSlots {
        active: AtomicUsize::new(0),
    });
    let client = build_stream_client(None).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let mut held = Vec::new();
    let mut feeds = Vec::new();
    for index in 0..MAX_NETWORK_WORKERS {
        let stopped = stop.clone();
        feeds.push(
            start_feed(
                client.clone(),
                playlist::route(format!("{base}/{index}.wav")),
                Arc::default(),
                Arc::new(move || stopped.load(Ordering::Acquire)),
                slots.clone(),
            )
            .unwrap(),
        );
        let request = server
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap();
        let mut writer = request.into_writer();
        // Half stall before the status line, half in the middle of the body.
        if index % 2 == 0 {
            writer
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nConnection: close\r\n\r\nRIFF",
                )
                .unwrap();
            writer.flush().unwrap();
            assert!(matches!(
                feeds[index].recv_timeout(Duration::from_secs(2)),
                Ok(Feed::Audio(..))
            ));
        }
        held.push(writer);
    }
    assert_eq!(slots.active.load(Ordering::Acquire), MAX_NETWORK_WORKERS);
    stop.store(true, Ordering::Release);
    let until = Instant::now() + Duration::from_secs(2);
    while slots.active.load(Ordering::Acquire) != 0 {
        assert!(
            Instant::now() < until,
            "cancelled network workers still hold permits"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(held);
}

#[test]
fn unsolicited_partial_segment_cannot_be_sent_or_committed() {
    for (status, range) in [(206, true), (206, false), (200, true)] {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/list.m3u8", server.server_addr());
        let peer = std::thread::spawn(move || {
            let req = server
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .unwrap();
            assert!(req.headers().iter().all(|h| !h.field.equiv("Range")));
            let mut body = tone(8192, 8192, 8000);
            body.truncate(8236);
            let mut reply = Response::from_data(body).with_status_code(status);
            if range {
                reply.add_header(
                    tiny_http::Header::from_bytes("Content-Range", "bytes 0-8235/16428").unwrap(),
                );
            }
            req.respond(reply).unwrap();
        });
        let cursor = Mutex::default();
        let (tx, rx) = bounded(8);
        let result = stream_hls(
            &build_stream_client(None).unwrap(),
            url,
            "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:77\n#EXTINF:1,\nseg.wav\n#EXT-X-ENDLIST\n".into(),
            &cursor,
            &tx,
            &|| false,
        );
        peer.join().unwrap();
        assert!(result.is_err());
        assert!(cursor.lock().last.is_none());
        assert!(rx.is_empty());
    }
}

#[test]
fn failed_playlist_child_does_not_displace_last_station_route() {
    let server = Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let peer = std::thread::spawn(move || {
        serve(&server, "/first.pls", "[playlist]\nFile1=dead.wav\n");
        for _ in 1..playlist::MAX_CANDIDATES {
            server
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .unwrap()
                .respond(Response::empty(404))
                .unwrap();
        }
        serve(&server, "/32.wav", wav());
    });
    let station = RadioStation {
        url: format!("{base}/first.pls"),
        alternate_urls: (1..=32).map(|n| format!("{base}/{n}.wav")).collect(),
        ..Default::default()
    };
    assert_eq!(open(station).count(), 2);
    peer.join().unwrap();
}
