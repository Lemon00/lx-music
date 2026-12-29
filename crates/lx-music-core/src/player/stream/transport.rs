/// Lightweight MPEG-TS elementary audio extractor (PAT -> PMT -> audio PID -> PES payload).
#[derive(Default)]
pub struct TsAudioExtractor {
    buf: Vec<u8>,
    pmt_pid: Option<u16>,
    pub(super) audio_pid: Option<u16>,
    pat: PsiSection,
    pmt: PsiSection,
    awaiting_pes: bool,
    latm: Option<Latm>,
}

impl TsAudioExtractor {
    pub(super) fn reset_partial_packet(&mut self) {
        self.buf.clear();
        if let Some(latm) = &mut self.latm {
            latm.bytes.clear();
        }
        self.pat.reset();
        self.pmt.reset();
    }

    pub fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        let mut pos = 0usize;

        while self.buf.len().saturating_sub(pos) >= 188 {
            if self.buf[pos] != 0x47 {
                if let Some(rel) = self.buf[pos..].iter().position(|&b| b == 0x47) {
                    pos += rel;
                    continue;
                }
                self.buf.clear();
                return out;
            }
            if self.buf.len() - pos < 188 {
                break;
            }
            let mut pkt = [0u8; 188];
            pkt.copy_from_slice(&self.buf[pos..pos + 188]);
            pos += 188;
            self.process_packet(&pkt, &mut out);
        }

        if pos > 0 {
            self.buf.drain(0..pos);
        }
        out
    }

    fn process_packet(&mut self, pkt: &[u8], out: &mut Vec<u8>) {
        let pusi = (pkt[1] & 0x40) != 0;
        let pid = (((pkt[1] & 0x1F) as u16) << 8) | (pkt[2] as u16);
        if pkt[1] & 0x80 != 0 {
            // The transport layer flagged uncorrectable data. Neither a
            // partial table nor the remainder of this PES is trustworthy.
            if pid == 0 {
                self.pat.reset();
            }
            if Some(pid) == self.pmt_pid {
                self.pmt.reset();
            }
            if Some(pid) == self.audio_pid {
                self.awaiting_pes = true;
                if let Some(latm) = &mut self.latm {
                    latm.bytes.clear();
                }
            }
            return;
        }
        let counter = pkt[3] & 0xf;
        let afc = (pkt[3] >> 4) & 0x03;
        if afc == 0 || afc == 2 {
            return;
        }
        let mut offset = 4usize;
        if afc == 3 {
            let af_len = pkt[4] as usize;
            offset = 5 + af_len;
        }
        if offset >= 188 {
            return;
        }
        let payload = &pkt[offset..];

        if pid == 0x0000 {
            if let Some(pmt) = self.pat.push(payload, pusi, counter, parse_pat) {
                if self.pmt_pid != Some(pmt) {
                    self.pmt.reset();
                    self.audio_pid = None;
                    self.latm = None;
                }
                self.pmt_pid = Some(pmt);
            }
            return;
        }
        if Some(pid) == self.pmt_pid {
            if let Some((audio, latm)) = self.pmt.push(payload, pusi, counter, parse_pmt) {
                if self.audio_pid != Some(audio) || self.latm.is_some() != latm {
                    self.latm = latm.then(Latm::default);
                }
                self.audio_pid = Some(audio);
            }
            return;
        }
        if Some(pid) == self.audio_pid {
            if self.awaiting_pes && !pusi {
                return;
            }
            self.awaiting_pes = false;
            let es = if pusi
                && payload.len() >= 9
                && payload[0] == 0x00
                && payload[1] == 0x00
                && payload[2] == 0x01
            {
                let pes_hdr_len = payload[8] as usize;
                let start = 9 + pes_hdr_len;
                if start < payload.len() {
                    &payload[start..]
                } else {
                    &[]
                }
            } else {
                payload
            };
            if let Some(latm) = &mut self.latm {
                latm.push(es, out);
            } else {
                out.extend_from_slice(es);
            }
        }
    }
}

fn parse_pat(sec: &[u8]) -> Option<u16> {
    if sec.len() < 12 || sec[0] != 0x00 {
        return None;
    }
    let sec_len = (((sec[1] & 0x0F) as usize) << 8) | (sec[2] as usize);
    let end = (3 + sec_len).min(sec.len()).saturating_sub(4);
    let mut i = 8usize;
    while i + 4 <= end {
        let prog_num = ((sec[i] as u16) << 8) | (sec[i + 1] as u16);
        let pmt_pid = (((sec[i + 2] & 0x1F) as u16) << 8) | (sec[i + 3] as u16);
        if prog_num != 0 {
            return Some(pmt_pid);
        }
        i += 4;
    }
    None
}

