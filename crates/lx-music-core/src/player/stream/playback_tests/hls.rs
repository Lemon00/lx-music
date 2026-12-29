//! Exercise the real HLS reader and decoder without a device or an external station.
use super::*;

fn decode(rx: Receiver<Feed>) -> Vec<f32> {
    let Feed::Audio(bytes, hint) = rx.recv().unwrap() else {
        panic!("missing audio")
    };
    let reader = StreamReader {
        on_meta: callbacks().on_meta,
        rx,
        boundary: Arc::default(),
        ended: Arc::default(),
        chunk: io::Cursor::new(bytes),
        deadline: Arc::new(Mutex::new(Instant::now() + Duration::from_secs(2))),
        cancelled: Arc::new(|| false),
    };
    let pcm = PcmRing::new();
    decode_stream_loop(reader, hint, &pcm, None, |fmt, _| {
        assert_eq!(fmt, (1, 8000))
    })
    .unwrap();
    let samples = pcm.inner.lock().buf.drain(..).collect();
    samples
}

fn read_two(text: &str, reply: impl FnOnce(Server) + Send + 'static) -> Receiver<Feed> {
    let server = Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}/live.m3u8", server.server_addr());
    let responder = std::thread::spawn(move || reply(server));
    // read_two deliberately decodes only after both complete fixtures were sent.
    let (tx, rx) = bounded(64);
    let cursor = Mutex::new(HlsCursor::default());
    let result = stream_hls(
        &build_stream_client(None).unwrap(),
        url,
        text.into(),
        &cursor,
        &tx,
        &|| cursor.lock().last.as_ref().is_some_and(|s| s.sequence == 1),
    );
    responder.join().unwrap();
    result.unwrap();
    rx
}

#[test]
fn hls_discontinuity_drains_pcm_and_reprobes_after_a_rate_change() {
    with_deadlock_timeout(|| {
        let rx = read_two(
            "#EXTM3U\n#EXTINF:1,\na.wav\n#EXT-X-DISCONTINUITY\n#EXTINF:1,\nb.wav\n",
            |s| {
                serve(&s, "/a.wav", tone(8192, 1024, 8000));
                serve(&s, "/b.wav", tone(-16384, 4096, 16000));
            },
        );
        let samples = decode(rx);
        assert_eq!(samples.len(), 3072);
        assert!(samples[..1024].iter().all(|&x| x == 0.25));
        assert!(samples[1024..].iter().all(|&x| x == -0.5));
    });
}

#[test]
fn hls_discontinuity_reuses_map_declaration_but_not_aac_decoder_state() {
    with_deadlock_timeout(|| {
        let rx = read_two("#EXTM3U\n#EXT-X-MAP:URI=\"init\"\n#EXTINF:1,\na\n#EXT-X-DISCONTINUITY\n#EXTINF:1,\nb\n", |s| {
            for path in ["/a", "/b"] {
                serve(&s, "/init", fmp4::init());
                serve(&s, path, fmp4::fragment(1));
            }
        });
        let samples = decode(rx);
        assert_eq!(samples.len(), 2048);
        assert!(samples[..1024].iter().any(|x| x.abs() > 1e-6));
        assert_eq!(&samples[..1024], &samples[1024..]);
    });
}

#[test]
fn hls_discontinuity_drops_stale_transport_pid_across_a_sliding_window() {
    with_deadlock_timeout(|| {
        let rx = read_two("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-DISCONTINUITY-SEQUENCE:7\n#EXTINF:1,\na.ts\n", |s| {
            let [pat, pmt, mut pes] = super::super::tests::ts_audio_packets();
            serve(&s, "/a.ts", [pat, pmt, pes].concat());
            serve(&s, "/live.m3u8", "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:1\n#EXT-X-DISCONTINUITY-SEQUENCE:8\n#EXTINF:1,\nb.ts\n");
            let stale = pes;
            pes[13..18].copy_from_slice(b"next!");
            serve(&s, "/b.ts", [stale, pat, pmt, pes].concat());
        });
        let bytes: Vec<_> = rx
            .try_iter()
            .filter_map(|f| match f {
                Feed::Audio(bytes, _) => Some(bytes),
                _ => None,
            })
            .collect();
        assert_eq!(bytes.len(), 2);
        assert_eq!(bytes[1].len(), 175);
        assert!(bytes[1].starts_with(b"next!"));
    });
}

