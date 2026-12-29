use super::*;

fn decode_bytes(bytes: Vec<u8>, expected_fmt: (u16, u32)) -> Vec<f32> {
    let (tx, rx) = bounded(1);
    drop(tx);
    let reader = StreamReader {
        on_meta: callbacks().on_meta,
        rx,
        boundary: Arc::default(),
        ended: Arc::default(),
        chunk: io::Cursor::new(bytes.into_boxed_slice()),
        deadline: Arc::new(Mutex::new(Instant::now() + Duration::from_secs(2))),
        cancelled: Arc::new(|| false),
    };
    let pcm = PcmRing::new();
    decode_stream_loop(reader, None, &pcm, None, |fmt, _| {
        assert_eq!(fmt, expected_fmt)
    })
    .unwrap();
    let samples = pcm.inner.lock().buf.drain(..).collect();
    samples
}

pub(super) fn ogg_opus() -> Vec<u8> {
    use symphonia::core::{checksum::Crc32, io::Monitor};
    let mut bytes = Vec::new();
    let mut page = |number: u32, flags, granule: u64, packet: &[u8]| {
        let mut data = b"OggS\0".to_vec();
        data.push(flags);
        data.extend(granule.to_le_bytes());
        data.extend(1u32.to_le_bytes());
        data.extend(number.to_le_bytes());
        data.extend([0, 0, 0, 0, 1, packet.len() as u8]);
        data.extend(packet);
        let mut crc = Crc32::new(0);
        crc.process_buf_bytes(&data);
        data[22..26].copy_from_slice(&crc.crc().to_le_bytes());
        bytes.extend(data);
    };
    page(0, 2, 0, b"OpusHead\x01\x01\x78\0\x80\xbb\0\0\0\0\0");
    page(1, 0, 0, b"OpusTags\0\0\0\0\0\0\0\0");
    for i in 1..=3 {
        page(
            i + 1,
            if i == 3 { 4 } else { 0 },
            i as u64 * 960,
            &[0xf8, 0xff, 0xfe],
        );
    }
    bytes
}

#[cfg(target_os = "linux")]
#[test]
fn ogg_opus_decodes_silence_and_applies_header_preskip() {
    let pcm = decode_bytes(ogg_opus(), (1, 48000));
    assert_eq!(pcm.len(), 3 * 960 - 120);
    assert!(pcm.iter().all(|x| x.abs() < 1e-5));
}

#[test]
fn ts_latm_single_program_reuses_mux_configuration_and_decodes_aac_lc() {
    let [pat, mut pmt, mut pes] = super::super::tests::ts_audio_packets();
    pmt[17] = 0x11;
    let mut stream = [pat, pmt].concat();
    for first in [true, false] {
        // AudioMuxElement: one same-time-framed AAC-LC layer, 8 kHz, mono.
        let mut bits = if first {
            "0010000000000000".to_owned() + "0001010110001000" + "0001111111100"
        } else {
            "1".into()
        };
        bits.push_str("00000111");
        for &byte in super::fmp4::FRAME {
            bits.push_str(&format!("{byte:08b}"));
        }
        while bits.len() % 8 != 0 {
            bits.push('0');
        }
        let mut loas = vec![0x56, 0xe0, (bits.len() / 8) as u8];
        for start in (0..bits.len()).step_by(8) {
            loas.push(u8::from_str_radix(&bits[start..start + 8], 2).unwrap());
        }
        let start = 188 - loas.len() - 9;
        pes.copy_within(4..13, start);
        pes[3] = 0x30;
        pes[4] = (start - 5) as u8;
        pes[5] = 0;
        pes[start + 9..].copy_from_slice(&loas);
        stream.extend(pes);
    }
    let bytes = TsAudioExtractor::default().push(&stream);
    assert!(bytes.starts_with(&[0xff, 0xf1]), "not ADTS");
    let pcm = decode_bytes(bytes, (1, 8000));
    assert_eq!(pcm.len(), 2048);
    assert!(pcm.iter().any(|x| x.abs() > 1e-6));
}

#[test]
fn hls_prefers_full_aac_lc_over_core_only_he_aac_when_offered() {
    let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=96000,CODECS=\"mp4a.40.2\"\nlc\n\
        #EXT-X-STREAM-INF:BANDWIDTH=128000,CODECS=\"mp4a.40.29\"\nhe\n";
    let base = "https://example.test/";
    assert_eq!(
        select_hls_variant(master, base).as_deref(),
        Some("https://example.test/lc")
    );
    assert_eq!(
        select_hls_variant(
            &master[master.find("#EXT-X-STREAM-INF:BANDWIDTH=128").unwrap()..],
            base
        )
        .as_deref(),
        Some("https://example.test/he")
    );
}
