use crate::app::{App, InputMode, Popup, Tab, SEARCH_SOURCES};
use crate::widgets::{self, SpectrumWidget, StarfieldWidget, VinylWidget};
use lx_music_core::{
    core::models::{
        format_interval, DownloadStatus, LyricLine, MusicInfo, OnlineSongList, LIST_LOVE,
    },
    source::lyric::parse_lrc,
};
use ratatui::{
    backend::Backend,
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Cell, Clear, List, ListItem, ListState, Paragraph, Row, Table, TableState},
    Frame,
};

pub fn draw<B: Backend>(frame: &mut Frame<B>, app: &App) {
    let area = frame.size();
    let th = app.theme();
    frame.render_widget(
        ratatui::widgets::Block::default().style(Style::default().bg(th.canvas).fg(th.text)),
        area,
    );

    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(8),
            Constraint::Length(4),
        ])
        .split(area);

    draw_header(frame, app, root[0]);
    draw_main(frame, app, root[1]);
    draw_playbar(frame, app, root[2]);
    draw_toast_pill(frame, app, area);
    draw_popup(frame, app, area);
}

fn draw_header<B: Backend>(frame: &mut Frame<B>, app: &App, area: Rect) {
    let th = app.theme();
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1)])
        .split(area);

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(30), Constraint::Length(28)])
        .split(rows[0]);

    let mut left_spans = vec![
        Span::styled(
            " ♪ LX MUSIC ",
            Style::default()
                .bg(th.accent)
                .fg(th.on_accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
    ];
    left_spans.extend(widgets::mini_eq_spans(
        &app.spectrum,
        app.state.player.is_playing(),
        app.fx.fx_enabled,
        th,
    ));
    left_spans.push(Span::raw("  "));

    for tab in Tab::ALL {
        let active = tab == app.tab;
        if active {
            left_spans.push(Span::styled(
                format!(" {} ", tab.label()),
                Style::default()
                    .bg(th.accent_soft)
                    .fg(th.accent_ink)
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            left_spans.push(Span::styled(
                format!(" {} ", tab.label()),
                Style::default().fg(th.muted),
            ));
        }
        left_spans.push(Span::raw(" "));
    }
    frame.render_widget(Paragraph::new(Line::from(left_spans)), cols[0]);

    let right_line = Line::from(vec![
        Span::styled("[C]", Style::default().fg(th.accent_ink)),
        Span::styled("主题 ", Style::default().fg(th.subtle)),
        Span::styled("[L]", Style::default().fg(th.accent_ink)),
        Span::styled("待播 ", Style::default().fg(th.subtle)),
        Span::styled("[?]", Style::default().fg(th.accent_ink)),
        Span::styled("帮助 ", Style::default().fg(th.subtle)),
        Span::styled("[q]", Style::default().fg(th.danger)),
        Span::styled("退出", Style::default().fg(th.subtle)),
    ]);
    frame.render_widget(
        Paragraph::new(right_line).alignment(Alignment::Right),
        cols[1],
    );

    let divider = "─".repeat(rows[1].width as usize);
    frame.render_widget(
        Paragraph::new(Span::styled(divider, Style::default().fg(th.border))),
        rows[1],
    );
}

fn draw_main<B: Backend>(frame: &mut Frame<B>, app: &App, area: Rect) {
    match app.tab {
        Tab::Search => draw_search(frame, app, area),
        Tab::Playlists => draw_playlists(frame, app, area),
        Tab::Leaderboard => draw_leaderboard(frame, app, area),
        Tab::SongList => draw_songlists(frame, app, area),
        Tab::Downloads => draw_downloads(frame, app, area),
        Tab::Lyrics => draw_lyrics(frame, app, area),
        Tab::Settings => draw_settings(frame, app, area),
    }
}

fn draw_search<B: Backend>(frame: &mut Frame<B>, app: &App, area: Rect) {
    let th = app.theme();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(4), Constraint::Min(5)])
        .split(area);

    let search_focused = app.input_mode == InputMode::SearchQuery;
    let kind_label = if app.search_is_songlist { "歌单" } else { "单曲" };
    let prompt_title = format!(
        "搜索 · / 输入 · Tab 换源 · t 切换[{kind_label}] · [/] 翻页 (第 {} 页 / 共 {} 条)",
        app.search_page, app.search_total
    );
    let block = th.panel_block(prompt_title, search_focused);
    let inner = block.inner(chunks[0]);
    frame.render_widget(block, chunks[0]);

    let bar_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1)])
        .split(inner);

    let mut pill_spans = vec![Span::styled(" 音源: ", Style::default().fg(th.subtle))];
    for (idx, src) in SEARCH_SOURCES.iter().enumerate() {
        let label = match src {
            Some(s) => s.short(),
            None => "聚合",
        };
        if idx == app.search_source_idx {
            pill_spans.push(Span::styled(
                format!(" {label} "),
                Style::default()
                    .bg(th.accent)
                    .fg(th.on_accent)
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            pill_spans.push(Span::styled(
                format!(" {label} "),
                Style::default().fg(th.muted),
            ));
        }
        pill_spans.push(Span::raw(" "));
    }
    pill_spans.push(Span::raw("  "));
    pill_spans.push(Span::styled(
        format!(" {kind_label} "),
        Style::default()
            .bg(th.accent_soft)
            .fg(th.accent_ink)
            .add_modifier(Modifier::BOLD),
    ));
    frame.render_widget(Paragraph::new(Line::from(pill_spans)), bar_rows[0]);

    let status_icon = if app.search_loading {
        format!(" {} ", widgets::spinner_frame(app.tick))
    } else {
        " 🔍 ".to_string()
    };
    let query_text = if app.input_buf.is_empty() && !search_focused {
        "按 / 输入关键词开始搜索...".to_string()
    } else if search_focused {
        format!("{}▏", app.input_buf)
    } else {
        app.input_buf.clone()
    };
    let query_style = if app.input_buf.is_empty() && !search_focused {
        Style::default().fg(th.subtle)
    } else {
        Style::default().fg(th.text)
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(status_icon, Style::default().fg(th.accent_ink)),
            Span::styled(query_text, query_style),
        ])),
        bar_rows[1],
    );

    if app.search_is_songlist {
        draw_online_songlist_list(
            frame,
            app,
            "搜索歌单 (Enter 打开详情)",
            &app.search_songlists,
            app.search_selected,
            !search_focused,
            chunks[1],
        );
    } else if app.search_results.is_empty() {
        draw_search_empty_or_history(frame, app, chunks[1], !search_focused);
    } else {
        draw_song_table(
            frame,
            app,
            chunks[1],
            "搜索结果 (Enter 播放 · f 收藏 · a 加歌单 · l 稍后播 · d 下载)",
            &app.search_results,
            app.search_selected,
            !search_focused,
        );
    }
}

