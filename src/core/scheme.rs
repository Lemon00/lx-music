use crate::core::models::Page;
use crate::core::state::AppState;
use std::sync::Arc;

/// Applies LX Music scheme URLs passed by the operating system or command line.
///
/// Supported forms:
/// - `lxmusic://search?keyword=...&source=...&type=music|songlist`
/// - `lxmusic://play?keyword=...&source=...`
/// - `--search <keyword>`
pub fn apply_startup_args(state: &Arc<AppState>) {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg == "--search" {
            if let Some(keyword) = args.get(index + 1) {
                apply_search(state, keyword, None, None);
                index += 1;
            }
        } else if let Some(action) = parse_lxmusic_url(arg) {
            apply_search(state, &action.keyword, action.source.as_deref(), action.kind.as_deref());
        }
        index += 1;
    }
}

struct SchemeAction {
    keyword: String,
    source: Option<String>,
    kind: Option<String>,
}

fn parse_lxmusic_url(raw: &str) -> Option<SchemeAction> {
    let lower = raw.to_ascii_lowercase();
    if !lower.starts_with("lxmusic://") && !lower.starts_with("lx-music://") {
        return None;
    }
    let tail = raw.split_once("://")?.1;
    let (host, query) = tail.split_once('?').unwrap_or((tail, ""));
    let params = query
        .split('&')
        .filter_map(|item| {
            let (key, value) = item.split_once('=')?;
            Some((
                urlencoding::decode(key).ok()?.into_owned(),
                urlencoding::decode(value).ok()?.into_owned(),
            ))
        })
        .collect::<std::collections::HashMap<_, _>>();
    let keyword = params
        .get("keyword")
        .or_else(|| params.get("q"))
        .cloned()
        .or_else(|| host.strip_prefix("search/").map(str::to_string))
        .unwrap_or_default();
    if keyword.trim().is_empty() {
        return None;
    }
    Some(SchemeAction {
        keyword,
        source: params.get("source").cloned(),
        kind: params
            .get("type")
            .cloned()
            .or_else(|| host.starts_with("play").then(|| "music".into())),
    })
}

fn apply_search(state: &Arc<AppState>, keyword: &str, source: Option<&str>, kind: Option<&str>) {
    *state.search_text.lock() = keyword.trim().to_string();
    if let Some(source) = source.filter(|source| !source.trim().is_empty()) {
        *state.search_source.lock() = source.to_string();
    }
    if matches!(kind, Some("songlist")) {
        *state.search_type.lock() = "songlist".into();
    }
    state.goto_page(Page::Search);
    state.toast(format!("已通过 Scheme URL 搜索：{keyword}"));
}
