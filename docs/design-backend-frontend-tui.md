# 架构设计文档：前后端分离与 TUI 入口

## 1. 背景与目标

当前仓库 `lx-music-gtk` 是一个单 Crate 项目，代码结构已经在一定程度上具备了无头运行能力（`src/lib.rs` 中 `#[cfg(feature = "desktop")] pub mod ui;` 且 `cargo check --no-default-features --lib` 可通过编译），但仍存在以下耦合问题：

1. **Crate 与构建耦合**：所有模块都在同一个 `Cargo.toml` 中，`winres`、GTK4 环境变量初始化（`core::paths::prepare_runtime_env`）、桌面特性依赖与后端逻辑混在同一包内。
2. **状态与事件耦合**：`application::state::AppState` 中混入了面向 GTK 页面的 `NavigationState`（`Page`、`SettingTab`、`search_nonce`、`settings_ui_epoch` 等）以及 `AppEvent::NavigationChanged` / `AppEvent::SearchRequested` 等 UI 导航事件。
3. **业务编排散落**：部分在线数据获取与交互编排（如搜索分页、歌单/排行榜拉取、部分导入导出与歌词微调触发）直接写在 `src/ui/mod.rs` 中，若直接新增 TUI 前端会导致逻辑重复。
4. **缺少终端入口**：目前仅有一个 `lx-music-gtk` 二进制入口，无法在无图形环境（SSH、服务器、轻量终端环境）下使用。

### 目标
1. **前后端分离**：将项目拆分为独立的后端核心 Crate（`lx-music-core`）与前端入口（桌面端二进制 `lx-music`、TUI 终端二进制 `lx-music-tui`），明确边界与事件/命令契约。
2. **新增 TUI 入口**：基于 `ratatui` + `crossterm` 实现跨平台终端前端 `lx-music-tui`，复用完整的后端播放、音源（含 `rquickjs` 自定义源）、歌单、下载、歌词与后台服务能力。
3. **平滑演进**：保持现有桌面端功能、持久化数据（SQLite 与 `settings.json`）以及 Windows/Linux 打包脚本兼容。

---

## 2. 总体架构设计

### 2.1 分离模式选择：进程内后端库（In-Process Core）为主，预留远程控制扩展

| 方案 | 优点 | 缺点 | 结论 |
| :--- | :--- | :--- | :--- |
| **方案 A：Cargo Workspace 多 Crate 分离（进程内链接 `lx-music-core`）** | 零 IPC 序列化开销；音频播放/频谱/进度/SQLite 读取无延迟；单二进制即可运行 TUI，无需管理守护进程生命周期 | 同一时刻多前端同时运行需各自持有后端（或后续通过 OpenAPI/IPC 协同） | **采用（Phase 1-3 主方案）** |
| **方案 B：独立 Daemon + IPC/HTTP 客户端** | 多前端可同时附着同一个播放实例 | 需维护守护进程启停、跨平台 Socket/Pipe、全量状态同步协议，改造成本高 | **作为未来扩展（基于现有 `OpenApi` 演进）** |

### 2.2 Workspace 目录规划

将根 `Cargo.toml` 改造为 Cargo Workspace：