fn draw_search_empty_or_history<B: Backend>(
    frame: &mut Frame<B>,
    app: &App,
    area: Rect,
    focused: bool,
) {
    let th = app.theme();
    let block = th.panel_block("搜索历史 (j/k 选择 · Enter 重搜 · c 清空)", focused);
    if app.search_history.is_empty() {
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let hint = vec![
            Line::from(""),
            Line::from(Span::styled(
                "♪ 按 / 输入歌曲、歌手或专辑名开始探索",
                Style::default()
                    .fg(th.accent_ink)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(Span::styled(
                "Enter 播放  |  f 收藏  |  a 加歌单  |  l 稍后播  |  d 下载",
                Style::default().fg(th.subtle),
            )),
        ];
        frame.render_widget(Paragraph::new(hint).alignment(Alignment::Center), inner);
        return;
    }

    let items: Vec<ListItem> = app
        .search_history
        .iter()
        .enumerate()
        .map(|(i, kw)| {
            ListItem::new(Line::from(vec![
                Span::styled(format!(" {:>2}. ", i + 1), Style::default().fg(th.subtle)),
                Span::styled(kw, Style::default().fg(th.text)),
            ]))
        })
        .collect();
    let list = List::new(items)
        .block(block)
        .highlight_style(th.selected_row_style(focused))
        .highlight_symbol("▸ ");
    let mut state = ListState::default().with_selected(Some(app.search_history_idx));
    frame.render_stateful_widget(list, area, &mut state);
}

fn draw_playlists<B: Backend>(frame: &mut Frame<B>, app: &App, area: Rect) {
    let th = app.theme();
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(26), Constraint::Percentage(74)])
        .split(area);

    let left_block = th.panel_block("我的歌单 (c新建 r重命名 x删除)", !app.playlist_focus_right);
    let items: Vec<ListItem> = app
        .playlists
        .iter()
        .map(|(pl, count)| {
            ListItem::new(Line::from(vec![
                Span::styled(
                    widgets::truncate_chars(&pl.name, 16),
                    Style::default().fg(th.text),
                ),
                Span::styled(format!(" ({count})"), Style::default().fg(th.subtle)),
            ]))
        })
        .collect();
    let list = List::new(items)
        .block(left_block)
        .highlight_style(th.selected_row_style(!app.playlist_focus_right))
        .highlight_symbol("▸ ");
    let mut state = ListState::default().with_selected(Some(app.playlist_idx));
    frame.render_stateful_widget(list, cols[0], &mut state);

    let title = app
        .playlists
        .get(app.playlist_idx)
        .map(|(p, c)| format!("{} ({c} 首 · Tab 切栏 · Enter 播放 · x 移除)", p.name))
        .unwrap_or_else(|| "歌曲列表".into());
    draw_song_table(
        frame,
        app,
        cols[1],
        &title,
        &app.playlist_songs,
        app.playlist_song_idx,
        app.playlist_focus_right,
    );
}

