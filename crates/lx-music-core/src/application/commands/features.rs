//! Shared feature pages: GTK and the terminal use exactly the same commands.
use super::*;
use crate::application::state::Backup;
use crate::core::db::smart::{SmartKind, SmartRule};
use crate::player::{
    diagnostics::{endpoint_label, ReplayGainMode},
    Player,
};

#[derive(Clone, Debug)]
pub enum Request {
    Diagnostics,
    Routes,
    Output,
    Gain,
    Backups,
    Preview(PathBuf),
    SmartLists,
    Smart(SmartRule),
}

#[derive(Clone, Debug)]
pub enum Action {
    ExportDiagnostics,
    Route {
        station: String,
        generation: u64,
        index: usize,
    },
    Output(String),
    Gain(ReplayGainMode),
    CreateBackup,
    Restore(Arc<Backup>),
    SaveRule(SmartRule),
    PlaySmart(SmartRule),
    SaveSmart(SmartRule),
}

fn view(request: Request) -> Command {
    Command::View(ToolRequest::Feature(request))
}
fn action(action: Action) -> Command {
    Command::Feature(action)
}
fn row(label: impl Into<String>, command: Option<Command>) -> ToolRow {
    ToolRow {
        label: label.into(),
        command,
    }
}

pub fn palette() -> Vec<(&'static str, Command)> {
    vec![
        ("播放诊断 / 导出报告", view(Request::Diagnostics)),
        ("电台线路 / 重试 / 切换", view(Request::Routes)),
        ("音频输出设备", view(Request::Output)),
        ("本地 ReplayGain 音量标准化", view(Request::Gain)),
        ("统一备份 / 恢复", view(Request::Backups)),
        ("智能歌单", view(Request::SmartLists)),
    ]
}

