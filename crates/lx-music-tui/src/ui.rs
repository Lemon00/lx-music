use crate::app::{App, InputMode, Popup, Tab, SEARCH_SOURCES};
use crate::widgets::{self, LyricEffectsWidget, SpectrumWidget, VinylWidget};
use lx_music_core::{
    core::models::{format_interval, DownloadStatus, LyricLine, MusicInfo, OnlineSongList},
    radio::models::RadioCategory,
    source::lyric::{current_line, line_word_progress, parse_lrc},
};
use ratatui::{
    backend::Backend,
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Cell, Clear, List, ListItem, ListState, Paragraph, Row, Table, TableState, Wrap},
    Frame,
};
use unicode_width::UnicodeWidthStr;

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
            Constraint::Min(6),
            Constraint::Length(4),
        ])
        .split(area);

    draw_header(frame, app, root[0]);
    draw_main(frame, app, root[1]);
    draw_playbar(frame, app, root[2]);
    draw_toast_pill(frame, app, area);
    draw_popup(frame, app, area);
    draw_tools(frame, app, area);
}

fn draw_tools<B: Backend>(frame: &mut Frame<B>, app: &App, area: Rect) {
    let th = app.theme();
    if let Some(view) = &app.tools {
        let rect = centered_rect(90, 90, area);
        frame.render_widget(Clear, rect);
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),
                Constraint::Min(1),
                Constraint::Length(3),
            ])
            .split(rect);
        let input = if view.folder_input {
            let prompt = lx_music_core::application::commands::folders::input_prompt(&view.request)
                .unwrap_or("新目录");
            format!("{prompt}: {}", view.input)
        } else {
            format!("Ctrl+K 命令 · {}", view.input)
        };
        frame.render_widget(
            Paragraph::new(input).block(
                th.modal_block("F2最近 · F3次数 · F4音源 · F5巡检 · F6新目录 · F7更新 · F8迁移"),
            ),
            chunks[0],
        );
        let items = view
            .page
            .rows
            .iter()
            .map(|row| ListItem::new(row.label.clone()))
            .collect::<Vec<_>>();
        let list = List::new(items)
            .block(th.modal_block(if view.loading {
                "正在加载…"
            } else {
                &view.page.title
            }))
            .highlight_style(th.selected_row_style(true))
            .highlight_symbol("▸ ");
        let mut selected = ListState::default().with_selected(Some(view.selected));
        frame.render_stateful_widget(list, chunks[1], &mut selected);
        frame.render_widget(
            Paragraph::new(format!(
                "{}\n↑↓ 选择 · Enter 执行 · PgUp/PgDn 翻页 · Esc 关闭/取消",
                view.message
            ))
            .wrap(Wrap { trim: false }),
            chunks[2],
        );
    } else if let Some(view) = &app.queue_view {
        let rect = centered_rect(88, 85, area);
        frame.render_widget(Clear, rect);
        let later = view.section == lx_music_core::player::queue::QueueSection::Later;
        let len = if later {
            view.snapshot.later.len()
        } else {
            view.snapshot.songs.len()
        };
        let title = if let Some(name) = &view.name {
            format!("保存为歌单: {name} · Enter 确认 · Esc 取消")
        } else {
            format!(
                "{} · Tab切换 · U/D调序 · n下一首 · x移除 · s保存 · r刷新",
                if view.section == lx_music_core::player::queue::QueueSection::Later {
                    "稍后播放"
                } else {
                    "当前列表"
                }
            )
        };
        let height = usize::from(rect.height.saturating_sub(2));
        let start = view
            .selected
            .saturating_sub(height / 2)
            .min(len.saturating_sub(height));
        let items = (start..(start + height).min(len))
            .map(|i| {
                let song = if later {
                    &view.snapshot.later[i]
                } else {
                    &view.snapshot.songs[i]
                };
                ListItem::new(format!("{}. {}", i + 1, song.display_title()))
            })
            .collect::<Vec<_>>();
        let list = List::new(items)
            .block(th.modal_block(title))
            .highlight_style(th.selected_row_style(true))
            .highlight_symbol("▸ ");
        let mut selected = ListState::default().with_selected(Some(view.selected - start));
        frame.render_stateful_widget(list, rect, &mut selected);
    }
}

