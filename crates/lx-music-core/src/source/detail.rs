//! Explicit bounded continuation. No listener, automatic fetch or player mode change.
use super::*;
use crate::core::{mem::DETAIL_SONG_LIMIT, models::MusicPage};
use anyhow::{ensure, Result};

const PAGE_LIMIT: usize = 5;
pub const MAX_LOADED: usize = PAGE_LIMIT * DETAIL_SONG_LIMIT;

/// The displayed page remains independently playable, including after a failed append.
#[derive(Default)]
pub struct LoadedPages {
    first: u32,
    pages: Vec<Arc<[MusicInfo]>>,
    more: bool,
}
impl LoadedPages {
    pub fn start(first: u32, page: Arc<[MusicInfo]>, more: bool) -> Self {
        let page = if page.len() > MAX_LOADED {
            Arc::from(&page[..MAX_LOADED])
        } else {
            page
        };
        Self {
            first,
            pages: vec![page],
            more,
        }
    }
    pub fn count(&self) -> usize {
        self.pages.iter().map(|p| p.len()).sum()
    }
    pub fn next(&self) -> Option<u32> {
        let page = self.first.checked_add(self.pages.len() as u32)?;
        (self.more && page <= 100_000 && self.count() < MAX_LOADED && self.pages.len() < PAGE_LIMIT)
            .then_some(page)
    }
    /// A manual request can discover the end before a continuation does.
    pub fn finish_at(&mut self, number: u32) {
        if self.next() == Some(number) {
            self.more = false;
        }
    }
    pub fn append(&mut self, number: u32, mut page: MusicPage) -> Result<()> {
        ensure!(self.next() == Some(number), "歌单已变更或达到加载上限");
        ensure!(!page.songs.is_empty(), "下一页没有可用歌曲，已保留原列表");
        ensure!(
            !self.pages.iter().any(|prev| prev
                .iter()
                .map(|m| &m.id)
                .eq(page.songs.iter().map(|m| &m.id))),
            "平台返回了重复页，已保留原列表"
        );
        page.songs.truncate(MAX_LOADED - self.count());
        self.pages.push(page.songs.into());
        self.more = page.has_more;
        Ok(())
    }
    pub fn songs(&self) -> Arc<[MusicInfo]> {
        if let [only] = self.pages.as_slice() {
            return only.clone();
        }
        self.pages
            .iter()
            .flat_map(|p| p.iter().cloned())
            .collect::<Vec<_>>()
            .into()
    }
}