fn ephemeral_key() -> [u8; 16] {
    let mut bytes = [0; 16];
    getrandom::getrandom(&mut bytes).unwrap();
    bytes
}

fn encrypted(plain: &[u8], key: &[u8; 16], iv: u128) -> Vec<u8> {
    use aes::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
    cbc::Encryptor::<aes::Aes128>::new(key.into(), &iv.to_be_bytes().into())
        .encrypt_padded_vec_mut::<Pkcs7>(plain)
}

#[test]
fn hls_key_default_iv_uses_each_media_sequence_and_keeps_streaming() {
    with_deadlock_timeout(|| {
        let rx = read_two(
            "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"keys/key,a\"\n#EXTINF:1,\na\n#EXTINF:1,\nb\n",
            |s| {
                let key = ephemeral_key();
                serve(&s, "/keys/key,a", key);
                let data = tone(8192, 20000, 8000);
                serve(&s, "/a", encrypted(&data[..20001], &key, 0));
                serve(&s, "/b", encrypted(&data[20001..], &key, 1));
            },
        );
        let samples = decode(rx);
        assert_eq!(samples.len(), 20000);
        assert!(samples.iter().all(|&x| x == 0.25));
    });
}

#[test]
fn hls_key_map_uses_declaration_key_then_rotation_and_clear_audio() {
    with_deadlock_timeout(|| {
        let rx = read_two("#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"key\",IV=0x10\n\
            #EXT-X-MAP:URI=\"init\"\n#EXT-X-KEY:METHOD=AES-128,KEYFORMAT=\"identity\",URI=\"rotated\",IV=0x20\n\
            #EXTINF:1,\na\n#EXT-X-KEY:METHOD=NONE\n#EXTINF:1,\nb\n", |s| {
            let key = ephemeral_key();
            serve(&s, "/key", key);
            serve(&s, "/init", encrypted(&fmp4::init(), &key, 16));
            let key = ephemeral_key();
            serve(&s, "/rotated", key);
            serve(&s, "/a", encrypted(&fmp4::fragment(1), &key, 32));
            serve(&s, "/b", fmp4::fragment(2));
        });
        let samples = decode(rx);
        assert_eq!(samples.len(), 2048);
        assert!(samples.iter().any(|x| x.abs() > 1e-6));
    });
}

#[test]
fn hls_key_rejects_unsupported_or_ambiguous_encryption_instead_of_sending_ciphertext() {
    for attrs in [
        "METHOD=SAMPLE-AES,URI=\"k\"",
        "METHOD=AES-128",
        "METHOD=NONE,URI=\"k\"",
        "METHOD=AES-128,URI=\"k\",KEYFORMAT=\"other\"",
        "METHOD=AES-128,URI=\"k\",IV=0xxyz",
        "METHOD=AES-128,URI=\"k\"\n#EXT-X-MAP:URI=\"init\"",
        "METHOD=AES-128,URI=\"file:///k\"",
    ] {
        let text = format!("#EXTM3U\n#EXT-X-KEY:{attrs}\n#EXTINF:1,\nmedia\n");
        assert!(playlist::try_parse_hls_segments(&text, "https://example.test/live").is_err());
    }
}