pub fn query(
    state: &AppState,
    request: &Request,
    cancel: &Cancellation,
) -> anyhow::Result<ToolPage> {
    let mut page = ToolPage::default();
    match request {
        Request::Diagnostics => {
            page.title = "播放诊断 · 最近 128 条 · 本地保存".into();
            page.rows
                .push(row("电台线路管理", Some(view(Request::Routes))));
            page.rows
                .push(row("音频输出设备", Some(view(Request::Output))));
            page.rows
                .push(row("导出诊断报告", Some(action(Action::ExportDiagnostics))));
            page.rows.push(row("刷新诊断", Some(view(request.clone()))));
            page.rows
                .extend(state.player.diagnostics().into_iter().rev().map(|event| {
                    row(
                        format!(
                            "{} · 请求 {} · {} · {}",
                            event.time_ms, event.generation, event.category, event.message
                        ),
                        None,
                    )
                }));
        }
        Request::Routes => {
            let routes = state.player.radio_routes();
            let current = state.player.current_radio();
            page.title = format!(
                "电台线路 · {}",
                current
                    .as_ref()
                    .map(|s| s.name.as_str())
                    .unwrap_or("尚未选择电台")
            );
            page.rows
                .push(row("刷新线路状态", Some(view(request.clone()))));
            if current.is_some() {
                page.rows
                    .push(row("重新连接当前电台", Some(Command::Retry)));
                page.rows.push(row(
                    format!(
                        "{} · 第 {} 次连接 · {}",
                        routes.phase,
                        routes.attempt,
                        if state.player.is_playing() {
                            "播放中"
                        } else if state.player.is_loading() {
                            "加载中"
                        } else {
                            "已断开 / 暂停"
                        }
                    ),
                    None,
                ));
                for (index, route) in routes.candidates.iter().enumerate() {
                    page.rows.push(row(
                        format!(
                            "{}线路 {} · {:?} · {}{}",
                            if routes.active == Some(index) {
                                "当前 "
                            } else {
                                "备用 "
                            },
                            index + 1,
                            route.kind,
                            endpoint_label(&route.url),
                            if routes.preferred == Some(index) {
                                " · 下次优先"
                            } else {
                                ""
                            }
                        ),
                        Some(action(Action::Route {
                            station: routes.station_id.clone(),
                            generation: routes.generation,
                            index,
                        })),
                    ));
                }
            }
        }
        Request::Output => {
            let selected = state.settings.read().output_device.clone();
            page.title = format!(
                "音频输出 · {}",
                if selected.is_empty() {
                    "系统默认"
                } else {
                    &selected
                }
            );
            page.rows
                .push(row("刷新设备列表", Some(view(request.clone()))));
            page.rows.push(row(
                "跟随系统默认设备",
                Some(action(Action::Output(String::new()))),
            ));
            for name in Player::output_devices()? {
                page.rows.push(row(
                    format!("{}{}", if name == selected { "✓ " } else { "" }, name),
                    Some(action(Action::Output(name))),
                ));
            }
            page.rows.push(row(
                "切换保留歌曲进度和暂停状态；设备断开后暂停，按播放重试。",
                None,
            ));
        }
        Request::Gain => {
            let mode = state.settings.read().replay_gain;
            page.title = "本地 ReplayGain · 使用文件标签".into();
            for (next, name) in [
                (ReplayGainMode::Off, "关闭"),
                (ReplayGainMode::Track, "歌曲增益"),
                (ReplayGainMode::Album, "专辑增益"),
            ] {
                page.rows.push(row(
                    format!("{}{}", if next == mode { "✓ " } else { "" }, name),
                    Some(action(Action::Gain(next))),
                ));
            }
            page.rows.push(row("只处理本地歌曲；缺专辑标签时使用歌曲增益，缺增益标签时保持原音量。峰值标签限制增益，无峰值时不放大。", None));
        }
        Request::Backups => {
            let directory = state.backup_directory();
            page.title = "统一备份 / 恢复".into();
            page.rows.push(row(
                "创建完整用户数据备份",
                Some(action(Action::CreateBackup)),
            ));
            page.rows
                .push(row(format!("备份目录：{}", directory.display()), None));
            page.rows.push(row("含歌单、歌词、历史、电台和设置（含连接凭据）；不含音频文件、下载任务、缓存和自定义音源脚本。", None));
            page.rows.push(row(
                "从其他位置恢复：在全部命令中输入「恢复备份 文件路径」。",
                None,
            ));
            page.rows
                .push(row("刷新备份列表", Some(view(request.clone()))));
            if directory.is_dir() {
                let mut files = Vec::new();
                for entry in std::fs::read_dir(&directory)? {
                    cancel.check()?;
                    let entry = entry?;
                    if entry.file_type()?.is_file()
                        && entry.path().extension().is_some_and(|e| e == "json")
                    {
                        files.push((entry.metadata()?.modified()?, entry.path()));
                    }
                }
                files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
                for (_, path) in files.into_iter().take(100) {
                    page.rows.push(row(
                        format!(
                            "预览 {}",
                            path.file_name().unwrap_or_default().to_string_lossy()
                        ),
                        Some(view(Request::Preview(path))),
                    ));
                }
            }
        }
        Request::Preview(path) => {
            let backup = Arc::new(Backup::read(path)?);
            page.title = format!("恢复预览 · {}", path.display());
            page.rows.push(row(backup.summary()?, None));
            page.rows.push(row("将替换当前用户数据和设置，并停止播放；执行前自动保存恢复前快照。音频文件不会随备份迁移。", None));
            page.rows.push(row(
                "确认替换并恢复这份备份…",
                Some(action(Action::Restore(backup))),
            ));
        }
        Request::SmartLists => {
            page.title = "智能歌单 · 打开时自动计算".into();
            page.rows.push(row(
                "基于保留的最近 10000 次播放；未听表示这些记录中未出现。",
                None,
            ));
            for rule in state.db.smart_rules()? {
                page.rows
                    .push(row(rule.name.clone(), Some(view(Request::Smart(rule)))));
            }
        }
        Request::Smart(rule) => {
            state.player.flush_listening_history();
            let songs = state.db.smart_songs(rule, crate::core::models::now_ms())?;
            page.title = format!("{} · {} 首（最多 500）", rule.name, songs.len());
            page.rows
                .push(row("返回智能歌单", Some(view(Request::SmartLists))));
            if rule.kind != SmartKind::UnheardFavorites {
                let mut next = rule.clone();
                next.days = match rule.days {
                    7 => 30,
                    30 => 90,
                    90 => 365,
                    _ => 7,
                };
                page.rows.push(row(
                    format!("时间范围：{} 天 · 点击改为 {} 天", rule.days, next.days),
                    Some(view(Request::Smart(next))),
                ));
            }
            if rule.kind == SmartKind::Frequent {
                let mut next = rule.clone();
                next.min_plays = match rule.min_plays {
                    1 => 3,
                    3 => 5,
                    5 => 10,
                    _ => 1,
                };
                page.rows.push(row(
                    format!("至少播放 {} 次 · 点击更改", rule.min_plays),
                    Some(view(Request::Smart(next))),
                ));
            }
            let mut next = rule.clone();
            next.local_only = !next.local_only;
            page.rows.push(row(
                format!("仅本地歌曲：{} · 点击切换", rule.local_only),
                Some(view(Request::Smart(next))),
            ));
            page.rows.push(row(
                "保存当前规则",
                Some(action(Action::SaveRule(rule.clone()))),
            ));
            if !songs.is_empty() {
                page.rows.push(row(
                    "播放全部结果",
                    Some(action(Action::PlaySmart(rule.clone()))),
                ));
                page.rows.push(row(
                    "将结果保存为普通歌单",
                    Some(action(Action::SaveSmart(rule.clone()))),
                ));
            }
            page.rows.extend(
                songs
                    .into_iter()
                    .map(|music| row(music.display_title(), Some(Command::Play(music)))),
            );
        }
    }
    cancel.check()?;
    Ok(page)
}

