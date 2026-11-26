//! Isolated storage for unit tests; never reads the user's configuration paths.
use crate::core::db::Db;
use std::{path::PathBuf, sync::Arc};

pub struct TestDb {
    db: Option<Arc<Db>>,
    pub dir: PathBuf,
}

impl TestDb {
    pub fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("lx-architecture-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Arc::new(Db::open(dir.join("test.sqlite")).unwrap());
        Self { db: Some(db), dir }
    }

    pub fn db(&self) -> Arc<Db> {
        self.db.as_ref().unwrap().clone()
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        self.db.take();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
/// Two PCM samples in a complete mono WAVE container; no audio device needed.
pub fn wav() -> Vec<u8> {
    let mut data = b"RIFF".to_vec();
    data.extend_from_slice(&40u32.to_le_bytes());
    data.extend_from_slice(b"WAVEfmt ");
    data.extend_from_slice(&16u32.to_le_bytes());
    data.extend_from_slice(&1u16.to_le_bytes());
    data.extend_from_slice(&1u16.to_le_bytes());
    data.extend_from_slice(&8000u32.to_le_bytes());
    data.extend_from_slice(&16000u32.to_le_bytes());
    data.extend_from_slice(&2u16.to_le_bytes());
    data.extend_from_slice(&16u16.to_le_bytes());
    data.extend_from_slice(b"data");
    data.extend_from_slice(&4u32.to_le_bytes());
    data.extend_from_slice(&[0; 4]);
    data
}
