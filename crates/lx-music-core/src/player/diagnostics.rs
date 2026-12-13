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
        let Some(candidate) = routes.candidates.get(index) else {
            return;
        };
        if phase == "已连接" {
            if self
                .db
                .try_set_kv(
                    &format!("radio_route:{}", routes.station_id),
                    &candidate.url,
                )
                .is_err()
            {
                self.diagnose("电台线路", "成功线路未能保存");
            }
            routes.preferred = Some(index);
        }
        routes.active = Some(index);
        routes.attempt = attempt;
        routes.phase = phase.into();
        self.diagnose(
            "电台线路",
            format!("线路 {} · 第 {} 次 · {}", index + 1, attempt, phase),
        );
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
            .ok_or_else(|| anyhow::anyhow!("线路不存在"))?;
        self.db
            .try_set_kv(&format!("radio_route:{station_id}"), &candidate.url)?;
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
