//! Measures Rust heap requests for catalog browsing, separately from process RSS and audio/GTK.
use lx_music_core::radio::{store::RadioStore, RadioCategory};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
fn added(n: usize) {
    let live = LIVE.fetch_add(n, Relaxed) + n;
    PEAK.fetch_max(live, Relaxed);
}
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = System.alloc(layout);
        if !pointer.is_null() {
            added(layout.size());
        }
        pointer
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let pointer = System.alloc_zeroed(layout);
        if !pointer.is_null() {
            added(layout.size());
        }
        pointer
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        System.dealloc(pointer, layout);
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let result = System.realloc(pointer, layout, size);
        if !result.is_null() {
            LIVE.fetch_sub(layout.size(), Relaxed);
            added(size);
        }
        result
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn main() -> anyhow::Result<()> {
    let directory = std::env::temp_dir().join(format!("radio-measure-{}", uuid::Uuid::new_v4()));
    let legacy = directory.join("radio.db");
    drop(RadioStore::open(&legacy)?); // Isolate steady browsing from first-install file writes.
    let baseline = LIVE.load(Relaxed);
    PEAK.store(baseline, Relaxed);
    let start = std::time::Instant::now();
    let store = RadioStore::open(&legacy)?;
    let open_us = start.elapsed().as_micros();
    let open_heap = LIVE.load(Relaxed).saturating_sub(baseline);
    let page_start = std::time::Instant::now();
    let page = store.stations_in_group(RadioCategory::Genres, "", "", 1, 50)?;
    let page_us = page_start.elapsed().as_micros();
    let page_heap = LIVE.load(Relaxed).saturating_sub(baseline);
    let page_peak = PEAK.load(Relaxed).saturating_sub(baseline);
    let page_size = page.stations.len();
    drop(page);
    let search_start = std::time::Instant::now();
    let search = store.search_local("radio", 1, 50)?;
    let search_us = search_start.elapsed().as_micros();
    let search_peak = PEAK.load(Relaxed).saturating_sub(baseline);
    let search_total = search.total;
    drop(search);
    let checksum_path = directory
        .join("radio")
        .join(std::fs::read_to_string(directory.join("radio/CURRENT"))?);
    let bytes = std::fs::metadata(checksum_path)?.len();
    let counts = store.counts()?;
    println!(
        "catalog_bytes={bytes} stations={} domestic={} foreign={}",
        counts.0 + counts.1,
        counts.0,
        counts.1
    );
    println!("open_us={open_us} open_live_heap={open_heap} page_rows={page_size} page_us={page_us} page_live_heap={page_heap} page_peak_heap={page_peak}");
    println!("search_total={search_total} search_us={search_us} search_peak_heap={search_peak}");
    drop(store);
    std::fs::remove_dir_all(directory)?;
    Ok(())
}
