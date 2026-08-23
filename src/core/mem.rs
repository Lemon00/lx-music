//! Process-wide memory helpers for low-RAM machines.

use std::time::Duration;

/// Stack size for short-lived worker threads (HTTP, download, init).
/// Linux defaults to 8 MiB of reserved stack per thread.
pub const WORKER_STACK: usize = 512 * 1024;

/// Stack size for the QuickJS worker. The JS engine also caps its own stack.
pub const JS_THREAD_STACK: usize = 1024 * 1024;

/// Default cap for one-shot songlist / leaderboard detail loads.
pub const DETAIL_SONG_LIMIT: usize = 200;

/// How long cached online board catalogs stay warm.
pub const BOARD_CACHE_TTL: Duration = Duration::from_secs(600);

/// Ask glibc to return unused heap pages after dropping large buffers.
/// Other allocators ignore this.
pub fn trim_rss() {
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