fn draw_header<B: Backend>(frame: &mut Frame<B>, app: &App, area: Rect) {
    let th = app.theme();
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1)])
        .split(area);

    let w = area.width;
    let right_w = if w >= 96 {
        28
    } else if w >= 76 {
        14
    } else {
        8
    };
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(12), Constraint::Length(right_w)])
        .split(rows[0]);

    let brand = if w >= 118 {
        " ♪ LX MUSIC "
    } else if w >= 96 {
        " ♪ LX "
    } else {
        " LX "
    };
    let mut left_spans = vec![
        Span::styled(
            brand,
            Style::default()
                .bg(th.accent)
                .fg(th.on_accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
    ];
    if w >= 96 {
        left_spans.extend(widgets::mini_eq_spans(
            &app.spectrum,
            app.state.player.is_playing(),
            app.fx.fx_enabled,
            th,
        ));
        left_spans.push(Span::raw(" "));
    }

    for (idx, tab) in Tab::ALL.iter().enumerate() {
        let active = *tab == app.tab;
        let label = if w >= 118 {
            format!(" {} ", tab.label())
        } else if w >= 76 || active {
            format!(" {} ", tab.label().replace(' ', ""))
        } else {
            format!(" {} ", idx + 1)
        };
        if active {
            left_spans.push(Span::styled(
                label,
                Style::default()
                    .bg(th.accent_soft)
                    .fg(th.accent_ink)
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            left_spans.push(Span::styled(label, Style::default().fg(th.muted)));
        }
        if w >= 118 {
            left_spans.push(Span::raw(" "));
        }
    }
    frame.render_widget(Paragraph::new(Line::from(left_spans)), cols[0]);

    let right_line = if w >= 96 {
        Line::from(vec![
            Span::styled("[C]", Style::default().fg(th.accent_ink)),
            Span::styled("主题 ", Style::default().fg(th.subtle)),
            Span::styled("[L]", Style::default().fg(th.accent_ink)),
            Span::styled("待播 ", Style::default().fg(th.subtle)),
            Span::styled("[?]", Style::default().fg(th.accent_ink)),
            Span::styled("帮助 ", Style::default().fg(th.subtle)),
            Span::styled("[q]", Style::default().fg(th.danger)),
            Span::styled("退出", Style::default().fg(th.subtle)),
        ])
    } else if w >= 76 {
        Line::from(vec![
            Span::styled("[?]", Style::default().fg(th.accent_ink)),
            Span::styled("帮助 ", Style::default().fg(th.subtle)),
            Span::styled("[q]", Style::default().fg(th.danger)),
            Span::styled("退出", Style::default().fg(th.subtle)),
        ])
    } else {
        Line::from(vec![
            Span::styled("[?]", Style::default().fg(th.accent_ink)),
            Span::raw(" "),
            Span::styled("[q]", Style::default().fg(th.danger)),
        ])
    };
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
    let online = app.tab == Tab::SongList
        || (app.tab == Tab::Search
            && SEARCH_SOURCES[app.search_source_idx]
                != Some(lx_music_core::core::models::Source::Local));
    let mut area = area;
    if let Some(hint) = app.playback_hint.filter(|_| online && area.height > 1) {
        frame.render_widget(
            Paragraph::new(format!("Ctrl+K → F4 音源 · {hint}")),
            Rect { height: 1, ..area },
        );
        area.y += 1;
        area.height -= 1;
    }
    match app.tab {
        Tab::Search => draw_search(frame, app, area),
        Tab::Playlists => draw_playlists(frame, app, area),
        Tab::Leaderboard => draw_leaderboard(frame, app, area),
        Tab::SongList => draw_songlists(frame, app, area),
        Tab::Downloads => draw_downloads(frame, app, area),
        Tab::Lyrics => draw_lyrics(frame, app, area),
        Tab::Settings => draw_settings(frame, app, area),
        Tab::Radio => draw_radio(frame, app, area),
    }
}

fn draw_radio<B: Backend>(frame: &mut Frame<B>, app: &App, area: Rect) {
    let th = app.theme();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(4), Constraint::Min(4)])
        .split(area);

    let cat = app.radio.category();
    let sp = app.state.radio.sync_progress();
    let title = if sp.active {
        format!("网络电台 · {}", sp.message)
    } else if app.radio.online {
        format!(
            "网络电台 [全球在线] · 第 {} 页 / 共 {} 台 · o 切换本地 · / 搜索",
            app.radio.page, app.radio.total
        )
    } else {
        "网络电台 · c 切换分类 · o 在线搜 · / 搜索 · s 全量同步 · S 国内同步 · a 添加 · f 收藏"
            .to_string()
    };
    let bar_block = th.panel_block(title, app.input_mode == InputMode::RadioSearch);
    let inner = bar_block.inner(chunks[0]);
    frame.render_widget(bar_block, chunks[0]);
    let bar_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1)])
        .split(inner);

    let mut cat_spans = vec![Span::styled(" 分类: ", Style::default().fg(th.subtle))];
    for (idx, c) in RadioCategory::ALL.iter().enumerate() {
        let lbl = format!(" {} ", c.short_label());
        if idx == app.radio.cat_idx && !app.radio.online {
            cat_spans.push(Span::styled(
                lbl,
                Style::default()
                    .bg(th.accent)
                    .fg(th.on_accent)
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            cat_spans.push(Span::styled(lbl, Style::default().fg(th.muted)));
        }
        cat_spans.push(Span::raw(" "));
    }
    cat_spans.push(Span::styled(
        if app.radio.online {
            " [全球在线] "
        } else {
            " [本地资料库] "
        },
        Style::default()
            .bg(th.accent_soft)
            .fg(th.accent_ink)
            .add_modifier(Modifier::BOLD),
    ));
    frame.render_widget(Paragraph::new(Line::from(cat_spans)), bar_rows[0]);

    let query_text = if app.input_mode == InputMode::RadioSearch {
        format!(" 搜索: {}▏", app.input_buf)
    } else if app.radio.query.is_empty() {
        if app.radio.online {
            " 按 / 全球搜索 (支持 tag: / country: 前缀)".to_string()
        } else {
            " 按 / 搜索当前分类或分组".to_string()
        }
    } else {
        format!(" 筛选: {}  (Esc 清除)", app.radio.query)
    };
    frame.render_widget(
        Paragraph::new(Span::styled(query_text, Style::default().fg(th.text))),
        bar_rows[1],
    );

    let has_rail = cat.has_groups() && !app.radio.online;
    let station_area = if has_rail {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(26), Constraint::Percentage(74)])
            .split(chunks[1]);
        let items: Vec<ListItem> = app
            .radio
            .groups
            .iter()
            .map(|g| ListItem::new(format!("{} ({})", g.name, g.count)))
            .collect();
        let list = List::new(items)
            .block(th.panel_block(
                if app.radio.focus_right {
                    cat.label()
                } else {
                    "分组 · Enter 确认"
                },
                !app.radio.focus_right,
            ))
            .highlight_style(th.selected_row_style(!app.radio.focus_right))
            .highlight_symbol("▸ ");
        let mut st = ListState::default()
            .with_selected(Some(app.radio.preview_group.unwrap_or(app.radio.group_idx)));
        frame.render_stateful_widget(list, cols[0], &mut st);
        cols[1]
    } else {
        chunks[1]
    };

    let active_uuid = app
        .state
        .player
        .current_radio()
        .map(|s| s.uuid.clone())
        .unwrap_or_default();
    let table_title = if app.radio.loading {
        "电台列表 (加载中…)".to_string()
    } else {
        format!(
            "电台列表 (第 {} 页 · {} 台)",
            app.radio.page, app.radio.total
        )
    };
    let block = th.panel_block(table_title, !has_rail || app.radio.focus_right);
    if app.radio.stations.is_empty() {
        let inner = block.inner(station_area);
        frame.render_widget(block, station_area);
        frame.render_widget(
            Paragraph::new(match cat {
                _ if app.radio.loading => "\n\n◉ 正在加载电台…",
                _ if app.radio.online && app.radio.query.trim().is_empty() => {
                    "\n\n◉ 按 / 输入关键词以搜索全球在线电台"
                }
                _ if app.radio.online => "\n\n◉ 没有找到匹配的在线电台，请尝试其他关键词",
                RadioCategory::Recommended => "\n\n◉ 暂无推荐电台 — 按 c 浏览其他分类",
                RadioCategory::Favorites => "\n\n◉ 暂无收藏 — 选择电台后按 f 收藏",
                RadioCategory::Recent => "\n\n◉ 暂无收听记录",
                _ => "\n\n◉ 暂无电台 — 按 s 同步资料库，或按 o 切换全球在线搜索",
            })
            .alignment(Alignment::Center)
            .style(Style::default().fg(th.subtle)),
            inner,
        );
        return;
    }

    let rows: Vec<Row> = app
        .radio
        .stations
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let playing = s.uuid == active_uuid;
            let fav = app.state.radio.is_favorite(&s.uuid);
            let row_bg = if i % 2 == 1 { th.row_alt } else { th.surface };
            let idx_cell = if playing {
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
                Cell::from(widgets::truncate_chars(&s.name, 28)).style(if playing {
                    Style::default()
                        .fg(th.accent_ink)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(th.text)
                }),
                Cell::from(widgets::truncate_chars(s.location_label(), 14))
                    .style(Style::default().fg(th.muted)),
                Cell::from(s.stream_badge()).style(Style::default().fg(th.accent)),
                Cell::from(widgets::truncate_chars(&s.tags, 22))
                    .style(Style::default().fg(th.subtle)),
            ])
            .style(Style::default().bg(row_bg))
        })
        .collect();
    let table = Table::new(rows)
        .widths(&[
            Constraint::Length(3),
            Constraint::Length(2),
            Constraint::Percentage(38),
            Constraint::Percentage(18),
            Constraint::Length(12),
            Constraint::Percentage(26),
        ])
        .header(
            Row::new(vec!["#", " ", "电台", "地区", "编码", "标签"]).style(
                Style::default()
                    .fg(th.accent_ink)
                    .add_modifier(Modifier::BOLD),
            ),
        )
        .block(block)
        .highlight_style(th.selected_row_style(!has_rail || app.radio.focus_right))
        .highlight_symbol("▸ ");
    let mut tstate = TableState::default().with_selected(Some(app.radio.station_idx));
    frame.render_stateful_widget(table, station_area, &mut tstate);
}