fn parse_pmt(sec: &[u8]) -> Option<(u16, bool)> {
    if sec.len() < 16 || sec[0] != 0x02 {
        return None;
    }
    let sec_len = (((sec[1] & 0x0F) as usize) << 8) | (sec[2] as usize);
    let end = (3 + sec_len).min(sec.len()).saturating_sub(4);
    let prog_info_len = (((sec[10] & 0x0F) as usize) << 8) | (sec[11] as usize);
    let mut i = 12 + prog_info_len;
    while i + 5 <= end {
        let stream_type = sec[i];
        let elem_pid = (((sec[i + 1] & 0x1F) as u16) << 8) | (sec[i + 2] as u16);
        let es_info_len = (((sec[i + 3] & 0x0F) as usize) << 8) | (sec[i + 4] as usize);
        if matches!(stream_type, 0x03 | 0x04 | 0x0F | 0x11) {
            return Some((elem_pid, stream_type == 0x11));
        }
        i += 5 + es_info_len;
    }
    None
}

// PAT and PMT sections may cross both HTTP reads and TS packets. Preserve at
// most one section per table. The pointer may finish the preceding section.
#[derive(Default)]
struct PsiSection {
    bytes: Vec<u8>,
    next: u8,
}

impl PsiSection {
    fn reset(&mut self) {
        self.bytes.clear();
    }

    fn push<T>(
        &mut self,
        payload: &[u8],
        start: bool,
        counter: u8,
        parse: fn(&[u8]) -> Option<T>,
    ) -> Option<T> {
        if self.next != counter {
            self.reset();
        }
        self.next = (counter + 1) & 15;
        if !start {
            if self.bytes.is_empty() {
                return None;
            }
            return self.append(payload, parse);
        }
        let (&pointer, tail) = payload.split_first()?;
        let Some((end, first)) = tail.split_at_checked(pointer as usize) else {
            self.reset();
            return None;
        };
        let previous = if self.bytes.is_empty() {
            None
        } else {
            self.append(end, parse)
        };
        self.reset();
        self.append(first, parse).or(previous)
    }

    fn append<T>(&mut self, data: &[u8], parse: fn(&[u8]) -> Option<T>) -> Option<T> {
        self.bytes.extend_from_slice(data);
        if self.bytes.len() < 3 {
            return None;
        }
        let size = 3 + (usize::from(self.bytes[1] & 15) << 8) + usize::from(self.bytes[2]);
        if size > 1024 {
            self.reset();
            return None;
        }
        let result = parse(self.bytes.get(..size)?);
        self.reset();
        result
    }
}

// LOAS packets can span PES payloads. Only unpack the single-program,
// single-layer AAC-LC configuration representable as ADTS. Never forward
// unsupported mux configurations as raw AAC, or reuse a rejected config.
#[derive(Default)]
struct Latm {
    bytes: Vec<u8>,
    config: Option<(u8, u8)>,
}

impl Latm {
    fn push(&mut self, payload: &[u8], out: &mut Vec<u8>) {
        self.bytes.extend_from_slice(payload);
        let mut pos = 0;
        while self.bytes.len() - pos >= 3 {
            let buf = &self.bytes[pos..];
            if buf[0] != 0x56 || buf[1] & 0xe0 != 0xe0 {
                pos += 1;
                continue;
            }
            let end = 3 + ((usize::from(buf[1]) & 31) << 8) + usize::from(buf[2]);
            if buf.len() < end {
                break;
            }
            if Self::unpack(&buf[3..end], &mut self.config, out).is_none() {
                self.config = None;
            }
            pos += end;
        }
        self.bytes.drain(..pos);
    }

    fn unpack(frame: &[u8], config: &mut Option<(u8, u8)>, out: &mut Vec<u8>) -> Option<()> {
        use symphonia::core::io::{BitReaderLtr, FiniteBitStream, ReadBitsLtr};
        let mut bits = BitReaderLtr::new(frame);
        if !bits.read_bool().ok()? {
            // audioMuxVersion=0, allStreamsSameTimeFraming=1, zero extra
            // subframes/programs/layers; audioObjectType=2.
            if bits.read_bits_leq32(15).ok()? != 0x2000 || bits.read_bits_leq32(5).ok()? != 2 {
                return None;
            }
            let rate = bits.read_bits_leq32(4).ok()? as u8;
            let channels = bits.read_bits_leq32(4).ok()? as u8;
            // Standard 1024-sample GASpecificConfig and frameLengthType=0.
            if rate > 12 || !(1..=7).contains(&channels) || bits.read_bits_leq32(6).ok()? != 0 {
                return None;
            }
            bits.ignore_bits(8).ok()?; // latmBufferFullness
            if bits.read_bool().ok()? {
                return None;
            } // otherDataPresent
            if bits.read_bool().ok()? {
                bits.ignore_bits(8).ok()?;
            }
            *config = Some((rate, channels));
        }
        let (rate, channels) = (*config)?;
        let mut size = 0usize;
        loop {
            let value = bits.read_bits_leq32(8).ok()? as usize;
            size += value;
            if value != 255 {
                break;
            }
        }
        let len = size + 7;
        if size == 0 || len > 8191 || bits.bits_left() < size as u64 * 8 {
            return None;
        }
        out.extend([
            0xff,
            0xf1,
            0x40 | (rate << 2) | (channels >> 2),
            (channels << 6) | (len >> 11) as u8,
            (len >> 3) as u8,
            ((len as u8) << 5) | 31,
            0xfc,
        ]);
        for _ in 0..size {
            out.push(bits.read_bits_leq32(8).ok()? as u8);
        }
        Some(())
    }
}