/// Per-detail-view, not a global cache. Discard on navigating away or reloading.
/// Keep at most five pages of normalized rows, never the original full response.
#[derive(Default)]
pub struct DetailCache {
    pub(super) tx: Window<MusicInfo>,
    pub(super) wy: Window<u64>,
}
#[derive(Default)]
pub(super) struct Window<T>(parking_lot::Mutex<Option<WindowData<T>>>);
struct WindowData<T> {
    id: String,
    offset: usize,
    total: usize,
    rows: Vec<Option<T>>,
}
impl<T: Clone> Window<T> {
    pub(super) fn page(
        &self,
        id: &str,
        page: u32,
        load: impl FnOnce() -> Result<Vec<serde_json::Value>>,
        parse: impl Fn(&serde_json::Value) -> Option<T>,
    ) -> Result<(Vec<T>, bool)> {
        let offset = (page - 1) as usize * DETAIL_SONG_LIMIT;
        let mut slot = self.0.lock();
        if !slot.as_ref().is_some_and(|w| {
            w.id == id
                && (offset >= w.total || (w.offset <= offset && offset < w.offset + w.rows.len()))
        }) {
            let values = load()?;
            *slot = Some(WindowData {
                id: id.into(),
                offset,
                total: values.len(),
                rows: values
                    .iter()
                    .skip(offset)
                    .take(MAX_LOADED)
                    .map(parse)
                    .collect(),
            });
        }
        let data = slot.as_ref().unwrap();
        if offset >= data.total {
            return Ok((Vec::new(), false));
        }
        Ok((
            data.rows
                .iter()
                .skip(offset - data.offset)
                .take(DETAIL_SONG_LIMIT)
                .flatten()
                .cloned()
                .collect(),
            offset + DETAIL_SONG_LIMIT < data.total,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn songs(range: std::ops::Range<usize>) -> Vec<MusicInfo> {
        range
            .map(|i| MusicInfo {
                id: i.to_string(),
                ..Default::default()
            })
            .collect()
    }
    #[test]
    fn continuation_is_bounded_and_atomic_and_keeps_song_repeats() {
        let mut loaded = LoadedPages::start(1, songs(0..100).into(), true);
        for page in [
            MusicPage::default(),
            MusicPage {
                songs: songs(0..100),
                has_more: true,
            },
        ] {
            assert!(loaded.append(2, page).is_err());
            assert_eq!(loaded.count(), 100);
            assert_eq!(loaded.next(), Some(2));
        }
        for number in 2..=5 {
            let start = (number as usize - 1) * 100 - 1;
            loaded
                .append(
                    number,
                    MusicPage {
                        songs: songs(start..start + 100),
                        has_more: true,
                    },
                )
                .unwrap();
            assert!(loaded.append(number, MusicPage::default()).is_err());
        }
        assert_eq!(loaded.next(), None);
        let all = loaded.songs();
        assert_eq!(all.len(), 500);
        assert_eq!(all[99].id, all[100].id);
    }
    #[test]
    fn append_updates_has_more_from_the_new_page() {
        let mut pages = LoadedPages::start(1, songs(0..100).into(), true);
        pages
            .append(
                2,
                MusicPage {
                    songs: songs(100..200),
                    has_more: false,
                },
            )
            .unwrap();
        assert_eq!(pages.count(), 200);
        assert_eq!(pages.next(), None);
    }

    #[test]
    fn last_append_truncates_to_the_remaining_budget() {
        let mut pages = LoadedPages::start(1, songs(0..450).into(), true);
        pages
            .append(
                2,
                MusicPage {
                    songs: songs(450..550),
                    has_more: true,
                },
            )
            .unwrap();
        assert_eq!(pages.count(), MAX_LOADED);
        assert_eq!(pages.songs().last().unwrap().id, "499");
        assert_eq!(pages.next(), None);
    }
    #[test]
    fn non_remote_sources_reuse_one_full_request_and_preserve_raw_offsets() {
        let cache = DetailCache::default();
        let calls = std::cell::Cell::new(0);
        let full = || {
            calls.set(calls.get() + 1);
            Ok((0..205)
                .map(|i| serde_json::json!({"id":i,"mid":i.to_string()}))
                .collect())
        };
        let mut loaded = LoadedPages::default();
        for page in 1..=3 {
            let (tracks, more) = cache
                .tx
                .page(
                    "tx",
                    page,
                    full,
                    super::super::platform_common::parse_tx_item,
                )
                .unwrap();
            let (ids, has_more) = cache
                .wy
                .page("wy", page, full, |v| v["id"].as_u64())
                .unwrap();
            assert_eq!(more, page < 3);
            assert_eq!(more, has_more);
            assert_eq!(tracks.len(), ids.len());
            assert_eq!(ids[0], u64::from(page - 1) * 100);
            if page == 1 {
                loaded = LoadedPages::start(1, tracks.into(), more);
            } else {
                loaded
                    .append(
                        page,
                        MusicPage {
                            songs: tracks,
                            has_more: more,
                        },
                    )
                    .unwrap();
            }
        }
        assert_eq!(calls.get(), 2);
        assert_eq!(loaded.count(), 205);
        assert_eq!(loaded.next(), None);
        assert_eq!(loaded.songs()[100].id, "tx_100");
    }
}