```text
lx-music-gtk/
├── Cargo.toml                  # [workspace] members = ["crates/*"]
├── crates/
│   ├── lx-music-core/          # 后端核心库（零 UI 依赖）
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs
│   │       ├── core/           # db, models, settings, runtime_settings, events, http, mem, paths, storage, worker
│   │       ├── source/         # SourceHub, builtin_*, custom, js_engine, js_source, js_crypto, registry, lyric
│   │       ├── player/         # Player, audio, audio_mixer, sound_effect, download, later, local, resource, session, timer
│   │       ├── services/       # openapi, sync, power, mpris (linux)
│   │       └── application/    # BackendState (原 AppState 去 UI 化), AppRuntime, LibraryService, DownloadService, DiscoverService, scheme
│   ├── lx-music-gtk/           # GTK4 桌面前端
│   │   ├── Cargo.toml          # 依赖 lx-music-core, gtk4, tray-icon, global-hotkey, winres
│   │   ├── build.rs            # Windows 图标/资源嵌入（仅桌面端）
│   │   └── src/
│   │       ├── main.rs         # GTK 初始化、runtime_env 准备、AppRuntime 托管
│   │       ├── navigation.rs   # GTK 专属 NavigationState
│   │       └── ui/             # 原 src/ui/*
│   └── lx-music-tui/           # TUI 终端前端
│       ├── Cargo.toml          # 依赖 lx-music-core, ratatui, crossterm, clap (可选)
│       └── src/
│           ├── main.rs         # 终端初始化、panic hook 恢复终端、AppRuntime 托管
│           ├── app.rs          # TUI 状态机 (Tab, 焦点, 列表选择, 输入模式, 弹窗)
│           ├── event.rs        # 统一事件循环 (Crossterm + PlayerEvent + DataEvent + BackendEvent + 异步任务回传)
│           ├── keymap.rs       # 快捷键映射与帮助提示
│           └── ui/             # 各视图渲染 (playbar, search, playlist, board, songlist, download, lyric, settings)
├── resources/                  # 图标、桌面资源等
├── tests/                      # 集成测试（按 crate 归属拆分或保留 workspace 级测试）
└── docs/
```

---

## 3. 后端核心设计（`lx-music-core`）

### 3.1 职责边界
`lx-music-core` 只负责**领域数据、业务规则、音频播放、音源调度与后台服务**，严禁引入任何 `gtk`、`glib`、`ratatui`、`crossterm`、`tray-icon`、`global-hotkey` 依赖。

### 3.2 需要从现有后端剥离的 UI 耦合点

1. **拆分 `AppState` 为 `BackendState`（后端）与前端 `NavigationState`**：
   - **保留在 `BackendState`**：
     - `db: Arc<Db>`
     - `player: Arc<Player>`
     - `settings: Arc<RuntimeSettings>`
     - `sources: Arc<SourceHub>`
     - `library: LibraryService`
     - `downloads: DownloadService`
     - `discover: DiscoverService`（新增，见下文）
     - `events: EventBus<BackendEvent>`
     - `source_epoch: AtomicU64`
     - `toast: Mutex<String>`（或改为随 `BackendEvent::Notification(String)` 直接携带消息）
     - `persist` 防抖与 `persist_now()` 落盘逻辑
   - **移出到前端（GTK / TUI 各自维护）**：
     - `NavigationState`（`Page`、`SettingTab`、`search_nonce`、`selected_songlist`、`download_tab` 等）
     - `settings_ui_epoch` / `bump_settings_ui()`
     - `last_play_req`（GTK 双击去重逻辑属于 GTK 视图层问题）
     - `goto_page()` / `request_search()`

2. **精简 `BackendEvent`**：
   ```rust
   #[derive(Clone, Debug)]
   pub enum BackendEvent {
       SourcesChanged,
       SettingsChanged,
       Notification(String),
   }
   ```
   - `DataEvent`（`LibraryChanged`、`DownloadsChanged`）继续通过 `db.events` 或统一转发。
   - `PlayerEvent`（`Play`、`Pause`、`Stop`、`Seek(u64)`、`TrackChange(String)`、`TrackEnded`、`LoadFailed`、`Volume(f32)`、`QueueChange`）继续由 `Player::subscribe()` 发布。

3. **提升分散在 `ui/mod.rs` 中的业务编排到 `DiscoverService`**：
   目前搜索、排行榜列表/详情、歌单列表/详情的拉取逻辑部分耦合在 `src/ui/mod.rs` 的回调中。应在 `lx-music-core/src/application/discover.rs` 提供统一的无状态/轻状态服务接口，供 GTK 与 TUI 共用：
   - `search_music(source, keyword, page, limit) -> Result<SearchResult>`
   - `search_songlist(source, keyword, page, limit) -> Result<...>`
   - `list_boards(source) -> Result<Vec<Board>>`
   - `board_songs(source, board_id, page) -> Result<...>`
   - `songlist_tags(source) -> Result<SongListTags>`
   - `list_songlists(source, sort, tag_id, page) -> Result<...>`
   - `songlist_detail(source, id, page) -> Result<...>`

