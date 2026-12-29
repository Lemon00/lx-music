//! Bounded, local playback diagnostics. Never export signed URLs or local paths.
use super::*;
pub use crate::core::settings::ReplayGainMode;
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct Diagnostic {
    pub time_ms: u64,
    pub generation: u64,
    pub category: String,
    pub message: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct RadioRoutes {
    pub station_id: String,
    pub generation: u64,
    #[serde(skip)]
    pub candidates: Vec<ResolvedStream>,
    #[serde(skip)]
    pub persist_urls: Vec<Option<String>>,
    pub active: Option<usize>,
    pub preferred: Option<usize>,
    pub phase: String,
    pub attempt: usize,
}

pub fn endpoint_label(url: &str) -> String {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|url| {
            url.host_str().map(|host| {
                format!(
                    "{}://{}{}",
                    url.scheme(),
                    host,
                    url.port().map(|p| format!(":{p}")).unwrap_or_default()
                )
            })
        })
        .unwrap_or_else(|| "无效地址".into())
}

fn failure_message(error: &str) -> &'static str {
    let lower = error.to_ascii_lowercase();
    if lower.contains("timeout") || error.contains("超时") {
        "连接或音频响应超时"
    } else if error.contains("设备") || error.contains("音频输出") {
        "音频输出设备不可用，请检查设备或切换输出"
    } else if error.contains("解码") || error.contains("格式") {
        "音频格式不支持或数据损坏"
    } else if error.contains("文件") {
        "本地音频文件无法读取"
    } else if error.contains("取消") {
        "播放请求已取消"
    } else {
        "播放资源连接或解析失败，可重试或切换线路"
    }
}

impl Player {
    pub(super) fn diagnose(&self, category: &str, message: impl Into<String>) {
        let mut entries = self.diagnostics.lock();
        if entries.len() == 128 {
            entries.pop_front();
        }
        entries.push_back(Diagnostic {
            time_ms: crate::core::models::now_ms(),
            generation: self.load_gen.load(Ordering::Relaxed),
            category: category.into(),
            message: message.into(),
        });
    }

