//! Commands and bounded tool results shared by both frontends.
pub mod features;
pub mod folders;
use super::{
    relink::{self, Cancellation, MissingFile},
    state::AppState,
};
use crate::core::{
    db::HistoryOrder,
    models::{MusicInfo, Page},
    settings::LightweightMode,
};
use crate::player::queue::QueueSection;
use crate::radio::models::RadioStation;
use parking_lot::Mutex;
use std::{
    path::PathBuf,
    sync::{Arc, Weak},
};

#[derive(Clone, Debug)]
pub enum ToolRequest {
    Folders(folders::Request),
    Feature(features::Request),
    Palette(String),
    History(HistoryOrder, u32),
    Health,
    Candidates(Box<MusicInfo>, u64),
    QuickFiles,
    Files(Option<PathBuf>),
}
#[derive(Clone, Debug)]
pub enum Command {
    Folder(folders::Action),
    Feature(features::Action),
    Toggle,
    Next,
    Previous,
    Lightweight,
    Theme(bool),
    Page(Page),
    Playlist(String),
    Play(MusicInfo),
    Radio(RadioStation),
    Retry,
    Replace {
        expected: String,
        generation: u64,
        music: MusicInfo,
    },
    View(ToolRequest),
    ClearHistory,
    Relink(Vec<(MissingFile, PathBuf)>),
    SaveQueue(QueueSection, String),
}
impl Command {
    pub fn needs_confirmation(&self) -> bool {
        matches!(
            self,
            Self::Folder(
                folders::Action::Commit(_)
                    | folders::Action::Forget(_)
                    | folders::Action::Migrate(..)
            ) | Self::ClearHistory
                | Self::Relink(_)
                | Self::Feature(features::Action::Restore(_))
        )
    }
}
#[derive(Clone, Debug)]
pub struct ToolRow {
    pub label: String,
    pub command: Option<Command>,
}
#[derive(Clone, Debug, Default)]
pub struct ToolPage {
    pub title: String,
    pub rows: Vec<ToolRow>,
    pub has_more: bool,
}
pub enum CommandOutcome {
    Done(String),
    Navigate(Page),
    View(ToolRequest),
}

