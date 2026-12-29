//! Bounded HLS response reader. Bind key material to a single declaration in
//! the current playlist and never place it in the cursor, diagnostics or logs.
use super::{send_stream_request, Client, CHUNK_SIZE, HLS_REQUEST_TIMEOUT};
use crate::radio::playlist::HlsKey;
use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
use std::{io::Read, sync::Arc};

type Decryptor = cbc::Decryptor<aes::Aes128>;

#[derive(Default)]
pub(super) struct Keys(Option<(Arc<HlsKey>, [u8; 16])>);

impl Keys {
    pub(super) fn for_resource(
        &mut self,
        client: &Client,
        key: Option<&Arc<HlsKey>>,
        sequence: u64,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<Option<Decryptor>, String> {
        let Some(key) = key else { return Ok(None) };
        let material = match &self.0 {
            Some((current, bytes)) if Arc::ptr_eq(current, key) => bytes,
            _ => {
                let response = send_stream_request(&key.url, cancelled, |url| {
                    client.get(url).timeout(HLS_REQUEST_TIMEOUT)
                })
                .map_err(|_| "HLS 密钥请求失败")?;
                response.require_whole()?;
                if response.content_length().is_some_and(|n| n != 16) {
                    return Err("HLS 密钥响应无效".into());
                }
                let mut bytes = Vec::with_capacity(17);
                response
                    .take(17)
                    .read_to_end(&mut bytes)
                    .map_err(|_| "HLS 密钥读取失败")?;
                let bytes = bytes.try_into().map_err(|_| "HLS 密钥长度无效")?;
                &self.0.insert((key.clone(), bytes)).1
            }
        };
        let iv = key.iv.unwrap_or((sequence as u128).to_be_bytes());
        Ok(Some(Decryptor::new(material.into(), &iv.into())))
    }
}

pub(super) fn read_body(
    response: impl Read,
    expected: Option<u64>,
    limit: u64,
    mut decryptor: Option<Decryptor>,
    cancelled: &dyn Fn() -> bool,
    mut consume: impl FnMut(&[u8]) -> Result<(), String>,
) -> Result<(), String> {
    let limit = expected.unwrap_or(limit);
    let mut reader = response.take(limit + 1);
    let mut buf = [0; CHUNK_SIZE + 16];
    let mut held = 0;
    let mut total = 0;
    while !cancelled() {
        let n = reader
            .read(&mut buf[held..held + CHUNK_SIZE])
            .map_err(|_| "读取 HLS 分片失败")?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > limit {
            return Err("HLS 分片超过大小限制".into());
        }
        let Some(cipher) = &mut decryptor else {
            consume(&buf[..n])?;
            continue;
        };
        // Keep the last block for PKCS#7 validation even with chunked bodies
        // and reads ending in the middle of a block.
        let available = held + n;
        let emit = (available - 1) / 16 * 16;
        if emit > 0 {
            for block in buf[..emit].as_chunks_mut::<16>().0 {
                cipher.decrypt_block_mut(block.into());
            }
            consume(&buf[..emit])?;
            buf.copy_within(emit..available, 0);
        }
        held = available - emit;
    }
    if cancelled() {
        return Err("播放已取消".into());
    }
    if expected.is_some_and(|len| total != len) {
        return Err("HLS 分片正文不完整".into());
    }
    if let Some(cipher) = decryptor {
        let tail = cipher
            .decrypt_padded_mut::<Pkcs7>(&mut buf[..held])
            .map_err(|_| "HLS 加密分片无效")?;
        if !tail.is_empty() {
            consume(tail)?;
        }
    }
    Ok(())
}

// Packed audio can carry a fresh ID3 timestamp before each segment. Only
// buffer the ten-byte header; skip even large tags without allocating them.
#[derive(Default)]
pub(super) struct LeadingId3 {
    header: Vec<u8>,
    skip: usize,
    audio: bool,
}

impl LeadingId3 {
    pub(super) fn push(
        &mut self,
        mut bytes: &[u8],
        emit: &mut impl FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<(), String> {
        while !bytes.is_empty() && !self.audio {
            if self.skip > 0 {
                let n = self.skip.min(bytes.len());
                self.skip -= n;
                bytes = &bytes[n..];
                continue;
            }
            if self.header.len() < 3 && bytes[0] != b"ID3"[self.header.len()] {
                self.audio = true;
                if !self.header.is_empty() {
                    emit(&self.header)?;
                    self.header.clear();
                }
                break;
            }
            self.header.push(bytes[0]);
            bytes = &bytes[1..];
            if self.header.len() == 10 {
                if !(2..=4).contains(&self.header[3]) || self.header[6..].iter().any(|b| *b >= 128)
                {
                    return Err("HLS ID3 标签无效".into());
                }
                self.skip = self.header[6..]
                    .iter()
                    .fold(0, |n, &b| (n << 7) | b as usize);
                if self.header[3] == 4 && self.header[5] & 0x10 != 0 {
                    self.skip += 10;
                }
                self.header.clear();
            }
        }
        if !bytes.is_empty() {
            emit(bytes)?;
        }
        Ok(())
    }

    pub(super) fn finish(
        self,
        emit: &mut impl FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<(), String> {
        if self.skip != 0 || self.header.len() >= 3 {
            return Err("HLS ID3 标签不完整".into());
        }
        if !self.header.is_empty() {
            emit(&self.header)?;
        }
        Ok(())
    }
}