fn draw_search<B: Backend>(frame: &mut Frame<B>, app: &App, area: Rect) {
    let th = app.theme();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(4), Constraint::Min(4)])
        .split(area);

    let search_focused = app.input_mode == InputMode::SearchQuery;
    let kind_label = if app.search_is_songlist {
        "歌单"
    } else {
        "单曲"
    };
    let prompt_title = if area.width >= 76 {
        format!(
            "搜索 · / 输入 · Tab 换源 · t 切换[{kind_label}] · [/] 翻页 (第 {} 页 / 共 {} 条)",
            app.search_page, app.search_total
        )
    } else {
        format!(
            "搜索 [{kind_label}] 第{}页 ({})",
            app.search_page, app.search_total
        )
    };
    let block = th.panel_block(prompt_title, search_focused);
    let inner = block.inner(chunks[0]);
    frame.render_widget(block, chunks[0]);

    let bar_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1)])
        .split(inner);

    let mut pill_spans = if area.width >= 60 {
        vec![Span::styled(" 音源: ", Style::default().fg(th.subtle))]
    } else {
        vec![Span::raw(" ")]
    };
    for (idx, src) in SEARCH_SOURCES.iter().enumerate() {
        if area.width < 72 && idx != app.search_source_idx {
            continue;
        }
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
        if area.width >= 60 {
            pill_spans.push(Span::raw(" "));
        }
    }
    pill_spans.push(Span::raw(" "));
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
    let query_text = if search_focused {
        format!("{}▏", app.input_buf)
    } else if app.search_query.is_empty() {
        "按 / 输入关键词开始搜索...".to_string()
    } else {
        app.search_query.clone()
    };
    let query_style = if !search_focused && app.search_query.is_empty() {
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
        frame.render_widget(
            Paragraph::new(hint)
                .alignment(Alignment::Center)
                .wrap(Wrap { trim: true }),
            inner,
        );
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
    let (left_area, right_area) = if area.width >= 72 {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(26), Constraint::Percentage(74)])
            .split(area);
        (cols[0], cols[1])
    } else {
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(35), Constraint::Percentage(65)])
            .split(area);
        (rows[0], rows[1])
    };

    let name_max = left_area.width.saturating_sub(11) as usize;
    let left_title = if left_area.width >= 30 {
        "我的歌单 (c新建 r重命名 x删除)"
    } else {
        "我的歌单"
    };
    let left_block = th.panel_block(left_title, !app.playlist_focus_right);
    let items: Vec<ListItem> = app
        .playlists
        .iter()
        .map(|(pl, count)| {
            ListItem::new(Line::from(vec![
                Span::styled(
                    widgets::truncate_chars(&pl.name, name_max.max(6)),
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
    frame.render_stateful_widget(list, left_area, &mut state);

    let right_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(0)])
        .split(right_area);
    let searching = app.input_mode == InputMode::PlaylistSearch;
    let query = if searching {
        format!("{}▏", app.input_buf)
    } else if app.playlist_query.is_empty() {
        "按 / 或 Ctrl+F 搜索歌名、歌手、专辑".into()
    } else {
        format!("{} · Esc 清除 · [ / ] 翻页", app.playlist_query)
    };
    frame.render_widget(
        Paragraph::new(query)
            .style(Style::default().fg(if searching { th.accent_ink } else { th.muted }))
            .block(th.panel_block("歌单内搜索 · Enter 提交", searching)),
        right_rows[0],
    );
    let title = app
        .playlists
        .get(app.playlist_idx)
        .map(|(p, c)| {
            if app.playlist_loading {
                format!("{} · 加载中 {}", p.name, widgets::spinner_frame(app.tick))
            } else if app.playlist_query.is_empty() {
                format!("{} ({c} 首 · Tab 切栏 · Enter 播放 · x 移除)", p.name)
            } else {
                format!(
                    "{} · 第 {} 页{} · {} 首 · Enter 播放当前页",
                    p.name,
                    app.playlist_page,
                    if app.playlist_has_more {
                        "（有下一页）"
                    } else {
                        ""
                    },
                    app.playlist_songs.len()
                )
            }
        })
        .unwrap_or_else(|| "歌曲列表".into());
    draw_song_table(
        frame,
        app,
        right_rows[1],
        &title,
        &app.playlist_songs,
        app.playlist_song_idx,
        app.playlist_focus_right,
    );
}

fn draw_leaderboard<B: Backend>(frame: &mut Frame<B>, app: &App, area: Rect) {
    let th = app.theme();
    let (left_area, right_area) = if area.width >= 72 {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(26), Constraint::Percentage(74)])
            .split(area);
        (cols[0], cols[1])
    } else {
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(35), Constraint::Percentage(65)])
            .split(area);
        (rows[0], rows[1])
    };

    let name_max = left_area.width.saturating_sub(5) as usize;
    let left_title = if app.board_loading {
        format!("{} 排行榜 (Tab 换源)", widgets::spinner_frame(app.tick))
    } else {
        "排行榜 (Tab 换源)".to_string()
    };
    let items: Vec<ListItem> = app
        .boards
        .iter()
        .map(|b| ListItem::new(widgets::truncate_chars(&b.name, name_max.max(8))))
        .collect();
    let list = List::new(items)
        .block(th.panel_block(left_title, !app.board_focus_right))
        .highlight_style(th.selected_row_style(!app.board_focus_right))
        .highlight_symbol("▸ ");
    let mut state = ListState::default().with_selected(Some(app.board_idx));
    frame.render_stateful_widget(list, left_area, &mut state);

    let right_title = app
        .boards
        .get(app.board_idx)
        .map(|b| format!("{} · {} (h 切栏 · Enter 播放)", b.source.short(), b.name))
        .unwrap_or_else(|| "榜单歌曲".into());
    draw_song_table(
        frame,
        app,
        right_area,
        &right_title,
        &app.board_songs,
        app.board_song_idx,
        app.board_focus_right,
    );
}

