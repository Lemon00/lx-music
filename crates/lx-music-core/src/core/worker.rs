//! Small process-wide thread pools for background IO and UI-critical fetches.
//!
//! - [`spawn_work`]: other non-urgent IO (4-wide pool).
//! - [`spawn_urgent`]: page/search/lyric loads on a dedicated 8-wide fetch pool
//!   so a burst of covers cannot stall navigation, while still capping OS threads.
//! - [`spawn_cover`]: cover and favicon downloads on a small isolated pool.

use crate::core::mem::{COVER_POOL_SIZE, FETCH_POOL_SIZE, WORKER_POOL_SIZE, WORKER_STACK};
use crossbeam_channel::{bounded, Receiver, Sender};
use std::sync::OnceLock;

type Job = Box<dyn FnOnce() + Send + 'static>;

static TX: OnceLock<Sender<Job>> = OnceLock::new();
static FETCH_TX: OnceLock<Sender<Job>> = OnceLock::new();
static COVER_TX: OnceLock<Sender<Job>> = OnceLock::new();

fn sender() -> &'static Sender<Job> {
    TX.get_or_init(|| create_pool("lx-pool", WORKER_POOL_SIZE))
}

fn fetch_sender() -> &'static Sender<Job> {
    FETCH_TX.get_or_init(|| create_pool("lx-fetch", FETCH_POOL_SIZE))
}

fn cover_sender() -> &'static Sender<Job> {
    COVER_TX.get_or_init(|| create_pool("lx-cover", COVER_POOL_SIZE))
}

fn create_pool(name: &str, size: usize) -> Sender<Job> {
    // Bound captured task data without blocking a UI/control thread or spawning
    // fallback threads. Callers with loading flags must handle rejection.
    let (tx, rx) = bounded::<Job>(size * 16);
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
#[must_use = "handle rejection, or explicitly discard for best-effort work"]
pub fn spawn_work<F>(f: F) -> bool
where
    F: FnOnce() + Send + 'static,
{
    submit(sender(), Box::new(f))
}

/// Run `f` on the dedicated fetch pool (page / search / lyric).
/// Queues behind at most [`FETCH_POOL_SIZE`] worker threads instead of
/// spawning an unbounded number of short-lived OS threads.
#[must_use = "handle rejection, or explicitly discard for best-effort work"]
pub fn spawn_urgent<F>(f: F) -> bool
where
    F: FnOnce() + Send + 'static,
{
    submit(fetch_sender(), Box::new(f))
}

/// Run a cover or favicon download on the isolated image pool.
#[must_use = "handle rejection, or explicitly discard for best-effort work"]
pub fn spawn_cover<F>(f: F) -> bool
where
    F: FnOnce() + Send + 'static,
{
    submit(cover_sender(), Box::new(f))
}

/// Occupy both pools and fill their queues in an isolated test process.
#[cfg(test)]
pub(crate) fn saturate_for_test() -> impl Drop {
    struct Saturation {
        release: Option<Sender<()>>,
        finished: Receiver<()>,
    }
    impl Drop for Saturation {
        fn drop(&mut self) {
            self.release.take();
            for _ in 0..WORKER_POOL_SIZE + FETCH_POOL_SIZE {
                self.finished
                    .recv_timeout(std::time::Duration::from_secs(3))
                    .expect("blocked test worker did not finish");
            }
        }
    }
    let (release, blocked) = bounded::<()>(0);
    let (ready, started) = crossbeam_channel::unbounded();
    let (done, finished) = crossbeam_channel::unbounded();
    for (tx, count) in [
        (sender(), WORKER_POOL_SIZE),
        (fetch_sender(), FETCH_POOL_SIZE),
    ] {
        for _ in 0..count {
            let blocked = blocked.clone();
            let ready = ready.clone();
            let done = done.clone();
            assert!(submit(
                tx,
                Box::new(move || {
                    ready.send(()).unwrap();
                    let _ = blocked.recv();
                    done.send(()).unwrap();
                })
            ));
        }
        for _ in 0..count {
            started
                .recv_timeout(std::time::Duration::from_secs(3))
                .unwrap();
        }
        while submit(tx, Box::new(|| {})) {}
    }
    Saturation {
        release: Some(release),
        finished,
    }
}

fn submit(tx: &Sender<Job>, job: Job) -> bool {
    if tx.try_send(job).is_err() {
        eprintln!("后台任务队列已满或不可用，请稍后重试");
        false
    } else {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossbeam_channel::unbounded;

    #[test]
    fn saturated_pool_rejects_without_running_or_blocking_the_caller() {
        let (tx, rx) = bounded::<Job>(1);
        assert!(submit(&tx, Box::new(|| {})));
        assert!(!submit(
            &tx,
            Box::new(|| panic!("must not run on submitting thread"))
        ));
        assert_eq!(rx.len(), 1);
        drop(rx.recv().unwrap());
        assert!(submit(&tx, Box::new(|| {})));
        drop(rx);
        assert!(!submit(&tx, Box::new(|| {})));
    }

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
