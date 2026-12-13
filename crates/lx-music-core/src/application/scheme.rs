use crate::application::state::AppState;
use std::ffi::{OsStr, OsString};
use std::sync::Arc;

/// Check version flags without treating a search keyword as an option.
/// The iterator contains arguments after the executable name.
pub fn has_version_flag(args: impl IntoIterator<Item = OsString>) -> bool {
    let mut args = args.into_iter().peekable();
    while let Some(arg) = args.next() {
        if arg == "--" {
            break;
        }
        if arg == "--search" {
            if args.peek().is_some_and(|arg| search_keyword(arg).is_some()) {
                args.next();
            }
        } else if arg == "-v" || arg == "--version" {
            return true;
        }
    }
    false
}

fn search_keyword(arg: &OsStr) -> Option<&str> {
    arg.to_str()
        .filter(|s| !s.starts_with("--") && !s.trim().is_empty())
}

/// Applies LX Music scheme URLs passed by the operating system or command line.
///
/// Supported forms:
/// - `lxmusic://search?keyword=...&source=...&type=music|songlist`
/// - `lxmusic://play?keyword=...&source=...`
/// - `--search <keyword>`
pub fn apply_startup_args(state: &Arc<AppState>) {
    apply_args(state, std::env::args_os().skip(1));
}

pub(crate) fn apply_args(state: &Arc<AppState>, args: impl IntoIterator<Item = OsString>) {
    let args: Vec<_> = args.into_iter().collect();
    let mut index = 0;
    while index < args.len() {
        let Some(arg) = args[index].to_str() else {
            index += 1;
            continue;
        };
        if arg == "--search" {
            if let Some(keyword) = args.get(index + 1).and_then(|arg| search_keyword(arg)) {
                apply_search(state, keyword, None, Some("music"));
                index += 1;
            }
        } else if let Some(action) = parse_lxmusic_url(arg) {
            apply_search(
                state,
                &action.keyword,
                action.source.as_deref(),
                action.kind.as_deref(),
            );
            if action.play {
                apply_play(state, &action);
            }
        }
        index += 1;
    }
}

struct SchemeAction {
    play: bool,
    keyword: String,
    source: Option<String>,
    kind: Option<String>,
}

fn parse_lxmusic_url(raw: &str) -> Option<SchemeAction> {
    if raw.len() > 8192 || raw.chars().any(char::is_control) {
        return None;
    }
    let url = reqwest::Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "lxmusic" | "lx-music")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    if !matches!(host.as_str(), "search" | "play") {
        return None;
    }
    let mut params = std::collections::HashMap::new();
    for item in url
        .query()
        .unwrap_or("")
        .split('&')
        .filter(|s| !s.is_empty())
    {
        let (key, value) = item.split_once('=').unwrap_or((item, ""));
        let key = decode_component(key, true)?;
        let value = decode_component(value, true)?;
        if params.insert(key, value).is_some() {
            return None;
        }
    }
    let keyword = params
        .get("keyword")
        .or_else(|| params.get("q"))
        .cloned()
        .or_else(|| decode_component(url.path().trim_start_matches('/'), false))
        .unwrap_or_default();
    if keyword.trim().is_empty() || keyword.chars().any(char::is_control) {
        return None;
    }
    let source = params.get("source").filter(|s| !s.is_empty()).cloned();
    if source
        .as_deref()
        .is_some_and(|s| s != "all" && crate::core::models::Source::try_from_id(s).is_none())
    {
        return None;
    }
    let kind = params.get("type").map(String::as_str).unwrap_or("music");
    if !matches!(kind, "music" | "songlist") || (host == "play" && kind != "music") {
        return None;
    }
    Some(SchemeAction {
        play: host == "play",
        keyword,
        source: source.or_else(|| (host == "play").then(|| "all".into())),
        kind: Some(kind.into()),
    })
}

fn decode_component(raw: &str, query: bool) -> Option<String> {
    let bytes = raw.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'%'
            && !bytes
                .get(index + 1..index + 3)
                .is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit))
        {
            return None;
        }
    }
    let raw = if query {
        raw.replace('+', " ")
    } else {
        raw.to_string()
    };
    Some(urlencoding::decode(&raw).ok()?.into_owned())
}

