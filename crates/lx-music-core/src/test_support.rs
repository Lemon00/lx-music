//! Isolated storage for unit tests; never reads the user's configuration paths.
use crate::core::{db::Db, paths::portable_path};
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
        // TEMP may use a short name or a junction. Match the canonical parent
        // used by imports, but keep literal dot components in test paths.
        let dir = portable_path(db.path().parent().unwrap());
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

/// Run a control-flow regression in its own process so a deadlocked mutex (even
/// in Drop) fails the test instead of hanging the entire test suite. The child
/// runs the same named test and inherits the normal test environment.
pub fn with_deadlock_timeout(test: impl FnOnce()) {
    use std::{
        process::Command,
        time::{Duration, Instant},
    };

    const CHILD_TEST: &str = "LX_DEADLOCK_TEST_CHILD";
    let thread = std::thread::current();
    let name = thread.name().expect("must run inside a named Rust test");
    if std::env::var(CHILD_TEST).as_deref() == Ok(name) {
        test();
        return;
    }

    let log_path = std::env::temp_dir().join(format!("lx-test-{}.log", uuid::Uuid::new_v4()));
    let log = std::fs::File::create(&log_path).unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
        .env(CHILD_TEST, name)
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap();
    let timeout = Duration::from_secs(if cfg!(windows) { 30 } else { 15 });
    let deadline = Instant::now() + timeout;
    let (status, timed_out) = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break (status, false);
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            break (child.wait().unwrap(), true);
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let output = std::fs::read_to_string(&log_path).unwrap_or_default();
    let _ = std::fs::remove_file(&log_path);
    assert!(
        !timed_out,
        "{name} did not finish in {}s (possible deadlock):\n{output}",
        timeout.as_secs()
    );
    assert!(
        status.success(),
        "{name} failed in subprocess ({status}):\n{output}"
    );
}