#[test]
fn hls_key_bad_length_or_incomplete_block_cannot_commit_a_segment() {
    with_deadlock_timeout(|| {
        for size in [15, 17, 16] {
            let server = Server::http("127.0.0.1:0").unwrap();
            let url = format!("http://{}/live.m3u8", server.server_addr());
            let responder = std::thread::spawn(move || {
                let mut key = ephemeral_key().to_vec();
                key.resize(size, 0);
                let request = server
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap()
                    .unwrap();
                assert_eq!(request.url(), "/key");
                request
                    .respond(Response::from_data(key).with_chunked_threshold(1))
                    .unwrap();
                if size == 16 {
                    serve(&server, "/media", [0; 15]);
                }
            });
            let (tx, rx) = bounded(4);
            let cursor = Mutex::new(HlsCursor::default());
            let err = stream_hls(
                &build_stream_client(None).unwrap(),
                url,
                "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"key\"\n#EXTINF:1,\nmedia\n".into(),
                &cursor,
                &tx,
                &|| false,
            )
            .unwrap_err();
            responder.join().unwrap();
            assert!(!err.contains("http"));
            assert!(rx.is_empty());
            assert!(cursor.lock().last.is_none());
        }
    });
}

#[test]
fn hls_part_plays_available_audio_before_full_segment_and_skips_full_replay() {
    with_deadlock_timeout(|| {
        let a = "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PART-INF:PART-TARGET=0.2\n\
            #EXT-X-PART:DURATION=0.2,URI=\"a\",INDEPENDENT=YES\n#EXT-X-PART:DURATION=0.2,URI=\"b\"\n";
        let rx = read_two(a, move |s| {
            let data = tone(-8192, 4000, 8000);
            serve(&s, "/a", &data[..1000]);
            serve(&s, "/b", &data[1000..2000]);
            serve(
                &s,
                "/live.m3u8",
                format!(
                    "{a}#EXT-X-PART:DURATION=0.2,URI=\"c\"\n#EXTINF:0.6,\nabc\n\
                #EXT-X-PART:DURATION=0.2,URI=\"d\"\n#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"future\"\n"
                ),
            );
            serve(&s, "/c", &data[2000..3000]);
            serve(&s, "/d", &data[3000..]);
        });
        let samples = decode(rx);
        assert_eq!(samples.len(), 4000);
        assert!(samples.iter().all(|&x| x == -0.25));
    });
}

#[test]
fn hls_part_uses_complete_history_and_trailing_partial_range_only() {
    with_deadlock_timeout(|| {
        let rx = read_two(
            "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PART:DURATION=0.1,URI=\"old\"\n\
            #EXTINF:0.1,\nfull\n#EXT-X-PART:DURATION=0.1,URI=\"audio\",BYTERANGE=\"4@2\"\n",
            |s| {
                serve(&s, "/full", "abcd");
                serve_file_range(&s, b"..efgh..", 2..6);
            },
        );
        let mut audio = Vec::new();
        for item in rx.try_iter() {
            let Feed::Audio(chunk, _) = item else {
                panic!("expected audio")
            };
            audio.extend_from_slice(&chunk);
        }
        assert_eq!(audio, b"abcdefgh");
    });
}

#[test]
fn hls_media_follows_default_audio_of_the_selected_group_not_the_video() {
    with_deadlock_timeout(|| {
        let rx = read_two(
            "#EXTM3U\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"other\",DEFAULT=YES,URI=\"wrong\"\n\
            #EXT-X-STREAM-INF:BANDWIDTH=128000,CODECS=\"avc1,mp4a.40.2\",AUDIO=\"radio\"\nvideo\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"radio\",AUTOSELECT=YES,URI=\"alt\"\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"radio\",DEFAULT=YES,URI=\"en/audio,mix.m3u8\"\n",
            |s| {
                serve(
                    &s,
                    "/en/audio,mix.m3u8",
                    "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\na\n#EXTINF:1,\nb\n",
                );
                let data = tone(4096, 4096, 8000);
                serve(&s, "/en/a", &data[..200]);
                serve(&s, "/en/b", &data[200..]);
            },
        );
        let samples = decode(rx);
        assert_eq!(samples.len(), 4096);
        assert!(samples.iter().all(|&x| x == 0.125));
    });
}