pub fn query(
    state: &AppState,
    request: &ToolRequest,
    cancel: &Cancellation,
) -> anyhow::Result<ToolPage> {
    cancel.check()?;
    let mut page = ToolPage::default();
    match request {
        ToolRequest::Folders(request) => return folders::query(state, request, cancel),
        ToolRequest::Feature(request) => return features::query(state, request, cancel),
        ToolRequest::Palette(text) => {
            anyhow::ensure!(text.chars().count() <= 256, "关键词过长");
            page.title = "命令 / 本地歌曲 / 歌单".into();
            let mut commands = vec![
                ("播放 / 暂停", Command::Toggle),
                ("下一首", Command::Next),
                ("上一首", Command::Previous),
                ("切换轻量模式", Command::Lightweight),
                ("切换深色主题", Command::Theme(true)),
                ("切换浅色主题", Command::Theme(false)),
                (
                    "最近播放",
                    Command::View(ToolRequest::History(HistoryOrder::Recent, 1)),
                ),
                (
                    "播放次数排行",
                    Command::View(ToolRequest::History(HistoryOrder::MostPlayed, 1)),
                ),
                ("音源健康状态", Command::View(ToolRequest::Health)),
                ("重试当前歌曲", Command::Retry),
                (
                    "更新文件夹 / 记住此目录",
                    Command::View(folders::view(folders::Request::Manage)),
                ),
                (
                    "换盘迁移 / 目录映射",
                    Command::View(folders::view(folders::Request::OldRoot)),
                ),
                (
                    "快速查缺 · 仅检查本地文件路径",
                    Command::View(ToolRequest::QuickFiles),
                ),
                (
                    "失效文件巡检 / 重新定位",
                    Command::View(ToolRequest::Files(None)),
                ),
                ("打开搜索", Command::Page(Page::Search)),
                ("打开歌单", Command::Page(Page::List)),
                ("打开网络电台", Command::Page(Page::Radio)),
                ("打开下载", Command::Page(Page::Download)),
                ("打开设置", Command::Page(Page::Setting)),
                ("打开歌词详情", Command::Page(Page::PlayDetail)),
            ];
            commands.extend(features::palette());
            if let Some(path) = text.trim().strip_prefix("恢复备份 ") {
                commands.push((
                    "预览指定备份",
                    Command::View(ToolRequest::Feature(features::Request::Preview(
                        PathBuf::from(path.trim().trim_matches('"')),
                    ))),
                ));
            }
            if let Some((music, generation)) = state.player.current_request() {
                commands.push((
                    "查找当前歌曲的换源候选",
                    Command::View(ToolRequest::Candidates(Box::new(music), generation)),
                ));
            }
            let text = text.trim().to_lowercase();
            page.rows.extend(
                commands
                    .into_iter()
                    .filter(|(label, _)| {
                        label.to_lowercase().contains(&text)
                            || (*label == "预览指定备份" && text.starts_with("恢复备份 "))
                    })
                    .map(|(label, command)| ToolRow {
                        label: label.into(),
                        command: Some(command),
                    }),
            );
            if !text.is_empty() {
                cancel.check()?;
                page.rows
                    .extend(
                        state
                            .db
                            .search_playlists(&text)?
                            .into_iter()
                            .map(|list| ToolRow {
                                label: format!("歌单 · {}", list.name),
                                command: Some(Command::Playlist(list.id)),
                            }),
                    );
                cancel.check()?;
                page.rows.extend(
                    state
                        .db
                        .search_library(&text, true, 1)?
                        .songs
                        .into_iter()
                        .take(50)
                        .map(|music| ToolRow {
                            label: format!("本地 · {}", music.display_title()),
                            command: Some(Command::Play(music)),
                        }),
                );
                cancel.check()?;
                page.rows
                    .extend(
                        state
                            .radio
                            .palette_search(&text, 20)?
                            .into_iter()
                            .map(|station| ToolRow {
                                label: format!(
                                    "电台 · {} ({})",
                                    station.name,
                                    station.location_label()
                                ),
                                command: Some(Command::Radio(station)),
                            }),
                    );
            }
        }
        ToolRequest::History(order, number) => {
            state.player.flush_listening_history();
            let (rows, more) = state.db.listening_history(*order, *number)?;
            page.title = format!(
                "{} · 第 {} 页（保留最近 10000 次有效播放）",
                if *order == HistoryOrder::Recent {
                    "最近播放"
                } else {
                    "播放次数"
                },
                number
            );
            page.has_more = more;
            page.rows = rows
                .into_iter()
                .map(|row| ToolRow {
                    label: format!(
                        "{} · {} 次 · 收听 {} 分 {} 秒",
                        row.music.display_title(),
                        row.plays,
                        row.heard_ms / 60_000,
                        (row.heard_ms / 1000) % 60
                    ),
                    command: Some(Command::Play(row.music)),
                })
                .collect();
            page.rows.push(ToolRow {
                label: "清空播放记录…".into(),
                command: Some(Command::ClearHistory),
            });
        }
        ToolRequest::Health => {
            page.title = "音源状态 · 仅记录实际解析，不主动探测".into();
            page.rows = state
                .sources
                .source_health()
                .into_iter()
                .map(|health| ToolRow {
                    label: format!(
                        "{} · {} ms · 失败 {}/{} · 冷却 {} 秒{}",
                        health.key,
                        health.latency_ms,
                        health.failures,
                        health.attempts,
                        health.retry_after_secs,
                        health.error.map(|e| format!(" · {e}")).unwrap_or_default()
                    ),
                    command: None,
                })
                .collect();
            page.rows.insert(
                0,
                ToolRow {
                    label: state.sources.playback_hint().map_or_else(
                        || "JS 音源已就绪，实际可用性取决于曲目".into(),
                        |hint| format!("{hint} · GTK 设置 → 音源设置"),
                    ),
                    command: None,
                },
            );
            page.rows.push(ToolRow {
                label: "解除冷却并重试当前歌曲".into(),
                command: Some(Command::Retry),
            });
            if let Some((music, generation)) = state.player.current_request() {
                page.rows.push(ToolRow {
                    label: "查找换源候选".into(),
                    command: Some(Command::View(ToolRequest::Candidates(
                        Box::new(music),
                        generation,
                    ))),
                });
            }
        }
        ToolRequest::Candidates(music, generation) => {
            anyhow::ensure!(
                state
                    .player
                    .current_request()
                    .is_some_and(
                        |(current, active)| current.id == music.id && active == *generation
                    ),
                "歌曲已切换，请重新查找候选"
            );
            page.title = format!("换源候选 · {}", music.display_title());
            page.rows = state
                .sources
                .find_music_cancellable(music, &|| cancel.is_cancelled())?
                .into_iter()
                .take(10)
                .map(|candidate| ToolRow {
                    label: format!(
                        "{} · {}",
                        candidate.source.alias(),
                        candidate.display_title()
                    ),
                    command: Some(Command::Replace {
                        expected: music.id.clone(),
                        generation: *generation,
                        music: candidate,
                    }),
                })
                .collect();
        }
        ToolRequest::QuickFiles | ToolRequest::Files(_) => {
            let (mode, preview) = if let ToolRequest::Files(folder) = request {
                (
                    "深度巡检",
                    relink::preview(&state.db, folder.as_deref(), cancel)?,
                )
            } else {
                page.rows.push(ToolRow {
                    label: "深度巡检 / 重新定位 · 核对文件指纹，查找同路径替换".into(),
                    command: Some(Command::View(ToolRequest::Files(None))),
                });
                (
                    "快速查缺（未核对内容）",
                    relink::quick_check(&state.db, cancel)?,
                )
            };
            page.title = format!(
                "{mode} · 已检查 {} 首，待定位 {} 首{}",
                preview.checked,
                preview.entries.len(),
                if preview.truncated {
                    "（已达扫描或候选上限，请缩小搜索目录）"
                } else {
                    ""
                }
            );
            page.rows.push(ToolRow {
                label: "换盘迁移：按旧根目录映射到新目录".into(),
                command: Some(Command::View(folders::view(folders::Request::OldRoot))),
            });
            let mut batch = Vec::new();
            for row in preview.entries {
                let status = match row.state {
                    relink::FileState::Missing => "文件缺失",
                    relink::FileState::Replaced => "文件内容已变化，请重新定位",
                    relink::FileState::Unavailable => "路径不可访问或磁盘离线，未判定删除",
                };
                page.rows.push(ToolRow {
                    label: format!(
                        "{} · {} · {}",
                        row.music.display_title(),
                        status,
                        row.music.file_path.as_deref().unwrap_or_default()
                    ),
                    command: None,
                });
                if row.candidates.len() == 1 {
                    batch.push((row.clone(), row.candidates[0].clone()));
                }
                for path in &row.candidates {
                    page.rows.push(ToolRow {
                        label: format!("重新定位到 {}…", path.display()),
                        command: Some(Command::Relink(vec![(row.clone(), path.clone())])),
                    });
                }
            }
            if !batch.is_empty() {
                page.rows.push(ToolRow {
                    label: format!("应用全部 {} 个唯一匹配…", batch.len()),
                    command: Some(Command::Relink(batch)),
                });
            }
        }
    }
    cancel.check()?;
    Ok(page)
}