fn draw_leaderboard<B: Backend>(frame: &mut Frame<B>, app: &App, area: Rect) {
    let th = app.theme();
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(26), Constraint::Percentage(74)])
        .split(area);

    let left_title = if app.board_loading {
        format!("{} 排行榜 (Tab 换源)", widgets::spinner_frame(app.tick))
    } else {
        "排行榜 (Tab 换源)".to_string()
    };
    let items: Vec<ListItem> = app
        .boards
        .iter()
        .map(|b| ListItem::new(widgets::truncate_chars(&b.name, 20)))
        .collect();
    let list = List::new(items)
        .block(th.panel_block(left_title, !app.board_focus_right))
        .highlight_style(th.selected_row_style(!app.board_focus_right))
        .highlight_symbol("▸ ");
    let mut state = ListState::default().with_selected(Some(app.board_idx));
    frame.render_stateful_widget(list, cols[0], &mut state);

    let right_title = app
        .boards
        .get(app.board_idx)
        .map(|b| format!("{} · {} (h 切栏 · Enter 播放)", b.source.short(), b.name))
        .unwrap_or_else(|| "榜单歌曲".into());
    draw_song_table(
        frame,
        app,
        cols[1],
        &right_title,
        &app.board_songs,
        app.board_song_idx,
        app.board_focus_right,
    );
}

fn draw_songlists<B: Backend>(frame: &mut Frame<B>, app: &App, area: Rect) {
    if let Some(active) = &app.active_songlist {
        let title = if app.songlist_loading {
            format!(
                "{} {} (Esc/Backspace 返回)",
                widgets::spinner_frame(app.tick),
                active.name
            )
        } else {
            format!("{} (Esc/Backspace 返回)", active.name)
        };
        draw_song_table(
            frame,
            app,
            area,
            &title,
            &app.songlist_detail_songs,
            app.songlist_detail_idx,
            true,
        );
        return;
    }

    let title = if app.songlist_loading {
        format!(
            "{} 歌单广场 (Tab 换源 · Enter 打开)",
            widgets::spinner_frame(app.tick)
        )
    } else {
        "歌单广场 (Tab 换源 · Enter 打开)".to_string()
    };
    draw_online_songlist_list(frame, app, &title, &app.songlists, app.songlist_idx, true, area);
}

fn draw_online_songlist_list<B: Backend>(
    frame: &mut Frame<B>,
    app: &App,
    title: &str,
    lists: &[OnlineSongList],
    selected: usize,
    focused: bool,
    area: Rect,
) {
    let th = app.theme();
    let items: Vec<ListItem> = lists
        .iter()
        .map(|sl| {
            ListItem::new(Line::from(vec![
                Span::styled(
                    format!(" {} ", sl.source.short()),
                    Style::default()
                        .bg(th.raised)
                        .fg(th.source_color(sl.source)),
                ),
                Span::raw(" "),
                Span::styled(
                    widgets::truncate_chars(&sl.name, 38),
                    Style::default()
                        .fg(th.text)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("  by {} · ▶ {}", sl.author, sl.play_count),
                    Style::default().fg(th.subtle),
                ),
            ]))
        })
        .collect();
    let list = List::new(items)
        .block(th.panel_block(title, focused))
        .highlight_style(th.selected_row_style(focused))
        .highlight_symbol("▸ ");
    let mut state = ListState::default().with_selected(Some(selected));
    frame.render_stateful_widget(list, area, &mut state);
}