#[test]
fn hls_id3_drops_metadata_before_each_packed_audio_payload() {
    with_deadlock_timeout(|| {
        let rx = read_two("#EXTM3U\n#EXTINF:1,\na.aac\n#EXTINF:1,\nb.aac\n", |s| {
            let mut tag = b"ID3\x04\0\0\0\x01\0\x04".to_vec();
            tag.resize(10 + 16388, 0);
            tag.extend(b"first");
            serve(&s, "/a.aac", tag);
            serve(&s, "/b.aac", b"ID3\x03\0\0\0\0\0\x03abcsecond".as_slice());
        });
        let mut data = Vec::new();
        for item in rx.try_iter() {
            let Feed::Audio(chunk, _) = item else {
                panic!("expected audio")
            };
            data.extend_from_slice(&chunk);
        }
        assert_eq!(data.len(), 11);
        assert_eq!(data, b"firstsecond");
    });
}

fn split_table(original: &[u8; 188], at: usize) -> Vec<u8> {
    let mut head = *original;
    head[3] = 0x30;
    head[4] = (183 - at) as u8;
    head[5] = 0;
    head[188 - at..].copy_from_slice(&original[4..4 + at]);
    let mut tail = *original;
    tail[1] &= !0x40;
    tail[3] = 0x11;
    tail[4..188 - at].copy_from_slice(&original[4 + at..]);
    [head, tail].concat()
}

#[test]
fn hls_ts_reassembles_pat_and_pmt_split_across_packets() {
    let [pat, pmt, pes] = super::super::tests::ts_audio_packets();
    let stream = [split_table(&pat, 3), split_table(&pmt, 12), pes.to_vec()].concat();
    let mut ts = TsAudioExtractor::default();
    let bytes: Vec<_> = stream.chunks(53).flat_map(|chunk| ts.push(chunk)).collect();
    assert_eq!(bytes.len(), 175);
    assert_eq!(bytes, pes[13..]);
}

#[test]
fn hls_ts_ignores_transport_errors_until_the_next_pes_start() {
    let [pat, pmt, pes] = super::super::tests::ts_audio_packets();
    let mut broken = pes;
    broken[1] |= 0x80;
    let mut tail = pes;
    tail[1] &= !0x40;
    let mut ts = TsAudioExtractor::default();
    assert!(ts.push(&[pat, pmt, broken, tail].concat()).is_empty());
    assert_eq!(ts.push(&pes), pes[13..]);
}

#[test]
fn hls_discontinuity_unnumbered_reused_path_does_not_repeat_or_mask_a_new_period() {
    let parse = |dsn| {
        playlist::parse_hls_segments(&format!("#EXTM3U\n#EXT-X-DISCONTINUITY-SEQUENCE:{dsn}\n#EXTINF:1,\nchunk\n#EXT-X-DISCONTINUITY\n#EXTINF:1,\nchunk\n"), "https://example.test/index")
    };
    let first = parse(7);
    let mut cursor = HlsCursor::default();
    cursor.begin(&first.segments[1]);
    cursor.commit(0);
    assert_eq!(cursor.first_new_playlist(&first), 2);
    assert_eq!(cursor.first_new_playlist(&parse(8)), 1);
    assert_eq!(cursor.first_new_playlist(&parse(10)), 0);
}

#[test]
fn audit_endlist_starts_at_first_segment_drains_all_periods_once() {
    with_deadlock_timeout(|| {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/vod.m3u8", server.server_addr());
        let responder = std::thread::spawn(move || {
            serve(&server,"/vod.m3u8", "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\na.wav\n#EXT-X-DISCONTINUITY\n#EXTINF:1,\nb.wav\n#EXT-X-DISCONTINUITY\n#EXTINF:1,\nc.wav\n#EXT-X-ENDLIST\n");
            for (i, path) in ["/a.wav", "/b.wav", "/c.wav"].into_iter().enumerate() {
                serve(&server, path, tone(4096 * (i as i16 + 1), 512, 8000));
            }
            assert!(server
                .recv_timeout(Duration::from_millis(900))
                .unwrap()
                .is_none());
        });
        let source = open(RadioStation {
            url,
            ..Default::default()
        });
        let samples: Vec<_> = source.take(1537).collect();
        assert_eq!(samples.len(), 1536);
        for (i, period) in samples.chunks(512).enumerate() {
            assert!(period.iter().all(|&x| x == (i + 1) as f32 / 8.0));
        }
        responder.join().unwrap();
    });
}

