//! Small binary user state. Catalog stations use references; external stations share a snapshot.
use super::binary::{self, Decoder, Record};
use crate::core::storage;
use anyhow::{ensure, Context};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

const MAGIC: &[u8; 8] = b"LXRUSER1";
const MAX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Default)]
pub(crate) struct UserData {
    pub favorites: Arc<BTreeMap<String, u64>>,
    pub recent: BTreeMap<String, (u64, u64)>,
    pub snapshots: BTreeMap<String, Record>,
    pub sequence: u64,
}

impl UserData {
    pub fn favorites_mut(&mut self) -> &mut BTreeMap<String, u64> {
        Arc::make_mut(&mut self.favorites)
    }

    pub fn tick(&mut self) -> u64 {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        self.sequence = now.max(self.sequence.saturating_add(1));
        self.sequence
    }

    pub fn prune(&mut self) {
        while self.recent.len() > 200 {
            if let Some(id) = self
                .recent
                .iter()
                .min_by_key(|(_, (time, _))| *time)
                .map(|(id, _)| id.clone())
            {
                self.recent.remove(&id);
            }
        }
        self.snapshots.retain(|id, record| {
            record.station.is_custom
                || self.favorites.contains_key(id)
                || self.recent.contains_key(id)
        });
    }

    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let raw = match storage::read_optional(path)? {
            Some(raw) => raw,
            None => match storage::read_optional(&path.with_extension("bin.bak"))? {
                Some(backup) => return Self::decode(&backup),
                None => return Ok(Self::default()),
            },
        };
        Self::decode(&raw).or_else(|error| {
            let backup = storage::read_optional(&path.with_extension("bin.bak"))?
                .context("电台用户文件损坏，且无备份")?;
            Self::decode(&backup).with_context(|| format!("电台用户文件及备份均损坏: {error}"))
        })
    }

    pub(crate) fn decode(bytes: &[u8]) -> anyhow::Result<Self> {
        ensure!(
            bytes.len() >= 44 && bytes.len() <= MAX_BYTES,
            "电台用户文件长度无效"
        );
        let (body, digest) = bytes.split_at(bytes.len() - 32);
        ensure!(
            Sha256::digest(body).as_slice() == digest,
            "电台用户文件校验失败"
        );
        let mut header = Decoder(body);
        ensure!(header.take(8)? == MAGIC, "不支持的电台用户格式");
        let len = header.u32()? as usize;
        let decoded = binary::decompress(header.0, len, MAX_BYTES)?;
        let mut input = Decoder(&decoded);
        let mut user = Self {
            sequence: input.u64()?,
            ..Default::default()
        };
        let n = input.u32()?;
        ensure!(n <= 1_000_000, "电台收藏数量过多");
        for _ in 0..n {
            let id = input.string()?;
            ensure!(
                user.favorites_mut().insert(id, input.u64()?).is_none(),
                "重复的电台收藏"
            );
        }
        let n = input.u32()?;
        ensure!(n <= 200, "电台历史数量过多");
        for _ in 0..n {
            let id = input.string()?;
            ensure!(
                user.recent
                    .insert(id, (input.u64()?, input.u64()?))
                    .is_none(),
                "重复的电台历史"
            );
        }
        let n = input.u32()?;
        ensure!(n <= 1_000_000, "电台快照数量过多");
        for _ in 0..n {
            let mut station = binary::decode_summary(&mut input)?;
            ensure!(!station.uuid.is_empty(), "用户快照缺少稳定 ID");
            let (curated, user_curated) = binary::decode_details(&mut input, &mut station)?;
            ensure!(
                user.snapshots
                    .insert(
                        station.uuid.clone(),
                        Record {
                            station,
                            curated,
                            user_curated
                        }
                    )
                    .is_none(),
                "重复的电台快照"
            );
        }
        input.end()?;
        Ok(user)
    }

    pub(crate) fn encode(&self) -> anyhow::Result<Vec<u8>> {
        let mut raw = Vec::new();
        binary::put_u64(&mut raw, self.sequence);
        binary::put_u32(&mut raw, self.favorites.len() as u32);
        for (id, time) in self.favorites.iter() {
            binary::put_str(&mut raw, id)?;
            binary::put_u64(&mut raw, *time);
        }
        binary::put_u32(&mut raw, self.recent.len() as u32);
        for (id, (time, plays)) in &self.recent {
            binary::put_str(&mut raw, id)?;
            binary::put_u64(&mut raw, *time);
            binary::put_u64(&mut raw, *plays);
        }
        binary::put_u32(&mut raw, self.snapshots.len() as u32);
        for record in self.snapshots.values() {
            raw.extend(binary::encode_summary(&record.station)?);
            raw.extend(binary::encode_details(record)?);
        }
        ensure!(raw.len() <= MAX_BYTES, "电台用户文件超过 16 MiB");
        let mut bytes = MAGIC.to_vec();
        binary::put_u32(&mut bytes, raw.len() as u32);
        bytes.extend(binary::compress(&raw)?);
        bytes.extend_from_slice(&Sha256::digest(&bytes));
        ensure!(bytes.len() <= MAX_BYTES, "电台用户文件超过 16 MiB");
        Ok(bytes)
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        let bytes = self.encode()?;
        if let Some(previous) = storage::read_optional(path)? {
            if Self::decode(&previous).is_ok() {
                storage::atomic_write(&path.with_extension("bin.bak"), &previous)?;
            }
        }
        storage::atomic_write(path, &bytes)
    }
}