fn draw_downloads<B: Backend>(frame: &mut Frame<B>, app: &App, area: Rect) {
    let th = app.theme();
    let block = th.panel_block("下载管理 (p 暂停/继续 · x 移除)", true);
    if app.downloads.is_empty() {
        let inner = block.inner(area);
        frame.render_widget(block, area);
        frame.render_widget(
            Paragraph::new("\n\n⬇ 暂无下载任务，在歌曲列表按 d 可加入下载队列")
                .alignment(Alignment::Center)
                .style(Style::default().fg(th.subtle)),
            inner,
        );
        return;
    }

    let rows: Vec<Row> = app
        .downloads
        .iter()
        .enumerate()
        .map(|(i, task)| {
            let pct = if task.total > 0 {
                (task.downloaded * 100 / task.total).min(100)
            } else if task.status == DownloadStatus::Completed {
                100
            } else {
                0
            };
            let status_color = match task.status {
                DownloadStatus::Completed => th.accent_ink,
                DownloadStatus::Run => th.accent,
                DownloadStatus::Error => th.danger,
                DownloadStatus::Pause => th.warn,
                DownloadStatus::Waiting => th.muted,
            };
            let row_bg = if i % 2 == 1 { th.row_alt } else { th.surface };
            Row::new(vec![
                format!("{:>2}", i + 1),
                widgets::truncate_chars(&task.music.name, 26),
                widgets::truncate_chars(&task.music.singer, 18),
                task.quality.as_str().to_string(),
                format!("{pct:>3}%"),
                task.status_text.clone(),
            ])
            .style(Style::default().bg(row_bg).fg(status_color))
        })
        .collect();

    let table = Table::new(rows)
        .widths(&[
            Constraint::Length(4),
            Constraint::Percentage(32),
            Constraint::Percentage(22),
            Constraint::Length(8),
            Constraint::Length(7),
            Constraint::Min(14),
        ])
        .header(
            Row::new(vec!["#", "歌曲", "歌手", "音质", "进度", "状态"])
                .style(Style::default().fg(th.accent_ink).add_modifier(Modifier::BOLD)),
        )
        .block(block)
        .highlight_style(th.selected_row_style(true))
        .highlight_symbol("▸ ");

    let mut state = TableState::default().with_selected(Some(app.download_idx));
    frame.render_stateful_widget(table, area, &mut state);
}

fn draw_lyrics<B: Backend>(frame: &mut Frame<B>, app: &App, area: Rect) {
    let th = app.theme();
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(38), Constraint::Percentage(62)])
        .split(area);

    let left_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(13), Constraint::Min(6)])
        .split(cols[0]);

    let card_block = th.panel_block("正在播放", false);
    let card_inner = card_block.inner(left_rows[0]);
    frame.render_widget(card_block, left_rows[0]);
    let current = app.state.player.current();
    let quality = app.state.settings.read().play_quality.as_str().to_uppercase();
    let (title, artist, album, badge) = match &current {
        Some(m) => (
            m.name.as_str(),
            m.singer.as_str(),
            m.album.as_str(),
            format!("{} · {}", m.source.short(), quality),
        ),
        None => ("暂无播放", "选择一首歌曲开始聆听", "", String::new()),
    };
    frame.render_widget(
        VinylWidget {
            tick: app.tick,
            playing: app.state.player.is_playing(),
            fx_enabled: app.fx.fx_enabled,
            beat_flash: app.fx.beat_flash,
            title,
            artist,
            album,
            badge: &badge,
            theme: th,
        },
        card_inner,
    );

    let spec_title = format!(
        "音频频谱 · v {} · e 特效{}",
        app.fx.viz_mode.label(),
        if app.fx.fx_enabled { "开" } else { "关" }
    );
    let spec_block = th.panel_block(spec_title, false);
    let spec_inner = spec_block.inner(left_rows[1]);
    frame.render_widget(spec_block, left_rows[1]);
    frame.render_widget(
        SpectrumWidget {
            bands: &app.spectrum,
            peaks: &app.spectrum_peaks,
            playing: app.state.player.is_playing(),
            mode: app.fx.viz_mode,
            tick: app.tick,
            fx_enabled: app.fx.fx_enabled,
            theme: th,
        },
        spec_inner,
    );

    let offset = app.state.player.lyric_offset_ms();
    let trans_label = if app.show_translation { "开" } else { "关" };
    let lyric_block = th.panel_block(
        format!("同步歌词 (微调 {offset:+} ms · [ ] 微调 · 0 归零 · T 翻译:{trans_label})"),
        true,
    );
    let lyric_inner = lyric_block.inner(cols[1]);
    frame.render_widget(lyric_block, cols[1]);

    let lines = app.state.player.lyric_lines(false);
    if lines.is_empty() {
        frame.render_widget(
            Paragraph::new("\n\n♪ 暂无歌词 ♪")
                .alignment(Alignment::Center)
                .style(Style::default().fg(th.subtle)),
            lyric_inner,
        );
        frame.render_widget(
            StarfieldWidget {
                fx: &app.fx,
                playing: app.state.player.is_playing(),
                theme: th,
            },
            lyric_inner,
        );
        return;
    }

    let lyric_info = app.state.player.lyric();
    let tlines: Vec<LyricLine> = if app.show_translation {
        lyric_info
            .tlyric
            .as_deref()
            .map(parse_lrc)
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let pos_ms = app.state.player.position_ms();
    let active_idx = lines
        .iter()
        .rposition(|l| l.time_ms <= pos_ms)
        .unwrap_or(0);

    let visible_rows = lyric_inner.height as usize;
    let half = visible_rows / 2;
    let start = active_idx.saturating_sub(half);
    let end = (start + visible_rows).min(lines.len());

    let mut rendered = Vec::with_capacity(end.saturating_sub(start) + 2);
    for (idx, line) in lines.iter().enumerate().take(end).skip(start) {
        if idx == active_idx {
            rendered.push(Line::from(vec![
                Span::styled("▶ ", Style::default().fg(th.accent)),
                Span::styled(
                    &line.text,
                    Style::default()
                        .fg(th.accent_ink)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" ◀", Style::default().fg(th.accent)),
            ]));
            if let Some(trans) = find_translation(&tlines, line.time_ms, offset) {
                if !trans.is_empty() {
                    rendered.push(Line::from(Span::styled(
                        trans,
                        Style::default().fg(th.accent),
                    )));
                }
            }
        } else {
            let dist = idx.abs_diff(active_idx);
            let color = if dist <= 2 { th.muted } else { th.subtle };
            rendered.push(Line::from(Span::styled(
                &line.text,
                Style::default().fg(color),
            )));
        }
    }

    frame.render_widget(
        Paragraph::new(rendered).alignment(Alignment::Center),
        lyric_inner,
    );
    frame.render_widget(
        StarfieldWidget {
            fx: &app.fx,
            playing: app.state.player.is_playing(),
            theme: th,
        },
        lyric_inner,
    );
}