pub fn execute(
    state: &Arc<AppState>,
    command: Command,
    cancel: &Cancellation,
) -> anyhow::Result<CommandOutcome> {
    cancel.check()?;
    match command {
        Command::Folder(action) => return folders::execute(state, action, cancel),
        Command::Feature(command) => return features::execute(state, command, cancel),
        Command::Toggle => state.player.toggle(),
        Command::Next => state.player.next(),
        Command::Previous => state.player.prev(),
        Command::Lightweight => state.update_settings(|settings| {
            settings.lightweight_mode = if settings.lightweight_mode == LightweightMode::Off {
                LightweightMode::On
            } else {
                LightweightMode::Off
            };
        }),
        Command::Theme(dark) => state.update_settings(|settings| {
            settings.theme_id = if dark {
                settings.theme_dark_id.clone()
            } else {
                settings.theme_light_id.clone()
            };
        }),
        Command::Page(page) => {
            state.goto_page(page);
            return Ok(CommandOutcome::Navigate(page));
        }
        Command::Playlist(id) => {
            *state.navigation.current_list_id.lock() = id;
            state.goto_page(Page::List);
            return Ok(CommandOutcome::Navigate(Page::List));
        }
        Command::Play(music) => state.player.play_music(music),
        Command::Radio(station) => {
            let name = station.name.clone();
            state.player.play_radio(station.clone(), vec![station]);
            return Ok(CommandOutcome::Done(format!("正在连接电台：{name}")));
        }
        Command::Retry => {
            state.sources.reset_source_cooldown();
            state.player.retry_current()?;
        }
        Command::Replace {
            expected,
            generation,
            music,
        } => {
            state
                .player
                .replace_current_if(&expected, generation, music)?;
        }
        Command::View(request) => return Ok(CommandOutcome::View(request)),
        Command::ClearHistory => {
            state.db.clear_listening_history()?;
            return Ok(CommandOutcome::View(ToolRequest::History(
                HistoryOrder::Recent,
                1,
            )));
        }
        Command::Relink(selected) => {
            let changes = relink::apply(&state.db, &selected, cancel)?;
            let count = changes.len();
            state.player.refresh_local_paths(&changes);
            return Ok(CommandOutcome::Done(format!(
                "已重新定位 {count} 首，歌单与收藏关系已保留"
            )));
        }
        Command::SaveQueue(section, name) => {
            let (_, count, merged) = state.player.save_queue_as_playlist(&name, section)?;
            return Ok(CommandOutcome::Done(format!(
                "已保存 {count} 首，合并 {merged} 个重复项"
            )));
        }
    }
    Ok(CommandOutcome::Done("已执行".into()))
}