    pub(super) fn diagnose_failure(&self, error: &str) {
        self.diagnose("播放失败", failure_message(error));
    }

    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        self.diagnostics.lock().iter().cloned().collect()
    }

    pub fn export_diagnostics(&self, path: &std::path::Path) -> anyhow::Result<()> {
        let report = serde_json::json!({ "version": crate::VERSION,
            "platform": std::env::consts::OS, "playing": self.is_playing(),
            "loading": self.is_loading(), "live": self.is_live(), "events": self.diagnostics() });
        crate::core::storage::atomic_write(path, &serde_json::to_vec_pretty(&report)?)
    }

    pub(super) fn update_radio_route(
        &self,
        generation: u64,
        index: usize,
        attempt: usize,
        phase: &str,
    ) {
        let _control = self.control.lock();
        if self.load_gen.load(Ordering::Relaxed) != generation {
            return;
        }
        let mut routes = self.radio_routes.lock();
        if routes.generation != generation {
            return;
        }
        if index >= routes.candidates.len() {
            return;
        }
        // A fallback may not provide ICY at all; don't keep the failed
        // attempt's title in the dock, desktop lyrics or MPRIS metadata.
        if phase == "连接中" && self.radio_live_title.lock().take().is_some() {
            self.emit(super::PlayerEvent::LiveMeta(String::new()));
        }
        // Neither reaching prebuffer nor accepting the sink proves ongoing
        // playback. Only the decoder's consumption milestone can promote a route.
        if phase == "播放稳定" {
            if routes.active != Some(index) || routes.attempt != attempt || routes.phase != "已连接"
            {
                return;
            }
            if routes.preferred != Some(index) {
                let url = routes
                    .persist_urls
                    .get(index)
                    .and_then(Option::as_ref)
                    .unwrap_or(&routes.candidates[index].url);
                if self
                    .db
                    .try_set_kv(&format!("radio_route:{}", routes.station_id), url)
                    .is_ok()
                {
                    routes.preferred = Some(index);
                } else {
                    self.diagnose("电台线路", "成功线路未能保存");
                }
            }
        }
        routes.active = Some(index);
        routes.attempt = attempt;
        routes.phase = phase.into();
        self.diagnose(
            "电台线路",
            format!("线路 {} · 第 {} 次 · {}", index + 1, attempt, phase),
        );
    }

    pub(super) fn add_radio_route(
        &self,
        generation: u64,
        parent: usize,
        candidate: ResolvedStream,
    ) -> usize {
        let _control = self.control.lock();
        let mut routes = self.radio_routes.lock();
        if routes.generation != generation {
            return parent;
        }
        if let Some(index) = routes
            .candidates
            .iter()
            .position(|existing| existing.url == candidate.url)
        {
            return index;
        }
        let persist_url = routes
            .persist_urls
            .get(parent)
            .and_then(Clone::clone)
            .or_else(|| routes.candidates.get(parent).map(|route| route.url.clone()));
        routes.candidates.push(candidate);
        routes.persist_urls.push(persist_url);
        routes.candidates.len() - 1
    }

    pub fn radio_routes(&self) -> RadioRoutes {
        self.radio_routes.lock().clone()
    }

    pub fn select_radio_route(
        self: &Arc<Self>,
        station_id: &str,
        generation: u64,
        index: usize,
    ) -> anyhow::Result<()> {
        let _control = self.control.lock();
        anyhow::ensure!(!self.closed.load(Ordering::Acquire), "播放器已关闭");
        let station = self
            .current_radio()
            .ok_or_else(|| anyhow::anyhow!("当前没有电台"))?;
        let routes = self.radio_routes();
        anyhow::ensure!(
            station.uuid == station_id
                && self.load_gen.load(Ordering::Relaxed) == generation
                && routes.generation == generation,
            "电台状态已变化，请刷新线路"
        );
        let candidate = routes
            .candidates
            .get(index)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("线路不存在"))?;
        let persist_url = routes
            .persist_urls
            .get(index)
            .and_then(Clone::clone)
            .unwrap_or_else(|| candidate.url.clone());
        self.db
            .try_set_kv(&format!("radio_route:{station_id}"), &persist_url)?;
        *self.radio_route_override.lock() = Some((candidate, persist_url));
        self.radio_routes.lock().preferred = Some(index);
        self.diagnose("电台线路", format!("手动选择线路 {}", index + 1));
        if self.desired_playing.load(Ordering::Relaxed) {
            self.load_radio_locked((*station).clone());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn playlist_child_route_keeps_parent_preference_and_supports_manual_selection() {
        let db = crate::test_support::TestDb::new();
        let player = super::super::tests::player(&db);
        let parent = ResolvedStream {
            url: "https://radio.test/list.pls".into(),
            kind: StreamKind::Progressive,
        };
        let child = ResolvedStream {
            url: "https://cdn.test/live-aac".into(),
            kind: StreamKind::Progressive,
        };
        player.load_gen.store(7, Ordering::Relaxed);
        *player.radio_routes.lock() = RadioRoutes {
            station_id: "station".into(),
            generation: 7,
            candidates: vec![parent.clone()],
            persist_urls: vec![None],
            ..Default::default()
        };
        let child_index = player.add_radio_route(7, 0, child.clone());
        player.update_radio_route(7, child_index, 1, "已连接");
        assert!(db.db().get_kv("radio_route:station").is_none());
        player.update_radio_route(7, child_index, 1, "连接中断");
        player.update_radio_route(7, child_index, 1, "播放稳定");
        player.update_radio_route(7, child_index, 2, "已连接");
        player.update_radio_route(7, child_index, 1, "播放稳定");
        assert!(db.db().get_kv("radio_route:station").is_none());
        player.update_radio_route(7, child_index, 2, "播放稳定");
        assert_eq!(db.db().get_kv("radio_route:station").unwrap(), parent.url);

        *player.active_radio.lock() = Some(Arc::new(RadioStation {
            uuid: "station".into(),
            ..Default::default()
        }));
        player
            .select_radio_route("station", 7, child_index)
            .unwrap();
        assert_eq!(db.db().get_kv("radio_route:station").unwrap(), parent.url);
        assert_eq!(
            player.radio_route_override.lock().as_ref().unwrap().0,
            child
        );
    }

    #[test]
    fn diagnostic_labels_never_expose_credentials_or_signed_urls() {
        assert_eq!(
            endpoint_label("https://user:password@radio.test/live?token=secret"),
            "https://radio.test"
        );
        assert!(!failure_message("连接 https://radio.test?token=secret 失败").contains("secret"));
        let db = crate::test_support::TestDb::new();
        let p = super::super::tests::player(&db);
        for _ in 0..140 {
            p.diagnose_failure("解码错误 C:/private/music.mp3");
        }
        assert_eq!(p.diagnostics().len(), 128);
        let path = db.dir.join("diagnostic.json");
        p.export_diagnostics(&path).unwrap();
        assert!(!std::fs::read_to_string(path).unwrap().contains("private"));
    }
}
