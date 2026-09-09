//! Small process-wide thread pool for *background* IO (covers, …).
//!
//! UI-critical loads use [`spawn_urgent`] so a burst of cover downloads cannot
//! stall `spawn_fetch` behind a 4-wide queue.

use crate::core::mem::{WORKER_POOL_SIZE, WORKER_STACK};
use crossbeam_channel::{unbounded, Sender};
use std::sync::OnceLock;

type Job = Box<dyn FnOnce() + Send + 'static>;

static TX: OnceLock<Sender<Job>> = OnceLock::new();

fn sender() -> &'static Sender<Job> {
    TX.get_or_init(|| {
        let (tx, rx) = unbounded::<Job>();
        for i in 0..WORKER_POOL_SIZE {
            let rx = rx.clone();
            let _ = std::thread::Builder::new()
                .name(format!("lx-pool-{i}"))
                .stack_size(WORKER_STACK)
                .spawn(move || {
                    while let Ok(job) = rx.recv() {
                        job();
                    }
                });
        }
        tx
    })
}

/// Run `f` on the shared background pool (covers / non-urgent IO).
pub fn spawn_work<F>(f: F)
where
    F: FnOnce() + Send + 'static,
{
    let job: Job = Box::new(f);
    if let Err(err) = sender().send(job) {
        let job = err.0;
        let _ = std::thread::Builder::new()
            .name("lx-pool-fallback".into())
            .stack_size(WORKER_STACK)
            .spawn(move || job());
    }
}

/// Run `f` on a fresh short-stack thread. Prefer this for page/search fetches
/// so they never wait behind queued pool jobs.
pub fn spawn_urgent<F>(f: F)
where
    F: FnOnce() + Send + 'static,
{
    let _ = std::thread::Builder::new()
        .name("lx-fetch".into())
        .stack_size(WORKER_STACK)
        .spawn(f);
}
