//! Positive evidence of completion for a progressive response without a
//! Content-Length. Never infer a file end just from a clean socket close.
use symphonia::core::{checksum::Crc32, io::Monitor};

#[derive(Default)]
pub(super) struct FileBoundary {
    header: [u8; 12],
    received: u64,
    ogg: Option<OggPages>,
}

impl FileBoundary {
    pub(super) fn observe(&mut self, mut bytes: &[u8]) {
        let offset = self.received;
        self.received = self.received.saturating_add(bytes.len() as u64);
        if offset < 12 {
            let n = bytes.len().min(12 - offset as usize);
            self.header[offset as usize..][..n].copy_from_slice(&bytes[..n]);
            if self.received < 12 || !self.header.starts_with(b"OggS\0") {
                return;
            }
            self.ogg = Some(OggPages {
                page: self.header.to_vec(),
                ..Default::default()
            });
            bytes = &bytes[n..];
        }
        if let Some(ogg) = &mut self.ogg {
            if !ogg.observe(bytes) {
                self.ogg = None;
            }
        }
    }

    pub(super) fn complete(&self) -> bool {
        if self.header.starts_with(b"RIFF") && &self.header[8..] == b"WAVE" {
            let size = u32::from_le_bytes(self.header[4..8].try_into().unwrap());
            return (36..u32::MAX).contains(&size) && self.received == u64::from(size) + 8;
        }
        self.ogg.as_ref().is_some_and(|ogg| ogg.ended)
    }
}

// Follow actual page boundaries, not OggS byte patterns in packet payloads.
// Only a single logical stream is unambiguous. Keep at most one page
// (27 + 255 + 255*255 bytes); verify the EOS page before trusting its flag.
#[derive(Default)]
struct OggPages {
    page: Vec<u8>,
    serial: Option<[u8; 4]>,
    ended: bool,
    size: usize,
}

impl OggPages {
    fn observe(&mut self, mut bytes: &[u8]) -> bool {
        while !bytes.is_empty() {
            if self.ended {
                return false;
            }
            let p = &mut self.page;
            if self.size == 0 {
                if !fill(p, &mut bytes, 27) {
                    break;
                }
                let header = 27 + p[26] as usize;
                if !fill(p, &mut bytes, header) {
                    break;
                }
                self.size = header + p[27..].iter().map(|&n| n as usize).sum::<usize>();
            }
            if !fill(p, &mut bytes, self.size) {
                break;
            }
            let serial = p[14..18].try_into().unwrap();
            if !p.starts_with(b"OggS\0") || *self.serial.get_or_insert(serial) != serial {
                return false;
            }
            if p[5] & 4 != 0 {
                let expected = u32::from_le_bytes(p[22..26].try_into().unwrap());
                p[22..26].fill(0);
                let mut crc = Crc32::new(0);
                crc.process_buf_bytes(p);
                if crc.crc() != expected {
                    return false;
                }
                self.ended = true;
            }
            self.size = 0;
            p.clear();
        }
        true
    }
}

fn fill(page: &mut Vec<u8>, bytes: &mut &[u8], needed: usize) -> bool {
    let take = bytes.len().min(needed.saturating_sub(page.len()));
    page.extend_from_slice(&bytes[..take]);
    *bytes = &bytes[take..];
    page.len() >= needed
}