fn find_translation(tlines: &[LyricLine], time_ms: u64, offset_ms: i64) -> Option<&str> {
    if tlines.is_empty() {
        return None;
    }
    let raw_target = (i128::from(time_ms) - i128::from(offset_ms)).max(0) as u64;
    tlines
        .iter()
        .min_by_key(|l| l.time_ms.abs_diff(raw_target))
        .filter(|l| l.time_ms.abs_diff(raw_target) <= 500)
        .map(|l| l.text.as_str())
}

fn toggle_span(on: bool, th: &crate::theme::TuiTheme) -> Span<'static> {
    if on {
        Span::styled(
            " ● 开启 ",
            Style::default()
                .bg(th.accent)
                .fg(th.on_accent)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(
            " ○ 关闭 ",
            Style::default().bg(th.raised).fg(th.subtle),
        )
    }
}

fn draw_settings<B: Backend>(frame: &mut Frame<B>, app: &App, area: Rect) {
    let th = app.theme();
    let s = app.state.settings.read().clone();
    let mode = app.state.player.mode();
    let active_api = app.state.sources.active_api_id();

    let mut items = vec![
        ListItem::new(Line::from(vec![
            Span::styled("  主题配色     ", Style::default().fg(th.muted)),
            Span::styled(
                format!("◀ {} ▶", th.name),
                Style::default()
                    .fg(th.accent_ink)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  (同步桌面端主题，快捷键 C)", Style::default().fg(th.subtle)),
        ])),
        ListItem::new(Line::from(vec![
            Span::styled("  界面特效     ", Style::default().fg(th.muted)),
            toggle_span(app.fx.fx_enabled, th),
            Span::styled("  (频谱/粒子/动画，快捷键 e)", Style::default().fg(th.subtle)),
        ])),
        ListItem::new(Line::from(vec![
            Span::styled("  频谱模式     ", Style::default().fg(th.muted)),
            Span::styled(
                format!("◀ {} ▶", app.fx.viz_mode.label()),
                Style::default()
                    .fg(th.accent_ink)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  (快捷键 v)", Style::default().fg(th.subtle)),
        ])),
        ListItem::new(Line::from(vec![
            Span::styled("  默认音质     ", Style::default().fg(th.muted)),
            Span::styled(
                format!("◀ {} ▶", s.play_quality.as_str().to_uppercase()),
                Style::default()
                    .fg(th.accent_ink)
                    .add_modifier(Modifier::BOLD),
            ),
        ])),
        ListItem::new(Line::from(vec![
            Span::styled("  播放模式     ", Style::default().fg(th.muted)),
            Span::styled(
                format!("◀ {} ▶", mode.label()),
                Style::default().fg(th.accent),
            ),
        ])),
        ListItem::new(Line::from(vec![
            Span::styled("  记住播放进度 ", Style::default().fg(th.muted)),
            toggle_span(s.is_save_play_time, th),
        ])),
        ListItem::new(Line::from(vec![
            Span::styled("  启动自动播放 ", Style::default().fg(th.muted)),
            toggle_span(s.startup_auto_play, th),
        ])),
        ListItem::new(Line::from(vec![
            Span::styled("  显示翻译歌词 ", Style::default().fg(th.muted)),
            toggle_span(app.show_translation, th),
            Span::styled("  (快捷键 T)", Style::default().fg(th.subtle)),
        ])),
        ListItem::new(Line::from(vec![
            Span::styled("  下载功能     ", Style::default().fg(th.muted)),
            toggle_span(s.download_enable, th),
            Span::styled(
                format!("  目录: {}", s.download_save_path),
                Style::default().fg(th.subtle),
            ),
        ])),
        ListItem::new(Line::from(vec![
            Span::styled("  开放 API     ", Style::default().fg(th.muted)),
            toggle_span(s.open_api_enable, th),
            Span::styled(
                format!(
                    "  {}:{}  令牌: {}",
                    if s.open_api_bind_lan {
                        "0.0.0.0"
                    } else {
                        "127.0.0.1"
                    },
                    s.open_api_port,
                    if s.open_api_token.is_empty() {
                        "未生成"
                    } else {
                        &s.open_api_token
                    }
                ),
                Style::default().fg(th.subtle),
            ),
        ])),
    ];

    for api in &app.user_apis {
        let is_active = api.id == active_api;
        items.push(ListItem::new(Line::from(vec![
            Span::styled(
                if is_active { "★ " } else { "  " },
                Style::default().fg(th.accent_ink),
            ),
            Span::styled(
                format!("[{}] ", api.kind_label()),
                Style::default().fg(th.accent),
            ),
            Span::styled(
                format!("{} v{}", api.name, api.version),
                Style::default().fg(if is_active { th.accent_ink } else { th.text }),
            ),
        ])));
    }

    let list = List::new(items)
        .block(th.panel_block("设置与自定义音源 (↑/↓ 选择 · Enter / ← → 开关与切换)", true))
        .highlight_style(th.selected_row_style(true))
        .highlight_symbol("▸ ");
    let mut state = ListState::default().with_selected(Some(app.settings_idx));
    frame.render_stateful_widget(list, area, &mut state);
}

fn draw_song_table<B: Backend>(
    frame: &mut Frame<B>,
    app: &App,
    area: Rect,
    title: &str,
    songs: &[MusicInfo],
    selected: usize,
    focused: bool,
) {
    let th = app.theme();
    let block = th.panel_block(title, focused);
    if songs.is_empty() {
        let inner = block.inner(area);
        frame.render_widget(block, area);
        frame.render_widget(
            Paragraph::new("\n\n♪ 当前列表为空 ♪")
                .alignment(Alignment::Center)
                .style(Style::default().fg(th.subtle)),
            inner,
        );
        return;
    }

    let playing_id = app.state.player.current().map(|m| m.id.clone());
    let rows: Vec<Row> = songs
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let is_playing = playing_id.as_deref() == Some(m.id.as_str());
            let fav = app.state.db.has_in_list(LIST_LOVE, &m.id);
            let row_bg = if i % 2 == 1 { th.row_alt } else { th.surface };
            let title_style = if is_playing {
                Style::default()
                    .fg(th.accent_ink)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(th.text)
            };
            let idx_cell = if is_playing {
                Cell::from("▶").style(
                    Style::default()
                        .fg(th.accent_ink)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                Cell::from(format!("{:>2}", i + 1)).style(Style::default().fg(th.subtle))
            };
            let fav_cell = if fav {
                Cell::from("♥").style(Style::default().fg(th.heart))
            } else {
                Cell::from(" ")
            };

            Row::new(vec![
                idx_cell,
                fav_cell,
                Cell::from(widgets::truncate_chars(&m.name, 28)).style(title_style),
                Cell::from(widgets::truncate_chars(&m.singer, 20))
                    .style(Style::default().fg(th.muted)),
                Cell::from(widgets::truncate_chars(&m.album, 18))
                    .style(Style::default().fg(th.subtle)),
                Cell::from(m.source.short()).style(Style::default().fg(th.source_color(m.source))),
                Cell::from(m.interval_or()).style(Style::default().fg(th.subtle)),
            ])
            .style(Style::default().bg(row_bg))
        })
        .collect();

    let table = Table::new(rows)
        .widths(&[
            Constraint::Length(3),
            Constraint::Length(2),
            Constraint::Percentage(34),
            Constraint::Percentage(24),
            Constraint::Percentage(22),
            Constraint::Length(6),
            Constraint::Length(7),
        ])
        .header(
            Row::new(vec!["#", " ", "歌曲", "歌手", "专辑", "来源", "时长"])
                .style(Style::default().fg(th.accent_ink).add_modifier(Modifier::BOLD)),
        )
        .block(block)
        .highlight_style(th.selected_row_style(focused))
        .highlight_symbol("▸ ");

    let mut state = TableState::default().with_selected(Some(selected));
    frame.render_stateful_widget(table, area, &mut state);
}

fn draw_playbar<B: Backend>(frame: &mut Frame<B>, app: &App, area: Rect) {
    let th = app.theme();
    let block = th.panel_block("播放控制", false);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1)])
        .split(inner);

    let cur = app.state.player.current();
    let playing = app.state.player.is_playing();
    let pos_ms = app.state.player.position_ms();
    let dur_ms = app.state.player.duration_ms();
    let ratio = if dur_ms > 0 {
        pos_ms as f64 / dur_ms as f64
    } else {
        0.0
    };
    let vol = (app.state.player.volume() * 100.0).round() as u32;
    let mute_tag = if app.state.player.is_muted() { "🔇" } else { "🔊" };
    let mode_label = app.state.player.mode().label();
    let quality_badge = app.state.settings.read().play_quality.as_str().to_uppercase();

    let info_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(20), Constraint::Length(44)])
        .split(rows[0]);

    let track_label = match &cur {
        Some(m) => {
            let max_w = info_cols[0].width.saturating_sub(4) as usize;
            let combined = format!("{} - {}", m.name, m.singer);
            format!(
                "{} {}",
                if playing { "▶" } else { "⏸" },
                widgets::marquee_text(&combined, max_w, app.tick, playing && app.fx.fx_enabled)
            )
        }
        None => "⏹ 未播放 — 在歌单或搜索中按 Enter 播放".to_string(),
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            track_label,
            Style::default()
                .fg(th.accent_ink)
                .add_modifier(Modifier::BOLD),
        )),
        info_cols[0],
    );

    let source_badge = cur.as_ref().map(|m| m.source.short()).unwrap_or("无");
    let mut right_spans = vec![
        Span::styled(
            format!(" {source_badge} · {quality_badge} "),
            Style::default()
                .bg(th.accent_soft)
                .fg(th.accent_ink)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(format!("[{mode_label}]"), Style::default().fg(th.muted)),
        Span::raw(" "),
        Span::styled(
            format!("{mute_tag} {vol:>3}%"),
            Style::default().fg(th.muted),
        ),
        Span::raw(" "),
    ];
    right_spans.extend(widgets::mini_eq_spans(
        &app.spectrum,
        playing,
        app.fx.fx_enabled,
        th,
    ));
    frame.render_widget(
        Paragraph::new(Line::from(right_spans)).alignment(Alignment::Right),
        info_cols[1],
    );

    let prog_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(7),
            Constraint::Min(10),
            Constraint::Length(7),
        ])
        .split(rows[1]);

    frame.render_widget(
        Paragraph::new(Span::styled(
            format!("{} ", format_interval(pos_ms)),
            Style::default().fg(th.accent_ink),
        )),
        prog_cols[0],
    );
    let bar = widgets::progress_line(
        prog_cols[1].width as usize,
        ratio,
        playing,
        app.tick,
        app.fx.fx_enabled,
        th,
    );
    frame.render_widget(Paragraph::new(bar), prog_cols[1]);
    frame.render_widget(
        Paragraph::new(Span::styled(
            format!(" {}", format_interval(dur_ms)),
            Style::default().fg(th.subtle),
        ))
        .alignment(Alignment::Right),
        prog_cols[2],
    );
}