fn apply_search(state: &Arc<AppState>, keyword: &str, source: Option<&str>, kind: Option<&str>) {
    state.player.cancel_external_play();
    *state.navigation.search_text.lock() = keyword.trim().to_string();
    if let Some(source) = source.filter(|source| !source.trim().is_empty()) {
        *state.navigation.search_source.lock() = source.to_string();
    }
    if let Some(kind @ ("songlist" | "music")) = kind {
        *state.navigation.search_type.lock() = kind.into();
    }
    state.request_search();
    state.toast(format!("已通过 Scheme URL 搜索：{keyword}"));
}

/// Play the first song on page one, using the requested platform (default all).
/// Any later pause/stop/play command invalidates this delayed search result.
fn apply_play(state: &Arc<AppState>, action: &SchemeAction) {
    let generation = state.player.reserve_external_play();
    let keyword = action.keyword.trim().to_string();
    let source = action.source.clone().unwrap_or_else(|| "all".into());
    let weak = Arc::downgrade(state);
    if !crate::core::worker::spawn_urgent(move || {
        let Some(state) = weak.upgrade() else {
            return;
        };
        if !state.player.external_play_is_current(generation) {
            return;
        }
        let result = state.sources.search(&keyword, &source, 1);
        if !state.player.external_play_is_current(generation) {
            return;
        }
        match result {
            Ok((result, _)) => match result.list.into_iter().next() {
                Some(music) => {
                    state.player.play_external_if_current(generation, music);
                }
                None => state.toast("Scheme 播放失败：没有匹配歌曲"),
            },
            Err(error) => state.toast(format!("Scheme 播放搜索失败: {error}")),
        }
    }) {
        state.toast("后台任务繁忙，Scheme 播放未执行，请重试");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_flags_respect_search_values_and_option_terminator() {
        for (args, expected) in [
            (vec!["-v"], true),
            (vec!["--version"], true),
            (vec!["--no-fx", "-v"], true),
            (vec!["--search", "-v"], false),
            (vec!["--search", "-v", "--version"], true),
            (vec!["--search", "song", "-v"], true),
            (vec!["--search", "--version"], true),
            (vec!["--search"], false),
            (vec!["--", "-v"], false),
            (vec!["--search", "song", "--", "--version"], false),
            (vec!["lxmusic://search?keyword=-v"], false),
            (vec![], false),
        ] {
            assert_eq!(
                has_version_flag(args.iter().map(OsString::from)),
                expected,
                "{args:?}"
            );
        }
    }

    #[test]
    fn scheme_decodes_query_path_and_excludes_fragment() {
        let action =
            parse_lxmusic_url("LXMUSIC://search?keyword=a+b%2Bc&source=kw#ignored").unwrap();
        assert_eq!(action.keyword, "a b+c");
        assert_eq!(action.source.as_deref(), Some("kw"));
        assert_eq!(action.kind.as_deref(), Some("music"));
        assert!(!action.play);
        assert!(
            parse_lxmusic_url("lxmusic://play?keyword=test")
                .unwrap()
                .play
        );
        let path = parse_lxmusic_url("lx-music://search/%E4%B8%AD%E6%96%87+song").unwrap();
        assert_eq!(path.keyword, "中文+song");
        let action = parse_lxmusic_url("lxmusic://search?q=test&type=songlist").unwrap();
        assert_eq!(action.kind.as_deref(), Some("songlist"));
    }

    #[test]
    fn scheme_rejects_unknown_commands_and_ambiguous_or_malformed_values() {
        for invalid in [
            "lxmusic://delete?keyword=test",
            "lxmusic://playback?keyword=test",
            "lxmusic://search?keyword=test&source=typo",
            "lxmusic://search?keyword=test&type=typo",
            "lxmusic://search?keyword=%FF",
            "lxmusic://search?keyword=%GG",
            "lxmusic://search?keyword=%",
            "lxmusic://search?keyword=%0A",
            "lxmusic://search?keyword=one&keyword=two",
            "lxmusic://user@search?q=one",
            "lxmusic://play?q=one&type=songlist",
            "lxmusic://search?q=+++",
            "https://search?q=test",
        ] {
            assert!(parse_lxmusic_url(invalid).is_none(), "{invalid}");
        }
    }
}