#[test]
fn audit_resampled_discontinuity_keeps_fraction_across_wav_packets() {
    with_deadlock_timeout(|| {
        let rx = read_two(
            "#EXTM3U\n#EXTINF:1,\na.wav\n#EXT-X-DISCONTINUITY\n#EXTINF:1,\nb.wav\n",
            |s| {
                serve(&s, "/a.wav", tone(8192, 512, 8000));
                serve(&s, "/b.wav", tone(4096, 44100, 44100));
            },
        );
        let samples = decode(rx);
        assert_eq!(samples.len(), 512 + 8000);
        assert!(samples[512..].iter().all(|&x| x == 0.125));
    });
}

#[test]
fn audit_stable_route_needs_consumption_not_only_a_full_prebuffer() {
    with_deadlock_timeout(|| {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/stable.wav", server.server_addr());
        let responder =
            std::thread::spawn(move || serve(&server, "/stable.wav", tone(8192, 160000, 8000)));
        let (tx, rx) = mpsc::channel();
        let mut source = open_live_source(
            vec![playlist::route(url)],
            None,
            1,
            Arc::new(AtomicU64::new(1)),
            LiveCallbacks {
                on_route: Arc::new(move |index, attempt, phase| {
                    if phase == "播放稳定" {
                        tx.send((index, attempt)).unwrap();
                    }
                }),
                ..callbacks()
            },
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(80));
        assert!(rx.try_recv().is_err());
        // Do not count concealment during underflow. Pull only data already buffered.
        for _ in 0..100 {
            while source.local_pos < source.local_samples.len()
                || !source.pcm.inner.lock().buf.is_empty()
            {
                assert_eq!(source.next(), Some(0.25));
            }
            if source.pcm.is_finished() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(rx.recv_timeout(Duration::from_secs(1)).unwrap(), (0, 1));
        assert!(rx.try_recv().is_err());
        responder.join().unwrap();
    });
}

#[test]
fn hls_retry_requires_the_original_body_and_new_audio_before_endlist() {
    with_deadlock_timeout(|| {
        // HTTP length includes ID3; the decoder's acknowledged prefix does not.
        let tag = b"ID3\x03\0\0\0\0\0\x03abc";
        let mut data = tag.to_vec();
        data.extend(tone(8192, 4096, 8000));
        let prefix = tag.len() + 44 + 4096;
        data[prefix..].copy_from_slice(&(-8192i16).to_le_bytes().repeat(2048));
        let mut accepted = Vec::new();
        for (length, chunked, known) in [
            (0, false, true),
            (prefix / 2, false, false),
            (prefix, false, false),
            (prefix / 2, false, true),
            (prefix, false, true),
            (prefix + 64, false, true),
            (prefix + 64, true, true),
            (data.len(), true, true),
        ] {
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/live.m3u8", server.local_addr().unwrap());
            let body = data.clone();
            let responder = std::thread::spawn(move || {
                let request = || {
                    let (stream, path) = request_path(server.accept().unwrap().0);
                    assert_eq!(path, "/a.wav");
                    stream
                };
                let mut writer = request();
                if known {
                    write!(
                        writer,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .unwrap();
                } else {
                    // Incomplete chunked response: no original length to compare.
                    write!(
                        writer,
                        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{prefix:x}\r\n"
                    )
                    .unwrap();
                }
                writer.write_all(&body[..prefix]).unwrap();
                drop(writer);
                let mut retry = request();
                if chunked {
                    write!(
                        retry,
                        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{length:x}\r\n"
                    )
                    .unwrap();
                    retry.write_all(&body[..length]).unwrap();
                    retry.write_all(b"\r\n0\r\n\r\n").unwrap();
                } else {
                    write!(retry, "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n").unwrap();
                    retry.write_all(&body[..length]).unwrap();
                }
            });
            let cursor = Mutex::default();
            let (tx, rx) = bounded(16);
            let result = stream_hls(
                &build_stream_client(None).unwrap(),
                url,
                "#EXTM3U\n#EXTINF:1,\na.wav\n#EXT-X-ENDLIST\n".into(),
                &cursor,
                &tx,
                &|| false,
            );
            responder.join().unwrap();
            drop(tx);
            if result.is_err() {
                assert!(cursor
                    .lock()
                    .pending
                    .as_ref()
                    .is_some_and(|pending| pending.audio_bytes >= prefix - tag.len()));
            }
            if length == data.len() {
                result.unwrap();
                assert!(cursor.lock().last.is_some());
                let samples = decode(rx);
                assert_eq!(samples.len(), 4096);
                assert!(samples[..2048].iter().all(|&s| s == 0.25));
                assert!(samples[2048..].iter().all(|&s| s == -0.25));
            } else if result.is_ok()
                || cursor.lock().last.is_some()
                || rx.try_iter().any(|f| matches!(f, Feed::End))
            {
                accepted.push((length, chunked, known));
            }
        }
        assert!(accepted.is_empty(), "accepted short retries: {accepted:?}");
    });
}

#[test]
fn reconnect_endlist_after_503_neither_replays_nor_opens_backup() {
    with_deadlock_timeout(|| {
        let server = Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let peer = std::thread::spawn(move || {
            let list =
                "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:7\n#EXTINF:1,\na.wav\n";
            serve(&server, "/live.m3u8", list);
            serve(&server, "/a.wav", tone(8192, 4096, 8000));
            let failed = server
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .unwrap();
            assert_eq!(failed.url(), "/live.m3u8");
            failed.respond(Response::empty(503)).unwrap();
            serve(&server, "/live.m3u8", format!("{list}#EXT-X-ENDLIST\n"));
            server
        });
        let source = open(RadioStation {
            url: format!("{base}/live.m3u8"),
            alternate_urls: vec![format!("{base}/backup")],
            ..Default::default()
        });
        let server = peer.join().unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !source.pcm.inner.lock().finished {
            assert!(
                server.try_recv().unwrap().is_none(),
                "unexpected retry or fallback"
            );
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(source.pcm.inner.lock().fatal_err.is_none());
        assert_eq!(source.collect::<Vec<_>>(), vec![0.25; 4096]);
    });
}

#[test]
fn gap_skips_the_missing_segment_and_resumes_at_the_next_period() {
    with_deadlock_timeout(|| {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/live.m3u8", server.server_addr());
        let peer = std::thread::spawn(move || {
            serve(&server, "/a.wav", tone(8192, 1024, 8000));
            serve(&server, "/b.wav", tone(-8192, 1024, 8000));
        });
        let (tx, rx) = bounded(16);
        let cursor = Mutex::default();
        stream_hls(&build_stream_client(None).unwrap(),url,
            "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:7\n#EXTINF:1,\na.wav\n#EXTINF:1,\n#EXT-X-GAP\nmissing.wav\n#EXT-X-DISCONTINUITY\n#EXTINF:1,\nb.wav\n#EXT-X-ENDLIST\n".into(),&cursor,&tx,&||false).unwrap();
        peer.join().unwrap();
        assert_eq!(cursor.lock().last.as_ref().unwrap().sequence, 9);
        drop(tx);
        let samples = decode(rx);
        assert_eq!(samples.len(), 2048);
        assert!(samples[..1024].iter().all(|&x| x == 0.25));
        assert!(samples[1024..].iter().all(|&x| x == -0.25));
    });
}
