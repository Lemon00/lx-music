//! Disposable disk spool: synchronization keeps one network page, not the whole station set.
use super::binary::{self, Decoder, Record, BLOCK_BYTES};
use super::models::RadioStation;
use anyhow::ensure;
use std::fs::File;
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

pub struct Staging {
    file: Option<File>,
    path: PathBuf,
    count: usize,
}
impl Staging {
    pub(crate) fn new(directory: &Path) -> anyhow::Result<Self> {
        let path = directory.join(format!("sync.{}.tmp", uuid::Uuid::new_v4()));
        let file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)?;
        Ok(Self {
            file: Some(file),
            path,
            count: 0,
        })
    }
    pub fn len(&self) -> usize {
        self.count
    }
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }
    pub fn push(&mut self, station: RadioStation) -> anyhow::Result<()> {
        let mut row = binary::encode_summary(&station)?;
        row.extend(binary::encode_details(&Record {
            station,
            ..Default::default()
        })?);
        ensure!(row.len() <= 2 * BLOCK_BYTES, "同步电台记录超出限制");
        let file = self.file.as_mut().unwrap();
        file.write_all(&(row.len() as u32).to_le_bytes())?;
        file.write_all(&row)?;
        self.count += 1;
        Ok(())
    }
    pub(crate) fn stations(
        &mut self,
    ) -> anyhow::Result<impl Iterator<Item = anyhow::Result<RadioStation>> + '_> {
        let file = self.file.as_mut().unwrap();
        file.flush()?;
        file.rewind()?;
        Ok((0..self.count).map(move |_| {
            let mut header = [0; 4];
            file.read_exact(&mut header)?;
            let len = u32::from_le_bytes(header) as usize;
            ensure!(len <= 2 * BLOCK_BYTES, "同步暂存记录过大");
            let mut raw = vec![0; len];
            file.read_exact(&mut raw)?;
            let mut input = Decoder(&raw);
            let mut station = binary::decode_summary(&mut input)?;
            binary::decode_details(&mut input, &mut station)?;
            input.end()?;
            Ok(station)
        }))
    }
}
impl Drop for Staging {
    fn drop(&mut self) {
        drop(self.file.take());
        let _ = std::fs::remove_file(&self.path);
    }
}