fn draw_toast_pill<B: Backend>(frame: &mut Frame<B>, app: &App, area: Rect) {
    let th = app.theme();
    let Some((toast, _)) = &app.toast else {
        return;
    };
    let text = format!(" ✦ {toast} ");
    let width = (text.chars().count() as u16 + 4)
        .min(area.width.saturating_sub(4))
        .max(18);
    let x = area.x + area.width.saturating_sub(width + 2);
    let y = area.y + 2;
    if y + 3 > area.y + area.height {
        return;
    }
    let pill = Rect::new(x, y, width, 3);
    frame.render_widget(Clear, pill);
    let block = ratatui::widgets::Block::default()
        .borders(ratatui::widgets::Borders::ALL)
        .border_type(ratatui::widgets::BorderType::Rounded)
        .border_style(Style::default().fg(th.accent))
        .style(Style::default().bg(th.raised).fg(th.text));
    let inner = block.inner(pill);
    frame.render_widget(block, pill);
    frame.render_widget(
        Paragraph::new(Span::styled(text, Style::default().fg(th.accent_ink))),
        inner,
    );
}

fn draw_popup<B: Backend>(frame: &mut Frame<B>, app: &App, area: Rect) {
    let th = app.theme();
    if app.input_mode == InputMode::CreatePlaylist || app.input_mode == InputMode::RenamePlaylist {
        let title = if app.input_mode == InputMode::CreatePlaylist {
            "新建歌单"
        } else {
            "重命名歌单"
        };
        let popup_area = centered_rect(50, 22, area);
        frame.render_widget(Clear, popup_area);
        let block = th.modal_block(title);
        let inner = block.inner(popup_area);
        frame.render_widget(block, popup_area);
        frame.render_widget(
            Paragraph::new(vec![
                Line::from("请输入歌单名称 (Enter 确认 / Esc 取消):"),
                Line::from(""),
                Line::from(Span::styled(
                    format!("{}▏", app.input_buf),
                    Style::default()
                        .fg(th.accent_ink)
                        .add_modifier(Modifier::BOLD),
                )),
            ]),
            inner,
        );
        return;
    }

    match &app.popup {
        Popup::None => {}
        Popup::Help => {
            let popup_area = centered_rect(64, 74, area);
            frame.render_widget(Clear, popup_area);
            let block = th.modal_block("LX Music TUI 快捷键");
            let inner = block.inner(popup_area);
            frame.render_widget(block, popup_area);
            let lines = vec![
                Line::from(Span::styled(
                    "全局控制",
                    Style::default()
                        .fg(th.accent_ink)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from("  1 - 7          切换页面 (搜索/歌单/榜单/广场/下载/歌词/设置)"),
                Line::from("  Space          播放 / 暂停"),
                Line::from("  > / < (N / P)  下一首 / 上一首"),
                Line::from("  ← / →          快退 / 快进 5 秒"),
                Line::from("  + / -          音量增减"),
                Line::from("  m / M          切换播放模式 / 静音"),
                Line::from("  C              切换主题配色 (同步桌面端 7 套主题)"),
                Line::from("  L              打开稍后播放队列"),
                Line::from("  v / e          切换频谱模式 / 开关界面特效 (--no-fx)"),
                Line::from("  /              快速搜索"),
                Line::from("  q / Ctrl+C     退出程序"),
                Line::from(""),
                Line::from(Span::styled(
                    "列表与歌词操作",
                    Style::default()
                        .fg(th.accent)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from("  j / k / ↑ / ↓  上下移动"),
                Line::from("  Tab / h        切换分栏或音源"),
                Line::from("  t              搜索页切换 单曲 / 歌单"),
                Line::from("  Enter          播放歌曲 / 进入歌单"),
                Line::from("  f / a / l / d  收藏 / 加歌单 / 稍后播 / 下载"),
                Line::from("  [ / ] / 0 / T  歌词提前/延后 100ms / 归零 / 翻译开关"),
            ];
            frame.render_widget(Paragraph::new(lines), inner);
        }
        Popup::AddToPlaylist { music, selected } => {
            let popup_area = centered_rect(50, 55, area);
            frame.render_widget(Clear, popup_area);
            let block = th.modal_block(format!("添加到歌单: {}", music.name));
            let items: Vec<ListItem> = app
                .playlists
                .iter()
                .map(|(p, c)| ListItem::new(format!("{} ({c})", p.name)))
                .collect();
            let list = List::new(items)
                .block(block)
                .highlight_style(th.selected_row_style(true))
                .highlight_symbol("▸ ");
            let mut state = ListState::default().with_selected(Some(*selected));
            frame.render_stateful_widget(list, popup_area, &mut state);
        }
        Popup::LaterQueue { selected } => {
            let popup_area = centered_rect(60, 60, area);
            frame.render_widget(Clear, popup_area);
            let queue = app.state.player.later_queue();
            let block = th.modal_block(format!("稍后播放队列 ({} 首 · x移除 · C清空)", queue.len()));
            let items: Vec<ListItem> = queue
                .iter()
                .map(|m| ListItem::new(format!("{} - {}", m.name, m.singer)))
                .collect();
            let list = List::new(items)
                .block(block)
                .highlight_style(th.selected_row_style(true))
                .highlight_symbol("▸ ");
            let mut state = ListState::default().with_selected(Some(*selected));
            frame.render_stateful_widget(list, popup_area, &mut state);
        }
    }
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let vert = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(area);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vert[1])[1]
}