pub fn execute(
    state: &Arc<AppState>,
    command: Action,
    cancel: &Cancellation,
) -> anyhow::Result<CommandOutcome> {
    cancel.check()?;
    let message = match command {
        Action::ExportDiagnostics => {
            let path = state
                .backup_directory()
                .with_file_name("diagnostics")
                .join(format!("playback-{}.json", crate::core::models::now_ms()));
            state.player.export_diagnostics(&path)?;
            format!("诊断报告已导出：{}", path.display())
        }
        Action::Route {
            station,
            generation,
            index,
        } => {
            state
                .player
                .select_radio_route(&station, generation, index)?;
            return Ok(CommandOutcome::View(ToolRequest::Feature(Request::Routes)));
        }
        Action::Output(name) => {
            anyhow::ensure!(
                name.is_empty() || Player::output_devices()?.contains(&name),
                "设备已断开，请刷新列表"
            );
            state.update_settings(|settings| settings.output_device = name);
            return Ok(CommandOutcome::View(ToolRequest::Feature(Request::Output)));
        }
        Action::Gain(mode) => {
            state.update_settings(|settings| settings.replay_gain = mode);
            return Ok(CommandOutcome::View(ToolRequest::Feature(Request::Gain)));
        }
        Action::CreateBackup => format!("备份已保存：{}", state.export_backup()?.display()),
        Action::Restore(backup) => format!(
            "恢复完成；恢复前快照：{}",
            state.restore_backup(&backup)?.display()
        ),
        Action::SaveRule(rule) => {
            state.db.save_smart_rule(&rule)?;
            "智能歌单规则已保存".into()
        }
        Action::PlaySmart(rule) => {
            let songs = state.db.smart_songs(&rule, crate::core::models::now_ms())?;
            anyhow::ensure!(!songs.is_empty(), "当前没有符合规则的歌曲");
            state.player.play_list("smart", songs.into(), 0);
            "开始播放智能歌单".into()
        }
        Action::SaveSmart(rule) => {
            let songs = state.db.smart_songs(&rule, crate::core::models::now_ms())?;
            let (_, count, _) = state.db.create_playlist_snapshot(&rule.name, &songs)?;
            format!("已保存 {count} 首到普通歌单")
        }
    };
    Ok(CommandOutcome::Done(message))
}
