//! Process-wide memory helpers for low-RAM machines.

use std::time::Duration;

/// Stack size for short-lived worker threads (HTTP, download, init).
/// Linux defaults to 8 MiB of reserved stack per thread.
pub const WORKER_STACK: usize = 512 * 1024;

/// Stack size for the QuickJS worker. The JS engine also caps its own stack.
pub const JS_THREAD_STACK: usize = 1024 * 1024;

/// Default cap for one-shot songlist / leaderboard detail loads.
pub const DETAIL_SONG_LIMIT: usize = 100;

/// How long cached online board catalogs stay warm.
pub const BOARD_CACHE_TTL: Duration = Duration::from_secs(300);

/// Max concurrent platform workers for aggregate search (keeps stacks + JSON buffers down).
pub const SEARCH_PARALLEL: usize = 2;

/// Fixed pool size for non-urgent background IO (cover download, …).
pub const WORKER_POOL_SIZE: usize = 4;

/// Fixed pool for UI-critical page/search/lyric fetches (`spawn_urgent`).
/// Caps short-lived OS threads that used to spawn unbounded.
pub const FETCH_POOL_SIZE: usize = 8;

/// Ask glibc to return unused heap pages after dropping large buffers.
/// Other allocators ignore this. Debounced so list refreshes don't spike CPU.
pub fn trim_rss() {
    #[cfg(target_os = "linux")]
    {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};

        static LAST_TRIM_MS: AtomicU64 = AtomicU64::new(0);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let prev = LAST_TRIM_MS.load(Ordering::Relaxed);
        if now.saturating_sub(prev) < 5_000 {
            return;
        }
        if LAST_TRIM_MS
            .compare_exchange(prev, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        extern "C" {
            fn malloc_trim(pad: usize) -> i32;
        }
        unsafe {
            malloc_trim(0);
        }
    }
}

/// Force a trim regardless of debounce (e.g. after large cache drops).
#[allow(dead_code)]
pub fn trim_rss_now() {
    #[cfg(target_os = "linux")]
    {
        extern "C" {
            fn malloc_trim(pad: usize) -> i32;
        }
        unsafe {
            malloc_trim(0);
        }
    }
}