4. **剥离 `core::paths::prepare_runtime_env()`**：
   - `core::mem::configure_allocator()` 留在 `lx-music-core`（GTK 与 TUI 均可调用）。
   - `GTK_EXE_PREFIX`、`GTK_THEME`、`GSK_RENDERER`、`GDK_PIXBUF_*` 等 GTK 环境变量设置移至 `lx-music-gtk/src/env.rs`。

5. **解耦 `application::scheme`**：
   - `scheme::parse_startup_args()` 解析 CLI / `lxmusic://` URL 后返回纯数据结构 `Option<StartupAction>`（如 `Search { keyword, source, kind }`），由各自前端决定如何跳转页面或执行搜索。

---

## 4. GTK 前端设计（`lx-music-gtk`）

1. **依赖**：`lx-music-core` + `gtk4` / `glib` / `gio` / `gdk4` / `pango` / `pangocairo` / `cairo-rs` + `global-hotkey` + `tray-icon` + `winres`。
2. **适配器层**：
   - 保留 `ui/bus.rs`（`UiWake`），订阅 `BackendState.events`、`db.events` 与 `player.subscribe()`，将其映射为 `glib::idle_add_once` 唤醒 GTK 主循环。
   - 保留 `NavigationState` 作为 GTK 前端局部状态（`GtkAppContext { backend: Arc<BackendState>, nav: NavigationState }`）。
3. **兼容性**：
   - 二进制名称仍为 `lx-music-gtk`，保持 `.github/workflows/release.yml` 与现有打包脚本的路径及产物名称不变。

---

## 5. TUI 前端设计（`lx-music-tui`）

### 5.1 技术选型
- **UI 框架**：`ratatui`（终端渲染与布局组件）
- **终端后端**：`crossterm`（支持 Windows Terminal / PowerShell / cmd 与 Linux / macOS 终端，支持 Alternate Screen、Raw Mode、鼠标可选支持）
- **通道与异步**：复用 `crossbeam-channel` 与 `core::worker`，避免额外引入重型异步运行时（仅 Linux MPRIS 内部按现有方式自带 `tokio`）。

### 5.2 主循环与并发模型
采用单线程渲染 + `crossbeam_channel::select!` 事件驱动模型，无轮询空转：

```text
  [Crossterm 键盘/Resize 线程] ──┐
  [PlayerEvent 订阅通道]         ──┼──> crossbeam_channel::select! ──> App::update() ──> terminal.draw()
  [DataEvent / BackendEvent 桥接]──┤
  [后台任务结果通道 (搜索/歌单/歌词)]┘
  [播放进度 Tick (250ms, 仅播放时)]┘
```

- **异常安全**：注册 `std::panic::set_hook`，确保程序 panic 或 `Ctrl+C` 退出时能正确 `disable_raw_mode()` 与 `LeaveAlternateScreen`，不破坏用户终端。
- **生命周期**：启动时调用 `AppRuntime::start(backend.clone())`（自动启用下载队列、自定义音源初始化、恢复上次播放进度、OpenAPI/Sync/MPRIS/Power 服务）；退出时按顺序清理终端 -> `drop(runtime)` -> `backend.persist_now()`。

### 5.3 界面布局与视图规划

整体采用经典上-中-下三段式布局：

```text
+------------------------------------------------------------------------------+
| [1:搜索] [2:歌单] [3:榜单] [4:广场] [5:下载] [6:歌词] [7:设置]   源: 酷我  ?帮助 |
+------------------------------------------------------------------------------+
|                                                                              |
|  主内容区（随当前 Tab 切换，支持左右分栏，如 歌单列表 | 歌曲列表）                |
|                                                                              |
|                                                                              |
+------------------------------------------------------------------------------+
| ▶ 晴天 - 周杰伦                   [顺序播放]  01:24 / 04:29  [=====>----] 80% |
| 提示: 已添加到我喜欢的音乐                                                      |
+------------------------------------------------------------------------------+
```

#### 核心页面功能
1. **搜索 (`1`)**：
   - `/` 进入关键词输入模式，`Enter` 发起搜索；`Tab` 切换音源（`kw`/`kg`/`tx`/`wy`/`mg`/`all`）与类型（单曲/歌单）。
   - 支持分页（`[` / `]` 或 `PgUp` / `PgDn`）、搜索历史快速选择。
   - 歌曲操作：`Enter` 播放、`a` 加入歌单、`f` 收藏/取消收藏、`l` 稍后播放、`d` 下载。