fn draw_songlists<B: Backend>(frame: &mut Frame<B>, app: &App, area: Rect) {
    if let Some(active) = &app.active_songlist {
        let status = if app.songlist_loading {
            format!(
                "{} 正在加载第 {} 页",
                widgets::spinner_frame(app.tick),
                app.songlist_requested_page
            )
        } else if app.songlist_has_more {
            "还有下一页".into()
        } else if app.songlist_detail_songs.is_empty() {
            "暂无歌曲".into()
        } else {
            "末页".into()
        };
        let title = format!(
            "第 {} 页 · {} · c 继续加载 · g 播放已加载 {}/500 · {} (Esc 返回)",
            app.songlist_page,
            status,
            app.loaded_pages.count(),
            active.name
        );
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
    draw_online_songlist_list(
        frame,
        app,
        &title,
        &app.songlists,
        app.songlist_idx,
        true,
        area,
    );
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
    let name_max = (area.width.saturating_sub(32) as usize).max(16);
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
                    widgets::truncate_chars(&sl.name, name_max),
                    Style::default().fg(th.text).add_modifier(Modifier::BOLD),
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

/// One header line; keep the selected row in view without formatting hidden items.
fn table_window(len: usize, selected: usize, inner: Rect) -> std::ops::Range<usize> {
    let height = usize::from(inner.height.saturating_sub(1)).max(1);
    let start = selected
        .saturating_sub(height / 2)
        .min(len.saturating_sub(height));
    start..(start + height).min(len)
}

fn draw_downloads<B: Backend>(frame: &mut Frame<B>, app: &App, area: Rect) {
    let th = app.theme();
    let block = th.panel_block("下载管理 (p 暂停/继续/重试歌词 · x 移除)", true);
    if app.downloads.is_empty() {
        let inner = block.inner(area);
        frame.render_widget(block, area);
        frame.render_widget(
            Paragraph::new("\n\n⬇ 暂无下载任务，在歌曲列表按 d 可加入下载队列")
                .alignment(Alignment::Center)
                .wrap(Wrap { trim: true })
                .style(Style::default().fg(th.subtle)),
            inner,
        );
        return;
    }

    let inner_w = area.width.saturating_sub(4) as usize;
    let name_max = (inner_w * 32 / 100).max(10);
    let singer_max = (inner_w * 22 / 100).max(8);

    let window = table_window(app.downloads.len(), app.download_idx, block.inner(area));
    let start = window.start;
    let rows: Vec<Row> = app.downloads[window]
        .iter()
        .enumerate()
        .map(|(i, task)| {
            let i = start + i;
            let pct = if task.total > 0 {
                (u128::from(task.downloaded) * 100 / u128::from(task.total)).min(100)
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
                widgets::truncate_chars(&task.music.name, name_max),
                widgets::truncate_chars(&task.music.singer, singer_max),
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
            Row::new(vec!["#", "歌曲", "歌手", "音质", "进度", "状态"]).style(
                Style::default()
                    .fg(th.accent_ink)
                    .add_modifier(Modifier::BOLD),
            ),
        )
        .block(block)
        .highlight_style(th.selected_row_style(true))
        .highlight_symbol("▸ ");

    let mut state = TableState::default().with_selected(Some(app.download_idx - start));
    frame.render_stateful_widget(table, area, &mut state);
}

fn draw_lyrics<B: Backend>(frame: &mut Frame<B>, app: &App, area: Rect) {
    let th = app.theme();
    let (left_area, right_area) = if area.width >= 76 {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(38), Constraint::Percentage(62)])
            .split(area);
        (cols[0], cols[1])
    } else {
        let top_h = if area.height >= 20 { 8 } else { 5 };
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(top_h), Constraint::Min(6)])
            .split(area);
        (rows[0], rows[1])
    };

    let card_area = left_area;
    let card_block = th.panel_block("正在播放", false);
    let card_inner = card_block.inner(card_area);
    frame.render_widget(card_block, card_area);
    let current = app.state.player.current();
    let (title, artist, album, badge) = match &current {
        Some(m) => (
            m.name.as_str(),
            m.singer.as_str(),
            m.album.as_str(),
            format!(
                "{} · {}",
                m.source.short(),
                app.state.player.quality_label(m)
            ),
        ),
        None => ("暂无播放", "选择一首歌曲开始聆听", "", String::new()),
    };

    if card_inner.height >= 9 && card_inner.width >= 26 {
        frame.render_widget(
            VinylWidget {
                tick: app.tick,
                playing: app.state.player.is_playing(),
                fx_enabled: app.fx.fx_enabled,
                beat_flash: app.fx.beat_flash,
                bass_energy: app.fx.bass_energy,
                treble_energy: app.fx.treble_energy,
                title,
                artist,
                album,
                badge: &badge,
                theme: th,
            },
            card_inner,
        );
    } else {
        let max_w = card_inner.width.saturating_sub(2) as usize;
        let mut lines = vec![
            Line::from(Span::styled(
                widgets::marquee_text(
                    title,
                    max_w,
                    app.tick,
                    app.state.player.is_playing() && app.fx.fx_enabled,
                ),
                Style::default().fg(th.text).add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                widgets::truncate_chars(artist, max_w),
                Style::default().fg(th.accent_ink),
            )),
        ];
        if !album.is_empty() && card_inner.height >= 3 {
            lines.push(Line::from(Span::styled(
                widgets::truncate_chars(album, max_w),
                Style::default().fg(th.subtle),
            )));
        }
        if !badge.is_empty() && card_inner.height >= 4 {
            lines.push(Line::from(Span::styled(
                format!(" {badge} "),
                Style::default().bg(th.accent_soft).fg(th.accent_ink),
            )));
        }
        frame.render_widget(
            Paragraph::new(lines).alignment(Alignment::Center),
            card_inner,
        );
    }

    let offset = app.state.player.lyric_offset_ms();
    let trans_label = if app.show_translation { "开" } else { "关" };
    let effect_label = if app.fx.fx_enabled {
        app.fx.viz_mode.label()
    } else {
        "特效关闭"
    };
    let lyric_title = format!("同步歌词 · v {effect_label} · e 开关");
    let lyric_block = th.panel_block(lyric_title, true);
    let lyric_panel = lyric_block.inner(right_area);
    frame.render_widget(lyric_block, right_area);
    let lyric_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(lyric_panel);
    let lyric_inner = lyric_rows[0];
    let hints = if lyric_panel.width >= 50 {
        format!("[ ] 微调 {offset:+} ms · 0 归零 · T 翻译:{trans_label}")
    } else {
        format!("偏移 {offset:+} ms · T 翻译:{trans_label}")
    };
    frame.render_widget(
        Paragraph::new(hints)
            .alignment(Alignment::Center)
            .style(Style::default().fg(th.subtle)),
        lyric_rows[1],
    );

    let prefer_lx = app.state.settings.read().is_play_lxlrc;
    let lines = app.state.player.lyric_lines(prefer_lx);
    let lyric_info = app.state.player.lyric();

    if lines.is_empty() {
        let raw_lines: Vec<Line> = lyric_info
            .lyric
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .take(lyric_inner.height as usize)
            .map(|l| Line::from(Span::styled(l, Style::default().fg(th.text))))
            .collect();
        if raw_lines.is_empty() {
            frame.render_widget(
                Paragraph::new("\n\n♪ 暂无歌词 ♪")
                    .alignment(Alignment::Center)
                    .style(Style::default().fg(th.subtle)),
                lyric_inner,
            );
        } else {
            frame.render_widget(
                Paragraph::new(raw_lines)
                    .alignment(Alignment::Center)
                    .wrap(Wrap { trim: false }),
                lyric_inner,
            );
        }
        draw_lyric_effects(frame, app, lyric_inner);
        return;
    }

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
    let active_idx = current_line(&lines, pos_ms);

    let visible_rows = lyric_inner.height as usize;
    let inner_cols = (lyric_inner.width as usize).max(1);
    let active_rows = (lines[active_idx].text.width() + 4)
        .div_ceil(inner_cols)
        .max(1)
        + usize::from(
            find_translation(&tlines, lines[active_idx].time_ms, offset)
                .is_some_and(|t| !t.is_empty()),
        );
    let before_budget = visible_rows.saturating_sub(active_rows) / 2;
    let mut start = active_idx;
    let mut used_before = 0;
    while start > 0 {
        let h = lines[start - 1].text.width().div_ceil(inner_cols).max(1);
        if used_before + h > before_budget {
            break;
        }
        used_before += h;
        start -= 1;
    }
    let end = (start + visible_rows).min(lines.len());

    let mut rendered = Vec::with_capacity(end.saturating_sub(start) + 2);
    for (idx, line) in lines.iter().enumerate().take(end).skip(start) {
        if idx == active_idx {
            rendered.push(karaoke_lyric_line(
                line,
                lines.get(idx + 1).map(|n| n.time_ms),
                pos_ms,
                app.tick,
                app.fx.fx_enabled,
                app.fx.beat_flash,
                th,
            ));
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
        Paragraph::new(rendered)
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: false }),
        lyric_inner,
    );
    draw_lyric_effects(frame, app, lyric_inner);
}

