use lx_music_core::core::{mem, worker};
use std::{
    process::Command,
    time::{Duration, Instant},
};

// Pool saturation must never interfere with other tests in the parent process.
pub fn isolated(test: impl FnOnce()) {
    let thread = std::thread::current();
    let name = thread.name().unwrap();
    if std::env::var("LX_POOL_TEST_CHILD").as_deref() == Ok(name) {
        test();
        return;
    }
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
        .env("LX_POOL_TEST_CHILD", name)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(
                status.success(),
                "isolated pool regression failed: {status}"
            );
            return;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("pool regression timed out (possible deadlock)");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub struct Saturation {
    release: Option<crossbeam_channel::Sender<()>>,
    finished: crossbeam_channel::Receiver<()>,
}

impl Saturation {
    pub fn new() -> Self {
        let (release, blocked) = crossbeam_channel::bounded::<()>(0);
        let (ready, started) = crossbeam_channel::unbounded();
        let (done, finished) = crossbeam_channel::unbounded();
        for (urgent, count) in [(false, mem::WORKER_POOL_SIZE), (true, mem::FETCH_POOL_SIZE)] {
            for _ in 0..count {
                let blocked = blocked.clone();
                let ready = ready.clone();
                let done = done.clone();
                let job = move || {
                    ready.send(()).unwrap();
                    let _ = blocked.recv();
                    done.send(()).unwrap();
                };
                assert!(if urgent {
                    worker::spawn_urgent(job)
                } else {
                    worker::spawn_work(job)
                });
            }
            for _ in 0..count {
                started.recv_timeout(Duration::from_secs(3)).unwrap();
            }
            while if urgent {
                worker::spawn_urgent(|| {})
            } else {
                worker::spawn_work(|| {})
            } {}
        }
        Self {
            release: Some(release),
            finished,
        }
    }
}

impl Drop for Saturation {
    fn drop(&mut self) {
        self.release.take();
        for _ in 0..mem::WORKER_POOL_SIZE + mem::FETCH_POOL_SIZE {
            self.finished.recv_timeout(Duration::from_secs(3)).unwrap();
        }
    }
}