2. **我的歌单 (`2`)**：
   - 左侧歌单列表（`试听列表`、`我喜欢的音乐`、自定义歌单），支持新建 (`c`)、重命名 (`r`)、删除 (`x`)。
   - 右侧歌曲列表，支持播放、移除、收藏、下载、本地音乐导入（输入路径或目录）。
3. **排行榜 (`3`)**：
   - 左侧音源与榜单列表，右侧榜单歌曲与分页。
4. **歌单广场 (`4`)**：
   - 筛选排序/标签，浏览在线歌单并 `Enter` 进入歌单详情页，`Esc`/`Backspace` 返回。
5. **下载管理 (`5`)**：
   - 显示下载任务列表、进度条、状态标签；支持暂停/继续 (`p`)、重试 (`r`)、删除 (`x`)、清理已完成。
6. **歌词与播放详情 (`6`)**：
   - 展示当前曲目信息、实时滚动同步歌词（高亮当前行，支持翻译/罗马音开关）、歌词时间微调（`-` / `+` 100ms）、16 段频谱条（复用 `player.spectrum()`）。
7. **设置 (`7`)**：
   - 分组展示核心配置：播放音质、播放模式、音量、下载目录与开关、自定义源（HTTP Endpoint / JS 脚本路径启用与切换）、OpenAPI 状态与令牌查看。

### 5.4 核心全局快捷键
- `1`-`7`：切换主标签页（非输入模式下）
- `Space`：播放 / 暂停
- `n` / `p`（或 `>` / `<`）：下一首 / 上一首
- `Left` / `Right`：快退 / 快进 5 秒
- `+` / `-`：音量增减
- `m`：切换播放模式（列表循环 / 随机 / 单曲循环 / 顺序）
- `M`：静音切换
- `?`：打开/关闭快捷键帮助浮层
- `q` / `Ctrl+C`：安全退出

---

## 6. 迁移与实施计划

### Phase 1：Workspace 拆分与后端解耦
1. 创建根 Workspace `Cargo.toml` 与 `crates/lx-music-core`、`crates/lx-music-gtk`。
2. 迁移 `core`、`source`、`player`、`services`、`application` 到 `lx-music-core`。
3. 剥离 `NavigationState`、`settings_ui_epoch`、`prepare_runtime_env` 中的 GTK 逻辑到 `lx-music-gtk`。
4. 抽离 `DiscoverService`，统一在线搜索/榜单/歌单调用入口。
5. **验收**：`cargo check -p lx-music-core` 与 `cargo test -p lx-music-core`、`cargo check -p lx-music-gtk` 全部通过。

### Phase 2：搭建 `lx-music-tui` 基础框架与播放控制
1. 创建 `crates/lx-music-tui`，引入 `ratatui` 与 `crossterm`。
2. 实现终端生命周期管理（Raw Mode、Alternate Screen、Panic Hook）、`select!` 事件循环与底部 Playbar。
3. 接入 `BackendState` + `AppRuntime`，实现播放控制、快捷键与 Toast 提示。
4. **验收**：可启动 `cargo run -p lx-music-tui`，恢复上次播放会话并完成播放/暂停/切歌/音量调节。

### Phase 3：完善 TUI 各业务视图
1. 依次实现：我的歌单（含播放/收藏/管理） -> 搜索（含分页与操作） -> 歌词视图（含频谱与微调） -> 排行榜 & 歌单广场 -> 下载管理 -> 设置页。
2. **验收**：所有核心功能在 Windows 终端与 Linux 终端下可用，无渲染残影或退出后终端状态异常。

### Phase 4：构建与发布适配
1. 更新 `.github/workflows/release.yml` 与本地构建文档，支持同时产出 `lx-music-gtk` 与 `lx-music-tui`（无 GTK 运行时依赖的独立 TUI 二进制）。
2. 补充 `lx-music-tui` 的状态机单元测试（不依赖真实 TTY）。
