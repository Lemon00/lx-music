//! Synthetic mono 8 kHz fragmented MP4. Each fragment contains one 1024-sample
//! AAC-LC frame: one long window, one noise band, no pulse, TNS or gain control.
//! No encoder, recorded audio or system codecs are needed to run the test.
pub(super) const FRAME: &[u8] = &[0x01, 0x44, 0x00, 0xb4, 0x30, 0x01, 0xc0];

fn atom(name: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let size = (data.len() as u32 + 8).to_be_bytes();
    [&size[..], name, data].concat()
}

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

pub(super) fn init() -> Vec<u8> {
    let ftyp = atom(b"ftyp", b"iso6\0\0\0\0iso6mp41");
    let matrix = [0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x40000000];
    let mut movie = vec![0, 0, 0, 8000, 0, 0x10000, 0x1000000, 0, 0];
    movie.extend(matrix);
    movie.extend([0, 0, 0, 0, 0, 0, 2]);
    let mut track = vec![7, 0, 0, 1, 0, 0, 0, 0, 0, 0x1000000];
    track.extend(matrix);
    track.extend([0, 0]);
    let mdhd = atom(b"mdhd", &words(&[0, 0, 0, 8000, 0, 0x55c40000]));
    let hdlr = atom(b"hdlr", &[&[0u8; 8][..], b"soun", &[0; 13]].concat());
    // ES descriptor, decoder configuration and AudioSpecificConfig (0x1588).
    let esds = atom(
        b"esds",
        &[
            0, 0, 0, 0, 3, 25, 0, 1, 0, 4, 17, 0x40, 0x15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5, 2,
            0x15, 0x88, 6, 1, 2,
        ],
    );
    let entry = words(&[0, 1, 0, 0, 0x10010, 0, 8000 << 16]);
    let mp4a = atom(b"mp4a", &[entry, esds].concat());
    let stbl = atom(
        b"stbl",
        &[
            atom(b"stsd", &[words(&[0, 1]), mp4a].concat()),
            atom(b"stts", &[0; 8]),
            atom(b"stsc", &[0; 8]),
            atom(b"stsz", &[0; 12]),
            atom(b"stco", &[0; 8]),
        ]
        .concat(),
    );
    let dref = atom(
        b"dref",
        &[words(&[0, 1]), atom(b"url ", &words(&[1]))].concat(),
    );
    let minf = atom(
        b"minf",
        &[atom(b"smhd", &[0; 8]), atom(b"dinf", &dref), stbl].concat(),
    );
    let mdia = atom(b"mdia", &[mdhd, hdlr, minf].concat());
    let trak = atom(b"trak", &[atom(b"tkhd", &words(&track)), mdia].concat());
    let trex = atom(b"trex", &words(&[0, 1, 1, 1024, FRAME.len() as u32, 0]));
    let moov = atom(
        b"moov",
        &[atom(b"mvhd", &words(&movie)), trak, atom(b"mvex", &trex)].concat(),
    );
    [ftyp, moov].concat()
}

pub(super) fn fragment(sequence: u32) -> Vec<u8> {
    let mfhd = atom(b"mfhd", &words(&[0, sequence]));
    let tfhd = atom(b"tfhd", &words(&[0x20000, 1])); // default-base-is-moof
    let tfdt = atom(b"tfdt", &words(&[0, (sequence - 1) * 1024]));
    let trun = atom(b"trun", &words(&[1, 1, 92])); // moof size + mdat header
    let traf = atom(b"traf", &[tfhd, tfdt, trun].concat());
    let moof = atom(b"moof", &[mfhd, traf].concat());
    assert_eq!(moof.len() + 8, 92);
    [moof, atom(b"mdat", FRAME)].concat()
}