fn draw_lyric_effects<B: Backend>(frame: &mut Frame<B>, app: &App, area: Rect) {
    frame.render_widget(
        LyricEffectsWidget(SpectrumWidget {
            bands: &app.spectrum,
            peaks: &app.spectrum_peaks,
            fx: &app.fx,
            playing: app.state.player.is_playing(),
            tick: app.tick,
            theme: app.theme(),
        }),
        area,
    );
}

fn karaoke_lyric_line(
    line: &LyricLine,
    next_time_ms: Option<u64>,
    pos_ms: u64,
    tick: u64,
    fx_enabled: bool,
    beat_flash: f32,
    th: &crate::theme::TuiTheme,
) -> Line<'static> {
    let ornament = if !fx_enabled {
        "▶"
    } else if beat_flash > 0.5 {
        "★"
    } else if (tick / 5).is_multiple_of(2) {
        "✦"
    } else {
        "✧"
    };
    let ornament_right = if !fx_enabled { "◀" } else { ornament };

    let mut spans = vec![Span::styled(
        format!("{ornament} "),
        Style::default().fg(th.accent),
    )];

    if fx_enabled && !line.text.is_empty() {
        let ratio = if !line.words.is_empty() {
            line_word_progress(line, pos_ms)
        } else {
            let span_ms = next_time_ms
                .map(|t| t.saturating_sub(line.time_ms))
                .filter(|&d| d > 0 && d < 20_000)
                .unwrap_or(4_000);
            (pos_ms.saturating_sub(line.time_ms) as f64 / span_ms as f64).clamp(0.0, 1.0)
        };
        let chars: Vec<char> = line.text.chars().collect();
        let split = ((chars.len() as f64) * ratio).round() as usize;
        let sung: String = chars[..split.min(chars.len())].iter().collect();
        let rest: String = chars[split.min(chars.len())..].iter().collect();
        if !sung.is_empty() {
            spans.push(Span::styled(
                sung,
                Style::default()
                    .fg(th.accent_ink)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        if !rest.is_empty() {
            spans.push(Span::styled(
                rest,
                Style::default().fg(th.text).add_modifier(Modifier::BOLD),
            ));
        }
    } else {
        spans.push(Span::styled(
            line.text.clone(),
            Style::default()
                .fg(th.accent_ink)
                .add_modifier(Modifier::BOLD),
        ));
    }

    spans.push(Span::styled(
        format!(" {ornament_right}"),
        Style::default().fg(th.accent),
    ));
    Line::from(spans)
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
        Span::styled(" ○ 关闭 ", Style::default().bg(th.raised).fg(th.subtle))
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
            Span::styled(
                "  (同步桌面端主题，快捷键 C)",
                Style::default().fg(th.subtle),
            ),
        ])),
        ListItem::new(Line::from(vec![
            Span::styled("  界面特效     ", Style::default().fg(th.muted)),
            toggle_span(app.fx.fx_enabled, th),
            Span::styled(
                "  (频谱/粒子/动画，快捷键 e)",
                Style::default().fg(th.subtle),
            ),
        ])),
        ListItem::new(Line::from(vec![
            Span::styled("  歌词特效     ", Style::default().fg(th.muted)),
            Span::styled(
                format!("◀ {} ▶", app.fx.viz_mode.label()),
                Style::default()
                    .fg(th.accent_ink)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  (覆盖歌词面板，快捷键 v)", Style::default().fg(th.subtle)),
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

    if let Err(error) = &active_api {
        items.push(ListItem::new(format!("当前音源读取失败: {error}")));
    }
    for api in &app.user_apis {
        let is_active = active_api.as_ref().is_ok_and(|id| &api.id == id);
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

    let show_album = area.width >= 68;
    let inner_w = area.width.saturating_sub(24) as usize;
    let title_max = if show_album {
        (inner_w * 42 / 100).max(12)
    } else {
        (inner_w * 58 / 100).max(12)
    };
    let singer_max = if show_album {
        (inner_w * 30 / 100).max(8)
    } else {
        (inner_w * 38 / 100).max(8)
    };
    let album_max = (inner_w * 26 / 100).max(8);

    let playing_id = app.state.player.current().map(|m| m.id.clone());
    let window = table_window(songs.len(), selected, block.inner(area));
    let start = window.start;
    let visible = &songs[window];
    let mut cache = app.favorite_cache.borrow_mut();
    let favorites = cache.for_rows(&app.state.db, visible);
    let rows: Vec<Row> = visible
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let i = start + i;
            let is_playing = playing_id.as_deref() == Some(m.id.as_str());
            let fav = favorites.map(|ids| ids.contains(&m.id));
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
            let fav_cell = if fav == Some(true) {
                Cell::from("♥").style(Style::default().fg(th.heart))
            } else if fav.is_none() {
                Cell::from("?")
            } else {
                Cell::from(" ")
            };

            let mut cells = vec![
                idx_cell,
                fav_cell,
                Cell::from(widgets::truncate_chars(&m.name, title_max)).style(title_style),
                Cell::from(widgets::truncate_chars(&m.singer, singer_max))
                    .style(Style::default().fg(th.muted)),
            ];
            if show_album {
                cells.push(
                    Cell::from(widgets::truncate_chars(&m.album, album_max))
                        .style(Style::default().fg(th.subtle)),
                );
            }
            cells.push(
                Cell::from(m.source.short()).style(Style::default().fg(th.source_color(m.source))),
            );
            cells.push(Cell::from(m.interval_or()).style(Style::default().fg(th.subtle)));

            Row::new(cells).style(Style::default().bg(row_bg))
        })
        .collect();

    let (header_cells, widths): (Vec<&str>, Vec<Constraint>) = if show_album {
        (
            vec!["#", " ", "歌曲", "歌手", "专辑", "来源", "时长"],
            vec![
                Constraint::Length(3),
                Constraint::Length(2),
                Constraint::Percentage(34),
                Constraint::Percentage(24),
                Constraint::Percentage(22),
                Constraint::Length(6),
                Constraint::Length(7),
            ],
        )
    } else {
        (
            vec!["#", " ", "歌曲", "歌手", "来源", "时长"],
            vec![
                Constraint::Length(3),
                Constraint::Length(2),
                Constraint::Percentage(46),
                Constraint::Percentage(32),
                Constraint::Length(6),
                Constraint::Length(7),
            ],
        )
    };

    let table = Table::new(rows)
        .widths(&widths)
        .header(
            Row::new(header_cells).style(
                Style::default()
                    .fg(th.accent_ink)
                    .add_modifier(Modifier::BOLD),
            ),
        )
        .block(block)
        .highlight_style(th.selected_row_style(focused))
        .highlight_symbol("▸ ");

    let mut state = TableState::default().with_selected(Some(selected - start));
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

    let snap = app.state.player.now_playing_snapshot();
    let cur = snap.track.clone();
    let playing = snap.is_playing;
    let pos_ms = snap.elapsed_ms;
    let dur_ms = snap.duration_ms;
    let ratio = if snap.is_live {
        0.0
    } else if dur_ms > 0 {
        pos_ms as f64 / dur_ms as f64
    } else {
        0.0
    };
    let vol = (app.state.player.volume() * 100.0).round() as u32;
    let mute_tag = if app.state.player.is_muted() {
        "🔇"
    } else {
        "🔊"
    };
    let mode_label = app.state.player.mode().label();
    let right_w = if inner.width >= 96 {
        44
    } else if inner.width >= 66 {
        26
    } else {
        12
    };
    let info_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(12), Constraint::Length(right_w)])
        .split(rows[0]);

    let track_label = if snap.is_live {
        let max_w = info_cols[0].width.saturating_sub(12) as usize;
        let combined = format!("{} · {}", snap.title, snap.subtitle);
        format!(
            "{} [LIVE] {}",
            if playing { "▶" } else { "⏸" },
            widgets::marquee_text(&combined, max_w, app.tick, playing && app.fx.fx_enabled)
        )
    } else {
        match &cur {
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
        }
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

    let source_badge = if let Some(station) = snap.station.as_ref() {
        station.stream_badge()
    } else {
        cur.as_ref()
            .map(|m| m.source.short())
            .unwrap_or("无")
            .to_string()
    };
    let mut right_spans = Vec::new();
    if inner.width >= 96 {
        let right_tag = if snap.is_live {
            format!(" ● LIVE · {source_badge} ")
        } else if let Some(music) = &cur {
            let quality = app.state.player.quality_label(music);
            let short = quality.split(" · ").next().unwrap_or(&quality);
            format!(" {source_badge} · {short} ")
        } else {
            String::new()
        };
        right_spans.push(Span::styled(
            right_tag,
            Style::default()
                .bg(th.accent_soft)
                .fg(th.accent_ink)
                .add_modifier(Modifier::BOLD),
        ));
        right_spans.push(Span::raw(" "));
        right_spans.push(Span::styled(
            format!("[{mode_label}]"),
            Style::default().fg(th.muted),
        ));
        right_spans.push(Span::raw(" "));
    } else if inner.width >= 66 {
        right_spans.push(Span::styled(
            format!("[{mode_label}]"),
            Style::default().fg(th.muted),
        ));
        right_spans.push(Span::raw(" "));
    }
    right_spans.push(Span::styled(
        format!("{mute_tag} {vol:>3}%"),
        Style::default().fg(th.muted),
    ));
    if inner.width >= 76 {
        right_spans.push(Span::raw(" "));
        right_spans.extend(widgets::mini_eq_spans(
            &app.spectrum,
            playing,
            app.fx.fx_enabled,
            th,
        ));
    }
    frame.render_widget(
        Paragraph::new(Line::from(right_spans)).alignment(Alignment::Right),
        info_cols[1],
    );

    let prog_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(7),
            Constraint::Min(8),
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
            if snap.is_live {
                " LIVE".to_string()
            } else {
                format!(" {}", format_interval(dur_ms))
            },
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
    let width = (text.width() as u16 + 2)
        .max(18)
        .min(area.width.saturating_sub(4));
    let x = area.x + area.width.saturating_sub(width + 2);
    let y = area.y + 2;
    if y + 3 > area.y + area.height || area.width < 22 {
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
        Paragraph::new(Span::styled(
            widgets::truncate_chars(&text, inner.width as usize),
            Style::default().fg(th.accent_ink),
        )),
        inner,
    );
}

fn draw_popup<B: Backend>(frame: &mut Frame<B>, app: &App, area: Rect) {
    let th = app.theme();
    let radio_prompt = match app.input_mode {
        InputMode::RadioAddName => Some("1/5 · 电台名称（必填）"),
        InputMode::RadioAddUrl => Some("2/5 · 流媒体地址 http(s)://（必填）"),
        InputMode::RadioAddCountry => Some("3/5 · 国家 / 地区（可留空）"),
        InputMode::RadioAddTags => Some("4/5 · 标签，逗号分隔（可留空）"),
        InputMode::RadioAddIcon => Some("5/5 · 图标地址（可留空，Enter 保存）"),
        _ => None,
    };
    if let Some(prompt) = radio_prompt {
        let popup_area = centered_rect(58, 30, area);
        frame.render_widget(Clear, popup_area);
        let block = th.modal_block("添加电台 · Enter 确认 / Esc 取消");
        let inner = block.inner(popup_area);
        frame.render_widget(block, popup_area);
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(prompt),
                Line::from(""),
                Line::from(Span::styled(
                    format!("{}▏", app.input_buf),
                    Style::default()
                        .fg(th.accent_ink)
                        .add_modifier(Modifier::BOLD),
                )),
            ])
            .wrap(Wrap { trim: false }),
            inner,
        );
        return;
    }

    if app.input_mode == InputMode::CreatePlaylist || app.input_mode == InputMode::RenamePlaylist {
        let title = if app.input_mode == InputMode::CreatePlaylist {
            "新建歌单"
        } else {
            "重命名歌单"
        };
        let popup_area = centered_rect(54, 28, area);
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
            ])
            .wrap(Wrap { trim: false }),
            inner,
        );
        return;
    }

    match &app.popup {
        Popup::None => {}
        Popup::Help => {
            let popup_area = centered_rect(76, 78, area);
            frame.render_widget(Clear, popup_area);
            let block = th.modal_block("LX Music TUI 快捷键 (Esc / ? 关闭)");
            let inner = block.inner(popup_area);
            frame.render_widget(block, popup_area);
            let global_lines = vec![
                Line::from(Span::styled(
                    "全局控制",
                    Style::default()
                        .fg(th.accent_ink)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from("  1 - 8          切换页面 (8 为网络电台)"),
                Line::from("  Space          播放 / 暂停"),
                Line::from("  > / < (N / P)  下一首 / 上一首"),
                Line::from("  ← / →          快退 / 快进 5 秒"),
                Line::from("  + / -          音量增减"),
                Line::from("  m / M          播放模式 / 静音"),
                Line::from("  C              切换主题配色"),
                Line::from("  L              播放队列（Tab切换 / U D调序 / s保存）"),
                Line::from("  Ctrl+K         命令、最近播放、音源与文件工具"),
                Line::from("  v / e          歌词背景模式 / 开关特效"),
                Line::from("  / / Ctrl+F     搜索（歌单页为歌单内搜索）"),
                Line::from("  q / Ctrl+C     退出程序"),
            ];
            let list_lines = vec![
                Line::from(Span::styled(
                    "列表 / 歌单 / 歌词 / 设置",
                    Style::default().fg(th.accent).add_modifier(Modifier::BOLD),
                )),
                Line::from("  j / k / ↑ / ↓  上下移动"),
                Line::from("  Tab / h / l    切换分栏或音源"),
                Line::from("  t              搜索切换单曲/歌单"),
                Line::from("  Enter          播放 / 进入 / 切换"),
                Line::from("  f / a / l / d  收藏/加单/稍后/下载"),
                Line::from("  c / r / x      新建/重命名/删除"),
                Line::from("  [ / ] / Esc    歌单搜索翻页 / 清除"),
                Line::from("  [ / ] / 0      歌词微调 ±100ms/归零"),
                Line::from("  T              开关翻译歌词"),
                Line::from("  ← / → (设置页) 切换开关与选项"),
            ];
            if inner.width >= 68 {
                let cols = Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                    .split(inner);
                frame.render_widget(
                    Paragraph::new(global_lines).wrap(Wrap { trim: false }),
                    cols[0],
                );
                frame.render_widget(
                    Paragraph::new(list_lines).wrap(Wrap { trim: false }),
                    cols[1],
                );
            } else {
                let mut combined = global_lines;
                combined.push(Line::from(""));
                combined.extend(list_lines);
                frame.render_widget(Paragraph::new(combined).wrap(Wrap { trim: false }), inner);
            }
        }
        Popup::AddToPlaylist { music, selected } => {
            let popup_area = centered_rect(54, 60, area);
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
    }
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let w = ((area.width as u32 * percent_x as u32) / 100)
        .max(32)
        .min(area.width as u32) as u16;
    let h = ((area.height as u32 * percent_y as u32) / 100)
        .max(8)
        .min(area.height as u32) as u16;
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    Rect::new(x, y, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lx_music_core::{
        application::state::AppState,
        core::{
            db::Db,
            runtime_settings::RuntimeSettings,
            settings::{Settings, SettingsFile},
        },
        player::Player,
        source::SourceHub,
    };
    use ratatui::{backend::TestBackend, Terminal};
    use std::sync::Arc;

    #[test]
    fn lyric_modes_render_in_the_lyric_panel_even_in_narrow_terminals() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Db::open(dir.path().join("test.sqlite")).unwrap());
        let settings = Arc::new(RuntimeSettings::new(Settings::default()));
        let sources = Arc::new(SourceHub::new(db.clone(), settings.clone()));
        let player = Player::new(db.clone(), sources.clone(), settings.clone()).unwrap();
        let state = AppState::from_components(
            db,
            settings,
            sources,
            player,
            SettingsFile::new(dir.path().join("config.json")),
        );
        let (tx, _) = crossbeam_channel::unbounded();
        let mut app = App::new(state.clone(), tx, false);
        app.spectrum = [1.0; 16];
        app.spectrum_peaks = [1.0; 16];
        for _ in 0..12 {
            app.fx.update(&app.spectrum, true);
        }

        for (width, height) in [(50, 20), (80, 24), (120, 40)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            for mode in [
                widgets::VizMode::Aurora,
                widgets::VizMode::Mirror,
                widgets::VizMode::Wave,
                widgets::VizMode::Matrix,
                widgets::VizMode::Pulse,
            ] {
                app.fx.viz_mode = mode;
                terminal
                    .draw(|frame| draw_lyrics(frame, &app, frame.size()))
                    .unwrap();
                let buf = terminal.backend().buffer();
                let area = buf.area;
                // The narrow layout has its song card on top; the wide layout
                // has it on the left. The actual lyric panel must contain effects.
                let region = if width < 76 {
                    Rect::new(1, 9, width - 2, height - 11)
                } else {
                    Rect::new(width / 2, 1, width / 2 - 1, height - 3)
                };
                let has_effect = (region.y..region.bottom()).any(|y| {
                    (region.x..region.right()).any(|x| {
                        let symbol = buf.get(x, y).symbol.as_str();
                        !symbol.trim().is_empty()
                            && buf.get(x, y).fg != app.theme().subtle
                            && buf.get(x, y).fg != app.theme().text
                    })
                });
                assert!(
                    has_effect,
                    "missing {mode:?} in lyric panel at {width}x{height}: {area:?}"
                );
            }
        }
        state.player.shutdown();
        drop(app);
        drop(state);
        dir.close().unwrap();
    }
}