type Deliver = Box<dyn FnOnce(anyhow::Result<ToolPage>) + Send>;
#[derive(Default)]
struct Jobs {
    pending: Option<(ToolRequest, Cancellation, Deliver)>,
    current: Cancellation,
    running: bool,
}
#[derive(Default)]
pub struct ToolJobs {
    inner: Mutex<Jobs>,
}
impl ToolJobs {
    /// One running request and one latest pending request, even when typing rapidly.
    pub fn submit(
        self: &Arc<Self>,
        state: Weak<AppState>,
        request: ToolRequest,
        deliver: impl FnOnce(anyhow::Result<ToolPage>) + Send + 'static,
    ) {
        let mut jobs = self.inner.lock();
        jobs.current.cancel();
        if let Some((_, cancel, _)) = jobs.pending.take() {
            cancel.cancel();
        }
        jobs.pending = Some((request, Cancellation::default(), Box::new(deliver)));
        if jobs.running {
            return;
        }
        jobs.running = true;
        drop(jobs);
        let runner = self.clone();
        if !crate::core::worker::spawn_work(move || loop {
            let (request, cancel, deliver) = {
                let mut jobs = runner.inner.lock();
                let Some(job) = jobs.pending.take() else {
                    jobs.running = false;
                    return;
                };
                jobs.current = job.1.clone();
                job
            };
            let Some(state) = state.upgrade() else {
                runner.cancel();
                runner.inner.lock().running = false;
                return;
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                query(&state, &request, &cancel)
            }))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("后台查询发生异常，请重试")));
            if !cancel.is_cancelled() {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| deliver(result)));
            }
        }) {
            let mut jobs = self.inner.lock();
            jobs.running = false;
            if let Some((_, _, deliver)) = jobs.pending.take() {
                drop(jobs);
                deliver(Err(anyhow::anyhow!("后台任务繁忙，请重试")));
            }
        }
    }
    pub fn cancel(&self) {
        let mut jobs = self.inner.lock();
        jobs.current.cancel();
        if let Some((_, cancel, _)) = jobs.pending.take() {
            cancel.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        core::{runtime_settings::RuntimeSettings, settings::SettingsFile},
        player::Player,
        source::SourceHub,
    };
    use std::time::Duration;

    #[test]
    fn rapid_queries_keep_only_the_latest_pending_request_and_can_be_cancelled() {
        let fixture = crate::test_support::TestDb::new();
        let settings = Arc::new(RuntimeSettings::new(Default::default()));
        let sources = Arc::new(SourceHub::new(fixture.db(), settings.clone()));
        let player = Player::new(fixture.db(), sources.clone(), settings.clone()).unwrap();
        let state = AppState::from_components(
            fixture.db(),
            settings,
            sources,
            player,
            SettingsFile::new(fixture.dir.join("config.json")),
        );
        let jobs = state.tool_jobs.clone();
        let (entered, started) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let (delivered, results) = std::sync::mpsc::channel();
        let timeout = Duration::from_secs(5);
        jobs.submit(
            Arc::downgrade(&state),
            ToolRequest::Palette(String::new()),
            move |result| {
                result.unwrap();
                entered.send(()).unwrap();
                released.recv_timeout(timeout).unwrap();
            },
        );
        started.recv_timeout(timeout).unwrap();
        for index in 0..100 {
            let delivered = delivered.clone();
            jobs.submit(
                Arc::downgrade(&state),
                ToolRequest::Palette(format!("obsolete-{index}")),
                move |result| delivered.send((index, result)).unwrap(),
            );
        }
        jobs.cancel();
        {
            let inner = jobs.inner.lock();
            assert!(inner.pending.is_none());
            assert!(inner.current.is_cancelled());
        }
        jobs.submit(
            Arc::downgrade(&state),
            ToolRequest::Palette("最近播放".into()),
            move |result| delivered.send((100, result)).unwrap(),
        );
        release.send(()).unwrap();
        let (index, result) = results.recv_timeout(timeout).unwrap();
        assert_eq!(index, 100);
        assert_eq!(result.unwrap().rows[0].label, "最近播放");
        jobs.cancel();
        state.player.shutdown();
    }
}
