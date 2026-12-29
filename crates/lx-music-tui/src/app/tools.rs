use super::*;
use lx_music_core::application::{
    commands::{self, folders, Command, CommandOutcome, ToolPage, ToolRequest},
    relink::Cancellation,
};
use lx_music_core::core::{db::HistoryOrder, models::Page};
use lx_music_core::player::queue::{QueueSection, QueueSnapshot};

pub struct ToolState {
    pub request: ToolRequest,
    pub page: ToolPage,
    pub selected: usize,
    pub input: String,
    pub folder_input: bool,
    pub loading: bool,
    pub confirmation: Option<Command>,
    pub message: String,
}
pub struct QueueView {
    pub snapshot: QueueSnapshot,
    pub section: QueueSection,
    pub selected: usize,
    pub name: Option<String>,
}

impl App {
    pub(super) fn open_tools(&mut self, request: ToolRequest) {
        if self.tool_busy {
            return;
        }
        self.popup = Popup::None;
        self.queue_view = None;
        self.input_mode = InputMode::Normal;
        self.tools = Some(ToolState {
            input: match &request {
                ToolRequest::Palette(text) => text.clone(),
                _ => String::new(),
            },
            request: request.clone(),
            page: ToolPage::default(),
            selected: 0,
            folder_input: folders::input_prompt(&request).is_some()
                && matches!(request, ToolRequest::Folders(_)),
            loading: true,
            confirmation: None,
            message: String::new(),
        });
        self.load_tools(request);
    }
    pub(super) fn load_tools(&mut self, request: ToolRequest) {
        if self.tool_busy {
            return;
        }
        self.tool_generation = self.tool_generation.wrapping_add(1);
        let generation = self.tool_generation;
        if let Some(view) = self.tools.as_mut() {
            if matches!(request, ToolRequest::Folders(_)) {
                view.folder_input = folders::input_prompt(&request).is_some();
                view.input.clear();
            }
            view.request = request.clone();
            view.page = ToolPage::default();
            view.selected = 0;
            view.loading = true;
            view.confirmation = None;
            view.message.clear();
        }
        let tx = self.async_tx.clone();
        self.tool_jobs
            .submit(Arc::downgrade(&self.state), request, move |result| {
                let _ = tx.send(AsyncMsg::ToolsDone { generation, result });
            });
    }
    pub(super) fn execute_tool(&mut self, command: Command) {
        if self.tool_busy {
            return;
        }
        self.tool_busy = true;
        self.tool_jobs.cancel();
        self.tool_generation = self.tool_generation.wrapping_add(1);
        let generation = self.tool_generation;
        let state = self.state.clone();
        let tx = self.async_tx.clone();
        let cancel = self.tool_cancel.clone();
        if let Some(view) = self.tools.as_mut() {
            view.loading = true;
            view.confirmation = None;
        }
        if !worker::spawn_work(move || {
            let result = commands::execute(&state, command, &cancel);
            let _ = tx.send(AsyncMsg::ToolCommandDone { generation, result });
        }) {
            self.on_tool_command_done(generation, Err(anyhow::anyhow!("后台任务繁忙，请稍后重试")));
        }
    }
    pub(super) fn on_tools_done(&mut self, generation: u64, result: anyhow::Result<ToolPage>) {
        if generation != self.tool_generation {
            return;
        }
        if let Some(view) = self.tools.as_mut() {
            view.loading = false;
            match result {
                Ok(page) => view.page = page,
                Err(error) => view.message = error.to_string(),
            }
        }
    }
    pub(super) fn on_tool_command_done(
        &mut self,
        generation: u64,
        result: anyhow::Result<CommandOutcome>,
    ) {
        self.tool_busy = false;
        if generation != self.tool_generation {
            return;
        }
        if let Some(view) = self.tools.as_mut() {
            view.loading = false;
        }
        match result {
            Ok(CommandOutcome::View(request)) => self.open_tools(request),
            Ok(CommandOutcome::Navigate(page)) => {
                self.tools = None;
                self.switch_tab(match page {
                    Page::Search => Tab::Search,
                    Page::List => Tab::Playlists,
                    Page::Download => Tab::Downloads,
                    Page::Setting => Tab::Settings,
                    Page::PlayDetail => Tab::Lyrics,
                    Page::Leaderboard => Tab::Leaderboard,
                    Page::Radio => Tab::Radio,
                    _ => Tab::SongList,
                });
                if page == Page::List {
                    self.requested_list =
                        Some(self.state.navigation.current_list_id.lock().clone());
                }
            }
            Ok(CommandOutcome::Done(message)) => {
                if let Some(view) = self.tools.as_mut() {
                    view.message = message.clone();
                }
                self.show_toast(message);
            }
            Err(error) => {
                if let Some(view) = self.tools.as_mut() {
                    view.message = error.to_string();
                }
                self.show_toast(error.to_string());
            }
        }
    }
    pub(super) fn handle_tools_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Esc {
            self.tool_jobs.cancel();
            self.tool_cancel.cancel();
            self.tool_cancel = Cancellation::default();
            self.tool_generation = self.tool_generation.wrapping_add(1);
            self.tools = None;
            return;
        }
        if self.tool_busy {
            return;
        }
        let view = self.tools.as_mut().unwrap();
        match key.code {
            KeyCode::F(2) => self.open_tools(ToolRequest::History(HistoryOrder::Recent, 1)),
            KeyCode::F(3) => self.open_tools(ToolRequest::History(HistoryOrder::MostPlayed, 1)),
            KeyCode::F(4) => self.open_tools(ToolRequest::Health),
            KeyCode::F(5) => self.open_tools(ToolRequest::Files(None)),
            KeyCode::F(7) => self.open_tools(folders::view(folders::Request::Manage)),
            KeyCode::F(8) => self.open_tools(folders::view(folders::Request::OldRoot)),
            KeyCode::F(6) => {
                self.tool_jobs.cancel();
                self.tool_generation = self.tool_generation.wrapping_add(1);
                view.page = ToolPage::default();
                view.loading = false;
                view.request = ToolRequest::Files(None);
                view.confirmation = None;
                view.folder_input = true;
                view.input.clear();
                view.message = "输入新的文件目录，Enter 预览匹配".into();
            }
            KeyCode::Down => {
                view.confirmation = None;
                view.selected = (view.selected + 1).min(view.page.rows.len().saturating_sub(1));
            }
            KeyCode::Up => {
                view.confirmation = None;
                view.selected = view.selected.saturating_sub(1);
            }
            KeyCode::PageDown => {
                view.confirmation = None;
                if let ToolRequest::History(order, page) = view.request {
                    if view.page.has_more {
                        self.load_tools(ToolRequest::History(order, page + 1));
                    }
                } else {
                    view.selected =
                        (view.selected + 20).min(view.page.rows.len().saturating_sub(1));
                }
            }
            KeyCode::PageUp => {
                view.confirmation = None;
                if let ToolRequest::History(order, page) = view.request {
                    if page > 1 {
                        self.load_tools(ToolRequest::History(order, page - 1));
                    }
                } else {
                    view.selected = view.selected.saturating_sub(20);
                }
            }
            KeyCode::Enter => {
                if view.folder_input
                    && (!view.input.trim().is_empty()
                        || matches!(view.request, ToolRequest::Files(_)))
                {
                    if view.input.trim().is_empty() {
                        return;
                    }
                    let folder = std::path::PathBuf::from(view.input.trim());
                    view.folder_input = false;
                    let next = folders::with_path(&view.request, folder);
                    self.load_tools(next);
                    return;
                }
                if view.loading {
                    return;
                }
                if let Some(command) = view.confirmation.take() {
                    self.execute_tool(command);
                    return;
                }
                if let Some(command) = view
                    .page
                    .rows
                    .get(view.selected)
                    .and_then(|row| row.command.clone())
                {
                    if command.needs_confirmation() {
                        view.confirmation = Some(command);
                        view.message = "再次按 Enter 确认执行；Esc 取消".into();
                    } else {
                        self.execute_tool(command);
                    }
                }
            }
            KeyCode::Char(c)
                if view.folder_input || matches!(view.request, ToolRequest::Palette(_)) =>
            {
                view.confirmation = None;
                let max = if view.folder_input { 4096 } else { 256 };
                if view.input.chars().count() < max {
                    view.input.push(c);
                }
                if !view.folder_input {
                    let text = view.input.clone();
                    self.load_tools(ToolRequest::Palette(text));
                }
            }
            KeyCode::Backspace
                if view.folder_input || matches!(view.request, ToolRequest::Palette(_)) =>
            {
                view.input.pop();
                if !view.folder_input {
                    let text = view.input.clone();
                    self.load_tools(ToolRequest::Palette(text));
                }
            }
            _ => {}
        }
    }

    pub(super) fn open_queue(&mut self) {
        self.popup = Popup::None;
        self.tools = None;
        self.tool_jobs.cancel();
        self.queue_view = Some(QueueView {
            snapshot: self.state.player.queue_snapshot(),
            section: QueueSection::Later,
            selected: 0,
            name: None,
        });
    }
    pub(super) fn handle_queue_key(&mut self, key: KeyEvent) {
        let view = self.queue_view.as_mut().unwrap();
        if let Some(name) = view.name.as_mut() {
            match key.code {
                KeyCode::Esc => view.name = None,
                KeyCode::Backspace => {
                    name.pop();
                }
                KeyCode::Char(c) if name.chars().count() < 128 => name.push(c),
                KeyCode::Enter => {
                    let command = Command::SaveQueue(view.section, name.clone());
                    view.name = None;
                    self.execute_tool(command);
                }
                _ => {}
            }
            return;
        }
        let len = match view.section {
            QueueSection::Later => view.snapshot.later.len(),
            QueueSection::Playlist => view.snapshot.songs.len(),
        };
        let key_id = view.snapshot.key(view.section, view.selected);
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('L') => self.queue_view = None,
            KeyCode::Tab => {
                view.section = if view.section == QueueSection::Later {
                    QueueSection::Playlist
                } else {
                    QueueSection::Later
                };
                view.snapshot = self.state.player.queue_snapshot();
                view.selected = 0;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                view.selected = (view.selected + 1).min(len.saturating_sub(1))
            }
            KeyCode::Up | KeyCode::Char('k') => view.selected = view.selected.saturating_sub(1),
            KeyCode::Char('s') => view.name = Some(String::new()),
            KeyCode::Char('r') => {
                view.snapshot = self.state.player.queue_snapshot();
                view.selected = view.selected.min(
                    match view.section {
                        QueueSection::Later => view.snapshot.later.len(),
                        QueueSection::Playlist => view.snapshot.songs.len(),
                    }
                    .saturating_sub(1),
                );
            }
            KeyCode::Char('C') if view.section == QueueSection::Later => {
                self.state.player.clear_later();
                view.snapshot = self.state.player.queue_snapshot();
                view.selected = 0;
            }
            KeyCode::Char('U')
            | KeyCode::Char('D')
            | KeyCode::Char('n')
            | KeyCode::Char('x')
            | KeyCode::Delete
            | KeyCode::Enter
                if len > 0 =>
            {
                let state = self.state.clone();
                let tx = self.async_tx.clone();
                let code = key.code;
                if !worker::spawn_work(move || {
                    let result = match code {
                        KeyCode::Char('U') => state
                            .player
                            .move_queue_item(key_id, key_id.index.saturating_sub(1)),
                        KeyCode::Char('D') => state
                            .player
                            .move_queue_item(key_id, (key_id.index + 1).min(len - 1)),
                        KeyCode::Char('n') => state.player.queue_item_next(key_id),
                        KeyCode::Enter => state.player.play_queue_item(key_id),
                        _ => state.player.remove_queue_item(key_id),
                    };
                    if let Err(error) = result {
                        let _ = tx.send(AsyncMsg::Toast(error.to_string()));
                    }
                }) {
                    self.show_toast("后台任务繁忙，请稍后重试");
                }
            }
            _ => {}
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.tool_jobs.cancel();
        self.tool_cancel.cancel();
    }
}
