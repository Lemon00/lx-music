//! Small process-wide thread pools for background IO and UI-critical fetches.
//!
//! - [`spawn_work`]: cover downloads and other non-urgent IO (4-wide pool).
//! - [`spawn_urgent`]: page/search/lyric loads on a dedicated 8-wide fetch pool
//!   so a burst of covers cannot stall navigation, while still capping OS threads.

use crate::core::mem::{FETCH_POOL_SIZE, WORKER_POOL_SIZE, WORKER_STACK};
use crossbeam_channel::{unbounded, Receiver, Sender};
use std::sync::OnceLock;

type Job = Box<dyn FnOnce() + Send + 'static>;

static TX: OnceLock<Sender<Job>> = OnceLock::new();
static FETCH_TX: OnceLock<Sender<Job>> = OnceLock::new();

fn sender() -> &'static Sender<Job> {
    TX.get_or_init(|| create_pool("lx-pool", WORKER_POOL_SIZE))
}

fn fetch_sender() -> &'static Sender<Job> {
    FETCH_TX.get_or_init(|| create_pool("lx-fetch", FETCH_POOL_SIZE))
}

fn create_pool(name: &str, size: usize) -> Sender<Job> {
    let (tx, rx) = unbounded::<Job>();
    for i in 0..size {
        let rx = rx.clone();
        if let Err(error) = std::thread::Builder::new()
            .name(format!("{name}-{i}"))
            .stack_size(WORKER_STACK)
            .spawn(move || run_jobs(rx))
        {
            eprintln!("创建工作线程 {name}-{i} 失败: {error}");
        }
    }
    tx
}

fn run_jobs(rx: Receiver<Job>) {
    while let Ok(job) = rx.recv() {
        // Recover worker capacity in unwind builds. panic=abort cannot be caught.
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)).is_err() {
            eprintln!("后台任务 panic；工作线程继续处理后续任务");
        }
    }
}

/// Run `f` on the shared background pool (covers / non-urgent IO).
pub fn spawn_work<F>(f: F)
where
    F: FnOnce() + Send + 'static,
{
    let job: Job = Box::new(f);
    if let Err(err) = sender().send(job) {
        let job = err.0;
        if let Err(error) = std::thread::Builder::new()
            .name("lx-pool-fallback".into())
            .stack_size(WORKER_STACK)
            .spawn(move || job())
        {
            eprintln!("调度后台任务失败: {error}");
        }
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
        if let Err(error) = std::thread::Builder::new()
            .name("lx-fetch-fallback".into())
            .stack_size(WORKER_STACK)
            .spawn(move || job())
        {
            eprintln!("调度页面任务失败: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panicking_job_does_not_consume_worker_capacity() {
        let (tx, rx) = unbounded::<Job>();
        let (done_tx, done_rx) = unbounded();
        let worker = std::thread::spawn(move || run_jobs(rx));
        tx.send(Box::new(|| panic!("fixture job failure"))).unwrap();
        tx.send(Box::new(move || done_tx.send(42).unwrap()))
            .unwrap();
        drop(tx);
        assert_eq!(
            done_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap(),
            42
        );
        worker.join().unwrap();
    }
}
