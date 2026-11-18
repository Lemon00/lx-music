//! Small process-wide thread pools for background IO and UI-critical fetches.
//!
//! - [`spawn_work`]: cover downloads and other non-urgent IO (4-wide pool).
//! - [`spawn_urgent`]: page/search/lyric loads on a dedicated 8-wide fetch pool
//!   so a burst of covers cannot stall navigation, while still capping OS threads.

use crate::core::mem::{FETCH_POOL_SIZE, WORKER_POOL_SIZE, WORKER_STACK};
use crossbeam_channel::{unbounded, Sender};
use std::sync::OnceLock;

type Job = Box<dyn FnOnce() + Send + 'static>;

static TX: OnceLock<Sender<Job>> = OnceLock::new();
static FETCH_TX: OnceLock<Sender<Job>> = OnceLock::new();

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

fn fetch_sender() -> &'static Sender<Job> {
    FETCH_TX.get_or_init(|| {
        let (tx, rx) = unbounded::<Job>();
        for i in 0..FETCH_POOL_SIZE {
            let rx = rx.clone();
            let _ = std::thread::Builder::new()
                .name(format!("lx-fetch-{i}"))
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

/// Run `f` on the dedicated fetch pool (page / search / lyric).
/// Queues behind at most [`FETCH_POOL_SIZE`] worker threads instead of
/// spawning an unbounded number of short-lived OS threads.
pub fn spawn_urgent<F>(f: F)
where
    F: FnOnce() + Send + 'static,
{
    let job: Job = Box::new(f);
    if let Err(err) = fetch_sender().send(job) {
        let job = err.0;
        let _ = std::thread::Builder::new()
            .name("lx-fetch-fallback".into())
            .stack_size(WORKER_STACK)
            .spawn(move || job());
    }
}
