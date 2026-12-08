# 架构设计文档：网络电台（Shortwave 能力整合）

> 2026-12-08：现行五分类与分组规则见 [电台数据接入与更新](radio-data-pipeline.md#正式格式)。

> 2026-12-08：电台存储已替换为二进制目录，本文 SQLite 部分为历史设计；现行数据接入、迁移及更新规则见 [电台数据接入与更新](radio-data-pipeline.md)。

> 文档日期：2026-12-07（同日完成首轮代码对照审核修订，见 [附录 A](#附录-a审核修订记录)）\
> 适用范围：`lx-music-core`、GTK4 桌面端（`lx-music`）、终端前端（`lx-music-tui`）\
> 参考原型：`D:\tmp\shortwave`（PyQt5 + Radio Browser 网络电台播放器）\
> 配套文档：[前后端分离与 TUI 架构设计](design-backend-frontend-tui.md) · [长期功能调研与演进规划](long-term-feature-roadmap.md)

---

## 1. 背景与目标定位

`lx-music-gtk` 当前已形成 `lx-music-core`（无头 Rust 核心）+ `lx-music`（GTK4 桌面端）+ `lx-music-tui`（Ratatui 终端前端）的共享架构，支持本地曲库、多平台聚合歌单、自定义 JS 源、音频混音/EQ/频谱可视化以及极简轻量模式。

原位于 `D:\tmp\shortwave` 的桌面网络电台应用基于 Python + PyQt5，已经跑通了从 **Radio Browser 全球目录发现、国内省份/中文流派本地化分类、离线资料库持久化到电台流媒体播放** 的完整体验，但在音频解码兼容性（依赖 Windows DirectShow / QtMultimedia）、冷启动内存与打包体积上存在明显瓶颈。

### 建设目标

1. **能力完整下沉**：将 Shortwave 的网络电台发现、国内省份推断、26 个中文流派归类、收藏/最近/自定义电台管理下沉为 `lx-music-core::radio` 纯 Rust 模块，同时服务桌面端与 TUI。
2. **原生实时流管线**：在 `lx-music-core::player` 中补齐绕过全曲磁盘缓存的实时流播放能力（HTTP 渐进流 + ICY 节目元数据 + HLS `.m3u8` / MPEG-TS 解复用 + 纯 Rust 解码），跨平台免装第三方解码包，直接复用现有 `SharedFx`（EQ/混响）、`SpectrumSource`（桌面歌词与 TUI 频谱特效）与睡眠定时器。
3. **坚持轻量与惰性边界**：电台资料库使用独立惰性 SQLite WAL（`radio.db`），未进入电台功能时不打开数据库、不建后台线程；播放暂停即断开流连接并挂起音频设备。

### 明确边界（Non-Goals）

为防止架构膨胀并守住 [long-term-feature-roadmap.md](long-term-feature-roadmap.md) 的准入红线，以下能力**不纳入本设计**：
- **不引入**播客订阅（RSS Podcast）、有声书商城、节目回放点播或直播间弹幕/评论社交功能；
- **不自动定时**在后台拉取全球电台资料库（同步仅由用户主动触发）；
- **不把**广播直播流写入现有歌曲离线下载队列（`download_list`）或强制全量落盘缓存；
- **不强依赖**外部进程播放器（如必须安装 `ffmpeg` / `vlc` 才能出声；外置解码器至多作为后续可选兜底开关）。

---

## 2. Shortwave 核心能力清点与架构映射

对照 `D:\tmp\shortwave` 现有实现，将其四大核心模块映射到 `lx-music-gtk` 并补齐原版短板：

| 能力域 | Shortwave (`D:\tmp\shortwave`) 现有实现 | `lx-music-gtk` 对应设计与演进 |
| :--- | :--- | :--- |
| **目录 API 与网络弹性** | `core/radio_api.py` + `core/http_client.py`：Radio Browser 多镜像（`de1`/`de2`/`all`）、强制 IPv4、DNS 同 IP 去重、退避重试、名称/`tag:`/`country:` 搜索分页 | 移植至 `lx-music-core::radio::api`，复用 `reqwest` 强制 IPv4 绑定、DNS 去重、退避重试及搜索代次取消 |
| **离线资料库与分类** | `core/station_store.py`：先拉 `countrycode=CN` 再全球分页、国内省份推断（`state`/台名/地级市词典/`tags`）、26 个中文流派归一、`domestic/foreign/genres.slib`（SWC1 私有二进制）落盘、离线重分类；`favorites_manager.py` / `recent_manager.py`（`favorites.slib` / `recent.slib`，最近上限 100）；自定义台以 `custom_<名称>` 为 uuid 存入收藏 | 改用**独立惰性 SQLite WAL（`radio.db`）** 替代 `.slib` 二进制，毫秒级分组计数与分页查询，保留全量同步/仅更新国内/离线重建索引三种模式 |
| **流媒体解析与播放** | `core/audio_player.py`：`QMediaPlayer` + `.m3u`/`.m3u8`/`.pls`/`.asx` 解析 + `url_resolved`/`url` 回退；Windows 依赖 DirectShow（缺 LAV Filters 时易解码失败） | 扩展 `lx-music-core::player`，新增 `LiveAudioSource`（`symphonia` 解码 + ICY 元数据剥离 + HLS 分片与轻量 TS 提取），跨平台原生可播 |
| **界面与交互** | `ui/main_window.py` + `ui/library_browser.py`：国内/国外/流派/最近/收藏五分类、左侧子分类筛选、虚拟化网格、后台拉取进度弹窗、添加自定义电台 | GTK4 新增 `src/ui/pages/radio.rs` 复用 `library_split` 与 `virtual_list`；TUI 新增 `Tab::Radio`；播放条适配直播态；接入 `Ctrl+K` 命令面板 |

---

## 3. 总体架构与治理红线

```mermaid
flowchart TB
    subgraph Frontends["双前端（薄壳）"]
        GTK["GTK4 桌面端<br>src/ui/pages/radio.rs<br>playbar.rs（直播态适配）"]
        TUI["Ratatui TUI<br>Tab::Radio + 频谱特效复用"]
    end

    subgraph App["应用层 (lx-music-core::application)"]
        State["AppState<br>radio: RadioService（惰性）<br>navigation: RadioNavState"]
        Cmd["commands.rs<br>Ctrl+K 快速搜台/切台"]
    end

    subgraph RadioDomain["独立电台领域 (lx-music-core::radio)"]
        API["RadioBrowserClient<br>IPv4 + 镜像去重 + 搜索"]
        Sync["SyncWorker & Classifier<br>国内省份推断 / 26 中文流派"]
        Store["RadioDb (独立 radio.db)<br>SQLite WAL · 惰性打开"]
        Pl["PlaylistResolver<br>m3u / pls / asx / HLS 解析"]
    end

    subgraph Playback["统一音频引擎 (lx-music-core::player)"]
        Player["Player<br>ActiveMedia::Track | ActiveMedia::Radio"]
        FileSrc["现有文件/缓存路径<br>(resource.rs -> Decoder)"]
        LiveSrc["新增 LiveAudioSource<br>HTTP 渐进流(ICY) + HLS 分片<br>字节环形缓冲 → 解码线程(Symphonia) → PCM 队列"]
        Mix["复用 audio_mixer / SharedFx / SpectrumSource / cpal"]
    end

    GTK --> State
    TUI --> State
    State --> Cmd
    State --> RadioDomain
    State --> Player
    RadioDomain --> Pl
    Pl --> LiveSrc
    Player --> FileSrc
    Player --> LiveSrc
    FileSrc --> Mix
    LiveSrc --> Mix
```

### 必须遵守的四条架构红线

1. **核心下沉，前端零业务**：Radio Browser 网络请求、分类器、SQLite 读写、`m3u/pls/HLS` 解析全部放在 `lx-music-core`，GTK4 与 TUI 只负责渲染状态与派发指令。
2. **零常驻轮询**：同步进度、台标就绪、ICY 节目切换全部通过 `EventBus` / `PlayerEvent` 驱动，不引入新的后台定时刷新 ticker。唯二的例外均与“正在播放”绑定、停止即退出：① HLS 媒体清单按 `TARGETDURATION` 节拍拉取（协议固有要求）；② 播放条“已收听时长”复用现有 `ui_tick`（窗口隐藏时已自动停表），不新增计时器。
3. **有界资源与代次取消**：压缩字节环形缓冲（上限 `512 KiB`）、解码后 PCM 队列（上限约 `1 s`）、台标缓存（上限控制 + 轻量模式跳过）、最近收听（上限 `200` 条）均有硬上限；搜索、切换分类与切台均校验请求代次（复用 `Player::load_gen`）或取消令牌，快速连点不积压。
4. **重型特性惰性初始化**：`RadioService` 内部使用 `OnceCell<Arc<RadioDb>>`（`RadioDb` 内以 `Mutex<rusqlite::Connection>` 持有连接，`Connection` 本身非 `Sync`），未触达电台模块前零文件打开、零 SQLite 连接、零网络探测线程。

---

## 4. 领域模型设计：`RadioStation` 与 `ActiveMedia`

### 4.1 为什么不复用 `MusicInfo` + `Source::Radio`

在 `crates/lx-music-core/src/core/models.rs` 中，`MusicInfo` 面向有限时长的单曲，绑定了歌单去重、断点续播进度（`session.rs`）、歌词检索（`builtin_lyric.rs`）、本地文件巡检（`relink.rs`）和下载队列（`download_list`）。若把电台强行塞入 `MusicInfo`，会在播放器、数据库与 UI 各个环节产生大量脆弱的特判分支。

因此，**电台与歌曲采用独立领域模型，仅在 `Player` 的播放会话层统一投影**：

### 4.2 核心数据结构（`lx-music-core::radio::models`）

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RadioCategory {
    Domestic,  // 国内（按省份分组）
    Foreign,   // 国外（按国家分组）
    Genres,    // 流派（按 26 个中文流派分组）
    Recent,    // 最近收听
    Favorites, // 我的收藏
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RadioStation {
    pub uuid: String,               // Radio Browser stationuuid，自定义台使用 "custom:<uuid>"
    pub name: String,
    pub url: String,
    pub url_resolved: String,
    pub country: String,
    pub country_code: String,
    pub state: String,
    pub province: String,           // 国内推断省份（非国内为空）
    pub language: String,
    pub codec: String,
    pub bitrate: u32,
    pub favicon: String,
    pub tags: String,
    pub click_count: u64,
    pub is_domestic: bool,
    pub is_custom: bool,
}
```

### 4.3 `Player` 统一会话抽象与前端快照（`lx-music-core::player`）

在 `crates/lx-music-core/src/player/mod.rs` 中将当前播放对象从 `Option<Arc<MusicInfo>>` 抽象为 `ActiveMedia`：

```rust
#[derive(Debug, Clone)]
pub enum ActiveMedia {
    Track(Arc<MusicInfo>),
    Radio {
        station: Arc<RadioStation>,
        live_title: Option<String>, // ICY StreamTitle，例如当前节目/歌曲名
    },
}

/// 供 PlayBar、TUI 底栏、MPRIS、OpenAPI 使用的统一只读投影
#[derive(Debug, Clone, Default)]
pub struct NowPlayingSnapshot {
    pub is_live: bool,
    pub is_playing: bool,
    pub is_buffering: bool,
    pub can_seek: bool,
    pub title: String,              // 歌名 或 电台名
    pub subtitle: String,           // 歌手-专辑 或 ICY 节目名 / 国家·编码码率
    pub cover_url: Option<String>,  // 专辑图 或 台标 favicon
    pub elapsed_ms: u64,            // 歌曲为当前位置，电台为本次收听时长
    pub duration_ms: u64,           // 电台恒为 0
}
```

#### 播放上下文与互斥规则
- **互斥切流**：调用 `player.play_radio(station, context)` 时，若当前正在播放歌曲，先保存歌曲进度（`save_session_locked`）并停止文件解码器；反之调用歌曲入口（`play_list` / `play_music` / `play_index` / `play_queue_item`，以及应用层 `AppState::play_from_list`）时，立即递增 `load_gen` 取消并关闭电台网络流。两者共用同一 `lx-audio` 线程与 `AudioOutput`。
- **独立切台上下文**：`Player` 额外持有轻量的 `radio_context: Option<RadioContext>`，其中只保存“查询描述 + 当前 uuid”（分类、分组名、搜索词/收藏/最近），上一台/下一台时由 `RadioService` 按同一排序用 SQL 取相邻电台，而不是把整组（可达数千条）电台复制进 `Arc<[RadioStation]>` 常驻内存；在线搜索结果不在本地库中，此时上下文退化为当前页结果快照（≤ 一页）。在电台模式下点击「上一首 / 下一首」仅切换该上下文中的电台，**绝不覆盖或清空用户的歌曲队列（`queue`）和插播队列（`later`）**。
- **结束/失败路径必须分支**：现有 `lx-audio` 循环在 `Sink::empty()` 后调用 `Player::advance_playback(ended_generation)` 并发出 `TrackEnded`，进而自动切到队列下一首；连续加载失败还会按 `MAX_CONSECUTIVE_ERRORS` 自动跳曲。`ActiveMedia::Radio` 下这两条路径都必须短路：电台源结束只意味着“全部候选均不可达”，应停在当前台并上报 `LoadFailed`，不自动跳到歌曲队列，也不自动轮询切台。
- **不污染歌曲侧状态**：电台播放不写 `session.rs` 断点进度、不写 `history.rs` 歌曲收听历史（收听记录只进 `radio_recent`）；睡眠定时器的“倒计时停止”可直接复用，“播完当前歌曲后停止”（`stop_after_current`）对直播无意义，电台模式下置灰。
- **新增 `PlayerEvent` 变体**：
  - `PlayerEvent::LiveMeta(String)`：ICY 元数据变更时触发，UI 仅局部刷新副标题，无需全量重建；
  - `PlayerEvent::Buffering(bool)`：流缓冲耗尽或恢复时触发。

---

## 5. 实时流媒体音频管线（Live Audio Pipeline）

这是本方案的技术核心。当前 `crates/lx-music-core/src/player/resource.rs` 中的 `cache_remote_in` 面向有限大小文件（先下载完整文件、经 `rodio::Decoder` 校验再播放），`crates/lx-music-core/src/player/audio.rs` 也仅接受本地文件路径（`rodio::Decoder` 要求 `Read + Seek`），无法用于无限长度的直播流；此外，`rodio 0.20` 默认编码支持不含 AAC 与 MPEG-TS（当前 `Cargo.lock` 中经 rodio 间接引入的 `symphonia 0.5.5` 只启用了 `mp3`），而国内电台大量采用 **AAC-ADTS** 与 **HLS（`.m3u8` + `.ts`/`.aac`）**。

```mermaid
flowchart LR
    Station["RadioStation<br>(url_resolved / url)"] --> Resolve["PlaylistResolver<br>.m3u / .pls / .asx / HLS 探测"]
    Resolve -->|Progressive| Icy["IcyStreamReader<br>剥离 icy-metaint 元数据<br>-> PlayerEvent::LiveMeta"]
    Resolve -->|HLS| Hls["HlsSegmentFetcher<br>周期拉取新分片 + 去重<br>(.aac 直通 / .ts 轻量解复用)"]
    Icy --> Ring["压缩字节环形缓冲<br>(<= 512 KiB, 背压阻塞)"]
    Hls --> Ring
    Ring --> Symphonia["独立解码线程<br>Symphonia 增量解码<br>(MP3 / AAC-LC / Vorbis / FLAC -> f32)"]
    Symphonia --> Pcm["有界 PCM 队列<br>(约 1 s)"]
    Pcm --> Source["LiveAudioSource<br>非阻塞取样 / 欠载补静音"]
    Source --> Fx["SharedFx -> SpectrumSource -> Sink -> cpal"]
```

### 5.1 扩展 `AudioCmd`

在 `crates/lx-music-core/src/player/audio.rs` 中保留现有 `AudioCmd::Play` 不变，新增：

```rust
AudioCmd::PlayLive {
    generation: u64,
    candidates: Vec<String>, // 已展开的候选直链列表
    volume: f32,
    reply: StdSender<std::result::Result<(), String>>,
}
```
- **彻底绕过磁盘音频缓存**：`AudioCmd::PlayLive` 不经过 `resource::cache_remote_in`，不占用 `128 MiB` 歌曲缓存配额（`MAX_AUDIO_CACHE_BYTES`）。
- **预缓冲后再回复**：解码线程成功探测格式并积累约 `0.5–1 s` PCM 后才 `reply.send(Ok(()))`，使“连接失败 / 不支持的编码”能在切台时同步报错，而不是先出一段静音。
- **速度限制**：电台流固定 `speed = 1.0`，忽略倍速与变调参数（`AudioCmd::SetSpeed` 对直播 sink 无效），避免直播缓冲漂移；`AudioCmd::Seek` 对直播一律返回 `false`。
- **`RefreshFx` 必须适配**：现有 `AudioCmd::RefreshFx`（EQ/混响开关切换时重建效果链）依赖 `loaded_path` 重新打开文件并 `try_seek` 到原位置，直播没有本地路径，直接复用会被 `continue` 跳过，导致直播中开关 EQ 不生效。由于解码与取样已经解耦（见 5.4），直播分支应直接用同一个 PCM 队列消费端新建 `LiveAudioSource` 并重新套上 `apply_fx` / `SpectrumSource`，无需重连网络。

### 5.2 播放列表与流格式解析（`radio/playlist.rs`）

1. **候选地址收集**：按 `url_resolved` → `url` 去重排序。
2. **静态播放列表展开**（与 Shortwave `AudioPlayer._resolve_if_playlist` 对齐，纯 Rust 实现）：
   - 对 `.m3u` / `.m3u8` / `.pls` / `.asx` 后缀或响应 `Content-Type`（`mpegurl`、`scpls`、`asx`）或正文首行特征（`#EXTM3U`、`[playlist]`）进行轻量解析，最多提取 5 条 `http://` / `https://` 候选地址并使用 `Url::join`（`reqwest::Url`）规范化相对路径；
   - 请求使用兼容流媒体 UA（如 `LXMusicRadio/1.0 (compatible; VLC/3.0)`），防止部分电台 CDN 拦截默认 HTTP 客户端。
3. **HLS 识别与主清单选择**：
   - 若 `.m3u8` 内容包含 `#EXT-X-STREAM-INF`（Master Playlist），按带宽/音频声明选取最合适的子清单 URL；
   - 若包含 `#EXT-X-TARGETDURATION` 或 `#EXTINF` 且分片为 `.ts` / `.aac` / `.mp3`，判定为 `StreamKind::Hls`；其余直链标记为 `StreamKind::Progressive`。
   - **明确不支持范围（Phase 2）**：fMP4 分片（`.m4s` + `#EXT-X-MAP` 初始化段）与 `SAMPLE-AES` 加密直接判为不可播并切换下一候选；`#EXT-X-KEY:METHOD=AES-128` 可用已有依赖 `aes` + `cbc` 实现整段解密，作为可选增强。

### 5.3 流读取与解封装层（`player/stream/`）

#### 通道 A：HTTP 渐进流 + ICY 元数据（Icecast / SHOUTcast）
- 使用**独立的专用** `reqwest::blocking::Client` 发起流式请求（`connect_timeout(8s)`，并显式 `timeout(None)`），携带请求头 `Icy-MetaData: 1`。不能复用 `core/http.rs` 的共享客户端：它设置了整请求总超时，`blocking` 客户端的总超时会把无限长的响应体在到时后强行截断。读停顿由 5.4 的“`10s` 无新字节”看门狗检测；
- **`ICY 200 OK` 兼容**：部分 SHOUTcast v1 服务器的状态行是 `ICY 200 OK` 而非 `HTTP/1.x 200`，hyper/reqwest 会直接报解析错误。对 `http://` 地址在该错误时回退到基于 `std::net::TcpStream` 的极简 HTTP/1.0 请求（手工解析状态行与 `icy-*` 头）；该类服务器几乎不提供 HTTPS，无需额外 TLS 依赖；
- 读取响应头 `icy-metaint`（整数 `N`）：
  - 若 `N > 0`，包装 `IcyDemuxReader`：每读取 `N` 字节音频数据后，读取 1 字节长度指示 `len_byte`，再读取 `len_byte * 16` 字节元数据并解析 `StreamTitle='...';`，非空且变化时通过事件回调触发 `PlayerEvent::LiveMeta`；
  - `StreamTitle` 没有编码声明，国内台常见 GBK：先按 UTF-8 严格解码，失败再用已有依赖 `encoding_rs` 按 GBK / Latin-1 回退，并截断到合理长度；
  - 纯音频流持续写入**有界字节环形缓冲区**（`256 KiB`～`512 KiB`）。当消费者消费慢于网络拉取时，写端阻塞，天然形成背压，确保内存绝对有界；阻塞等待必须是可被取消令牌唤醒的（`Condvar` + 代次检查），切台时写线程能立即退出。

#### 通道 B：HLS 直播分片拉取 + 轻量 MPEG-TS 提取
- 仅在播放 HLS 电台时启动一个受 `load_gen` 取消令牌控制的拉取线程，切台或暂停立即退出：
  - 按 `max(target_duration / 2, 1s)` 间隔拉取媒体清单（可带 `If-None-Match` 减少流量），以 `#EXT-X-MEDIA-SEQUENCE` + 分片序号去重：记录已下载的最大序号，只下载更大的分片；首次加载从列表末尾倒数第 3 个分片起播（贴近直播边缘又留有缓冲）；若序号回退或跳变过大，视为清单重置并重新对齐；
  - `#EXT-X-DISCONTINUITY`（插播广告、编码参数变化）时通知解码线程重新探测格式并重建解码器；
  - **分片解码前置处理**：
    - `.aac`（ADTS）/ `.mp3` 分片（HLS Packed Audio）：每个分片开头通常带有携带 PTS 的 ID3v2 标签，拼接前必须剥离（否则中途出现的 ID3 会使 ADTS 帧同步失败），再追加写入字节环形缓冲；
    - `.ts`（MPEG-TS，固定 188 字节包）：通过约 150–200 行的纯 Rust 轻量 TS 解复用器解析 `PAT`（PID `0x0000`）→ `PMT` 找出音频流类型（ADTS AAC `0x0F` / MPEG Audio `0x03`/`0x04`）对应的 PID → 按 `PUSI` 标记剥离 PES 头（含可选 PTS/DTS 字节），将裸音频负载连续写入环形缓冲。LATM/LOAS AAC（`0x11`）Symphonia 无法解码，识别到即判为不支持并切换候选。

### 5.4 纯 Rust 解码与 `LiveAudioSource`

- 在 `crates/lx-music-core/Cargo.toml` 显式引入与 rodio 同版本线的 `symphonia = { version = "0.5", default-features = false, features = ["mp3", "aac", "ogg", "vorbis", "flac", "pcm", "wav"] }`（与 `Cargo.lock` 中已有的 `0.5.5` 合并，不引入第二份拷贝；`ogg` 只是容器，必须同时启用 `vorbis`；`isomp4` 的 moov 常在文件尾、需要可 seek 源，对直播无意义故不启用）。由 `symphonia::core::io::ReadOnlySource` 包装字节环形缓冲读端，结合 `get_probe().format(...)` + `Hint`（来自 `Content-Type` / `codec` 字段）探测容器与编解码器（支持 `MP3`、`AAC-ADTS`、`Ogg Vorbis`、`FLAC`、`WAV`），逐包解码为交错 `f32` PCM 样本；
- **解码必须放在独立线程**：现有输出链路中 `Source::next()` 是在 cpal 设备回调（`audio_mixer` 的 `fill`）里被拉取的，若在其中直接调用 Symphonia，环形缓冲为空时 `ReadOnlySource::read` 会阻塞音频回调，造成爆音甚至卡死整个混音器。因此由一个受 `load_gen` 控制的 `lx-radio-decode` 线程完成解码，写入有界 PCM 队列（约 `1 s`）；`LiveAudioSource` 只做非阻塞取样。
- 封装为实现 `rodio::Source<Item = f32>` 的 `LiveAudioSource`：
  - `total_duration()` 返回 `None`；
  - **格式变化边界**：`audio_mixer` 通过 `UniformSourceIterator` 重采样，只在 `current_frame_len()` 给出的帧边界重新读取 `sample_rate()` / `channels()`。重连、切换候选或 HLS discontinuity 导致采样率/声道变化时，PCM 队列需携带分段格式信息，`current_frame_len()` 必须在分段处归零对齐，否则会变调或声道错位；
  - **防误判结束**：当 PCM 队列短暂为空（网络波动）时，`LiveAudioSource` 不返回 `None`（否则 `rodio::Sink::empty()` 会把电台当成歌曲播完并触发 `TrackEnded` 自动切台），而是对最后一个采样做极短淡出后输出静音帧，并由解码线程（而非音频回调）发出 `PlayerEvent::Buffering(true)`；缓冲恢复后再短淡入接续播放；
  - **断流重连与候选回退**：读取/解码连续失败或缓冲超时（如 `10s` 无新字节）时，在后台尝试同候选重连（指数退避，最多 3 次）或切换到下一个候选 URL；全部候选耗尽后才结束源并上报 `PlayerEvent::LoadFailed`（配合 4.3 的“结束/失败路径分支”，不触发队列自动跳曲）；
  - **暂停语义**：电台无真正意义上的“本地暂停续播”。点击暂停时直接发送 `AudioCmd::Stop`：现有 `lx-audio` 循环在 `sink` 为空时会丢弃 `AudioOutput`（释放 cpal 输出流），同时递增 `load_gen` 让网络/解码线程退出（零流量、零设备占用）；`Player::toggle` 需识别此状态，再次播放时重新连接当前电台，而不是走歌曲的 `AudioCmd::Resume`。
- **编解码能力边界（须在 UI 上如实提示）**：Symphonia 0.5 的 AAC 解码器仅支持 **AAC-LC**，HE-AAC v1/v2（SBR/PS，国内低码率台常见）只能解出 LC 核心层（半采样率、高频缺失）；不支持 Opus（Ogg/Opus 的 Icecast 流）。此类电台应标记“音质受限 / 不支持”而非静默失败。

---

## 6. 独立惰性存储设计（`radio.db`）

为兼顾 3–5 万条全球电台数据的存储与启动轻量化，**不复用 Shortwave 的 `.slib` 私有二进制，也不写入歌曲主库（`core::paths::db_path()`，即 `<app_dir>/lx.data.db`）**，而是在 `core/paths.rs` 新增 `radio_db_path()`，在 `<app_dir>/radio.db`（与主库同目录，自动兼容 `portable/` 便携模式）建立独立 SQLite WAL 数据库：

- **为什么独立建库**：全球电台数据落盘约 15–30 MB；独立库可确保主库 `lx.data.db` 体积与歌单导出/跨端同步性能不受影响，且用户可直接删除 `radio.db` 重建。
- **为什么惰性打开**：`RadioService` 内部使用 `OnceCell<Arc<RadioDb>>`。只要用户未点击电台页面或电台命令，进程不打开 `radio.db`，维持现有零额外内存与零文件句柄基线。

### 数据库表结构与索引

```sql
PRAGMA journal_mode = WAL;
PRAGMA cache_size = -1024;
PRAGMA temp_store = FILE;
PRAGMA synchronous = NORMAL;

-- 1. 电台主表（覆盖国内 / 国外 / 用户自定义电台）
CREATE TABLE IF NOT EXISTS radio_stations (
    uuid          TEXT PRIMARY KEY,          -- Radio Browser stationuuid 或 custom:<uuid>
    name          TEXT NOT NULL,
    url           TEXT NOT NULL,
    url_resolved  TEXT NOT NULL DEFAULT '',
    country       TEXT NOT NULL DEFAULT '',
    country_code  TEXT NOT NULL DEFAULT '',
    state         TEXT NOT NULL DEFAULT '',
    province      TEXT NOT NULL DEFAULT '',  -- 国内省份推断结果；国外为空
    language      TEXT NOT NULL DEFAULT '',
    codec         TEXT NOT NULL DEFAULT '',
    bitrate       INTEGER NOT NULL DEFAULT 0,
    favicon       TEXT NOT NULL DEFAULT '',
    tags          TEXT NOT NULL DEFAULT '',
    click_count   INTEGER NOT NULL DEFAULT 0,
    is_domestic   INTEGER NOT NULL DEFAULT 0,
    is_custom     INTEGER NOT NULL DEFAULT 0, -- 1 = 用户手工添加，全量同步时保留
    updated_at    INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_radio_domestic_prov
    ON radio_stations(is_domestic, province, name COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_radio_foreign_ctry
    ON radio_stations(is_domestic, country COLLATE NOCASE, name COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_radio_name
    ON radio_stations(name COLLATE NOCASE);

-- 2. 流派多对多索引（26 个精选中文流派）
CREATE TABLE IF NOT EXISTS radio_station_genres (
    genre        TEXT NOT NULL,
    station_uuid TEXT NOT NULL,
    PRIMARY KEY (genre, station_uuid)
);
CREATE INDEX IF NOT EXISTS idx_radio_genre_station
    ON radio_station_genres(station_uuid);   -- 按电台反查流派标签 / 同步时按电台清理

-- 3. 个人收藏（独立保存电台 JSON 快照，避免上游下架后收藏丢失）
CREATE TABLE IF NOT EXISTS radio_favorites (
    station_uuid  TEXT PRIMARY KEY,
    station_json  TEXT NOT NULL,
    added_at      INTEGER NOT NULL
);

-- 4. 最近收听（按 played_at 倒序，写入时裁剪保留最新 200 条）
CREATE TABLE IF NOT EXISTS radio_recent (
    station_uuid  TEXT PRIMARY KEY,
    station_json  TEXT NOT NULL,
    played_at     INTEGER NOT NULL,
    play_count    INTEGER NOT NULL DEFAULT 1
);

-- 5. 元数据键值表（上次同步时间戳、分类器版本、国家列表缓存等）
CREATE TABLE IF NOT EXISTS radio_meta (
    k TEXT PRIMARY KEY,
    v TEXT NOT NULL
);
```

### 查询与同步事务边界

- **毫秒级分组摘要**：左侧栏省份/国家/流派计数直接执行 `GROUP BY` 聚合查询（如 `SELECT province, COUNT(*) FROM radio_stations WHERE is_domestic = 1 GROUP BY province`），无需反序列化电台列表。
- **窗口化分页加载**：右侧列表按 `LIMIT ? OFFSET ?` 查询，配合 GTK4 `virtual_list` 与 TUI 分页展示，进程内无需常驻全库电台数组。
- **同步原子替换（内存有界）**：
  - 同步在后台工作线程中打开**第二条** `radio.db` 写连接（WAL 允许读写并发），不长时间占用 UI 查询使用的 `Mutex<Connection>`；
  - 全量同步：每拉取一页即分类后批量写入与主表同构的暂存表 `radio_stations_staging` / `radio_station_genres_staging`（写入时以 `uuid` 去重），而不是把 3–5 万条电台（峰值数十 MB）全部堆在内存里；取消或失败只需 `DELETE`/`DROP` 暂存表，主表完全不受影响；全部拉取完成后开启单事务执行 `DELETE FROM radio_stations WHERE is_custom = 0` + `INSERT ... SELECT` 自暂存表 + 重建 `radio_station_genres`，完整保留用户自定义台；
  - 仅刷新国内：仅拉取 `countrycode=CN` 写入暂存表，单事务内替换 `is_domestic = 1 AND is_custom = 0` 的子集（先删后插，确保上游已下架的台被清除），并对受影响电台重建流派索引；
  - 离线重分类：不联网读取 `radio_stations` 重新计算 `province` 与 `radio_station_genres`，便于后续迭代省份地名与流派词典；分类器版本号写入 `radio_meta`，版本变化时可提示用户重分类。
- **自定义电台的归属**：自定义台写入 `radio_stations`（`is_custom = 1`），并**自动加入收藏**（与 Shortwave 行为一致），保证在「收藏」分类中可见；用户填写了国家/省份时同样参与国内/国外分组与流派分类。删除自定义台时同步删除其收藏与流派索引。

---

## 7. 网络层与中文分类引擎

### 7.1 Radio Browser 客户端（`radio/api.rs`）

完整保留 Shortwave `core/http_client.py` 与 `core/radio_api.py` 的抗波动实践：
- **强制 IPv4**：构建专用的 `reqwest::blocking::Client` 时设置 `.local_address(IpAddr::V4(Ipv4Addr::UNSPECIFIED))`，规避双栈网络下的 IPv6 TLS 握手长期挂起问题；请求携带可识别的 `User-Agent`（如 `lx-music-gtk/<版本>`，Radio Browser 官方要求客户端自报身份）；
- **镜像解析与同 IP 去重**：首次联网对 `de1.api.radio-browser.info`、`de2.api.radio-browser.info`、`all.api.radio-browser.info` 做 IPv4 DNS 解析（`ToSocketAddrs`），过滤指向同一 IP 的重复镜像；请求仍使用域名（保证 TLS SNI 与证书校验），如需固定到已探测 IP，使用 `ClientBuilder::resolve(host, addr)`。解析结果仅在进程内缓存，不常驻探测；
- **超时与重试**：连接超时 `8s`、读取超时 `30s`，单次请求失败后按 `0.4s / 1.0s / 2.0s` 退避切换候选镜像重试（最多 3 次），并在每次重试前检查取消标志；
- **双模式检索**：
  - **本地库即时检索**：`SQLite` 对 `name`、`tags`、`country`、`province` 做匹配（支持无网环境）；
  - **全球在线检索**：对齐 Shortwave 语法——`tag:<词>` 查 `tag`、`country:<国家>` 解析 `countrycode` 精确查询、普通关键字按 `clickcount` 降序分页查询，默认携带 `hidebroken=true`。

### 7.2 中文分类引擎（`radio/classifier.rs`）

将 Shortwave `core/station_store.py` 经验证的分类规则直接移植为纯 Rust 静态查表与编译期常量，无运行时构建成本：
- **国内省份推断（`resolve_domestic_province`）**：
  1. 先查 `state` 字段（直辖市/省中英文、历史拼写及常见别名映射）；
  2. 再扫描电台名称 `name`（省级全称/简称优先，其次按词长降序匹配约 275 个地级市与城区词（与 Shortwave `_CITY_TO_PROVINCE` 一致），如「绵阳」→「四川」、「浦东」→「上海」）；
  3. 兜底扫描 `tags`；均无法命中则归入 `"其他"`（排序置底）。
- **26 个中文流派归一（`classify_genres`）**：
  - 年代标签归一（如 `80s` / `80er` → `1980s`，`00s` → `2000s`）；
  - 维持固定展示顺序（口语类「新闻资讯 / 谈话广播 / 体育赛事」→ 音乐类「华语音乐 / 流行金曲 / 摇滚 / 爵士 / 古典音乐 / 电子音乐 …」共 26 类）；
  - 短词仅做标准化后精确匹配（避免 `pop` 误伤 `popular`），多词别名按长词优先做词边界包含匹配。

---

## 8. 双前端与系统服务集成

### 8.1 GTK4 桌面端（`src/ui/`）

1. **导航与页面（`Page::Radio` + `src/ui/pages/radio.rs`）**：
   - 在侧边导航新增「电台」入口；
   - **页面顶部工具条**：
     - 5 个顶部分类胶囊：`国内` | `国外` | `流派` | `最近` | `收藏`；
     - 页内搜索框（占位文案：`搜索电台，支持 tag: / country:`）+ 检索源切换（`本地资料库` / `全球在线`）；
     - 操作菜单：`同步资料库`（下拉含「全量拉取」「仅更新国内」「离线重分类」，进行中在页内展示非阻塞进度条与「取消」按钮）以及 `+ 添加电台` 弹窗按钮。
   - **主区域分栏**：复用 `src/ui/components/library_split.rs` 与 `virtual_list.rs`：
     - 左侧子分类栏（选中「最近」「收藏」时自动收起）：子分组过滤输入 + 组名与台数徽章列表；
     - 右侧虚拟化电台列表：台标缩略图、电台名、国家/省份、流派标签、编码码率徽章（如 `AAC · 128k`）、收藏星标与播放状态指示；
     - **台标内存与安全控制**：复用 `playbar.rs` 的像素上限安全解码（防压缩炸弹），配小容量有界磁盘/内存 LRU 缓存（如上限 200 张），**轻量模式（`policy.lightweight`）下自动跳过远程台标拉取**，改用色块占位符。
2. **底部播放条适配（`src/ui/components/playbar.rs`）**：
   - 依赖 `Player::now_playing_snapshot()`：当 `is_live == true` 时：
     - 进度条位置渲染 `● LIVE` 实时状态胶囊 + 已收听计时（禁用拖拽 `Scale`）；
     - 副标题实时显示 ICY `StreamTitle`（无 ICY 时回退显示 `国家/省份 · 编码 码率`）；
     - 收藏星标自动切换到 `RadioService::toggle_favorite`；
     - 隐藏或禁用歌词、倍速、下载入口；保留音量、静音、音效 EQ/混响、睡眠定时器及频谱动画入口。
3. **日常工具联动（`crates/lx-music-core/src/application/commands.rs`）**：
   - `Ctrl+K` 全局命令面板支持检索收藏电台、最近电台及已同步的本地库电台，回车直接连播；支持快速执行「跳转到电台」「同步国内电台」。

### 8.2 Ratatui TUI 前端（`crates/lx-music-tui/`）

- 在 `Tab` 枚举新增第 8 个页签 `8 电台`（同步更新 `Tab::ALL: [Tab; 8]`、`handle_tab_key` 分发与全局数字键 `8` 绑定）；
- 交互与现有歌单/榜单保持一致：
  - `Tab` / `h` / `l` 在「顶部分类 → 左侧子分组 → 右侧电台列表」三栏间切换焦点；
  - `/` 进入页内搜索过滤，`Enter` 立即播放并切换电台上下文，`f` 收藏/取消收藏，`a` 打开新增自定义台输入弹窗，`s` 触发同步，`[` / `]` 翻页。电台页不走 `handle_song_action`（其中 `a` = 加入歌单、`l` = 稍后播放、`d` = 下载），需独立的 `handle_radio_key`，避免同键不同义的误触；
  - 底部播放状态栏显示 `[LIVE]` 徽章与 ICY 节目名；按 `6` 进入全屏歌词/特效视图时，柱状频谱、对称蝶翼、双轨波纹、音符矩阵与星环脉冲继续随电台音频流实时律动（歌词区显示电台名与 ICY 节目名）。

### 8.3 系统集成（MPRIS / OpenAPI）

- **Linux MPRIS（`services/mpris.rs`）**：读取 `NowPlayingSnapshot`，直播时上报 `CanSeek = false`、`Length = 0`，`Title` 为电台名、`Artist` 为 ICY 节目名或地区信息；`Next` / `Previous` 触发切台；`PlayPause` 触发断流/重连。注意当前实现在构建时静态声明 `.can_seek(true)`，需改为随 `ActiveMedia` 切换发送 `PropertiesChanged`；`LiveMeta` 事件也需订阅以更新 `Metadata`。
- **电源管理（`services/power.rs`）**：电台播放同样阻止系统睡眠；`Buffering` 不应触发释放，`LoadFailed` / 暂停（断流）时释放。
- **OpenAPI（`services/openapi.rs`）**：`/status` 响应补充 `is_live` 与 `live_title` 字段；`/next` `/prev` `/toggle` 透明适配当前 `ActiveMedia` 模式。

---

## 9. 模块目录规划与代码落点

```text
crates/lx-music-core/src/
├── radio/                       # 新增：无 UI 依赖的网络电台领域模块
│   ├── mod.rs                   # 模块导出与 RadioEvent 定义
│   ├── models.rs                # RadioStation, RadioCategory, SyncProgress, StreamCandidate
│   ├── api.rs                   # RadioBrowserClient (强制 IPv4, 镜像去重, 搜索/分页)
│   ├── classifier.rs            # 国内省份推断 + 26 个中文流派分类器 + 单元测试
│   ├── playlist.rs              # m3u / m3u8(HLS 探测) / pls / asx 解析 + 单元测试
│   ├── store.rs                 # RadioDb (独立惰性 radio.db) + 同步事务 / 收藏 / 最近 / 自定义
│   └── service.rs               # RadioService (OnceCell<Arc<RadioDb>>, 异步可取消同步)
├── player/
│   ├── stream/                  # 新增：直播管线（体量较大，按职责拆分）
│   │   ├── mod.rs               # LiveAudioSource + 代次/取消 + 候选回退与重连
│   │   ├── ring.rs              # 有界字节环形缓冲 + PCM 队列
│   │   ├── icy.rs               # HTTP 渐进流 + ICY 元数据剥离 + `ICY 200 OK` 回退
│   │   ├── hls.rs               # HLS 清单轮询 + 分片去重 + ID3 剥离
│   │   ├── ts.rs                # 轻量 MPEG-TS 音频解复用
│   │   └── decode.rs            # Symphonia 解码线程
│   ├── audio.rs                 # 扩展 AudioCmd::PlayLive，适配 RefreshFx / Seek / SetSpeed
│   └── mod.rs                   # 引入 ActiveMedia / NowPlayingSnapshot / play_radio，advance_playback 分支
├── application/
│   ├── navigation.rs            # 新增 Radio 导航状态（分类、选中分组、搜索词、页码）
│   ├── state.rs                 # 挂载 radio: RadioService，新增 AppEvent::RadioChanged
│   └── commands.rs              # Ctrl+K 命令面板接入电台检索与跳转
└── core/
    ├── models.rs                # Page 枚举新增 Page::Radio
    └── paths.rs                 # 新增 radio_db_path()

src/ui/
├── pages/radio.rs               # 新增：GTK4 电台页面（双栏浏览、在线搜台、同步进度、添加弹窗）
└── components/playbar.rs        # 适配直播态播放条（LIVE 标识、ICY 字幕、收藏绑定）

crates/lx-music-tui/src/
├── app.rs / app/radio.rs        # 新增：Tab::Radio 状态、按键路由与异步消息
└── ui.rs                        # 新增：电台面板与底部 LIVE 状态栏渲染
```

---

## 10. 分阶段实施路线与风险控制

### 分阶段落地计划

| 阶段 | 核心交付内容 | 里程碑验收标准 |
| :--- | :--- | :--- |
| **Phase 1：实时流内核与 MVP** | 1. `player/stream/`（HTTP 渐进流 + ICY 剥离 + 独立解码线程 `symphonia` MP3/AAC-LC/Vorbis/FLAC 解码 + `.m3u`/`.pls`/`.asx` 解析）<br>2. `Player` 引入 `ActiveMedia::Radio` 与 `NowPlayingSnapshot`<br>3. `radio/api.rs` + `radio/store.rs`（收藏/最近/自定义台）<br>4. GTK4 & TUI 上线全球在线搜台、收藏、最近、添加自定义台与直播播放条 | 可在 GTK4 与 TUI 中直接搜索并稳定播放主流 MP3/AAC 网络电台；ICY 歌名实时刷新；EQ/频谱特效正常工作；歌曲队列不受影响 |
| **Phase 2：离线资料库与国内 HLS** | 1. 移植 `radio/classifier.rs`（国内省份推断 + 26 流派）<br>2. 全量同步、仅更新国内、离线重分类（可取消、事务写库）<br>3. `player/stream/` 补齐 **HLS `.m3u8` 分片拉取 + 轻量 MPEG-TS 音频提取**<br>4. 接入 `Ctrl+K` 命令面板 | 离线状态下可按国内省份/国外国家/26 流派秒级切换浏览；主流国内 HLS 电台（央广/省级交通台等）可流畅出声 |
| **Phase 3：健壮性与迁移兼容** | 1. 断流自动重连与失效候选标记（页面温和提示）<br>2. 台标有界缓存（轻量模式自动关闭远程台标）<br>3. MPRIS / OpenAPI 直播态字段完善<br>4. 从 Shortwave 导入收藏/自定义台：`favorites.slib` 为 SWC1 私有二进制，不在 Rust 侧实现其解析，而是在 Shortwave 仓库提供一次性 Python 导出脚本（复用其 `disk_cache` 读取）输出 JSON / `.m3u`，由 `lx-music` 导入；`custom_<名称>` uuid 映射为 `custom:<uuid>`；同时支持通用 `.m3u` 导入 | 四场景（空闲/暂停/播放/托盘）基准无内存与唤醒退化；断网/弱网切台不卡死 UI 线程 |

### 关键风险与防退化措施

1. **国内电台编码与协议碎片化**：大量国内省市电台仅提供 HLS `.m3u8` + MPEG-TS（内嵌 AAC-ADTS），部分还依赖特定 HTTP User-Agent 与多级 302 跳转。因此 Phase 2 的 HLS 分片器与轻量 TS 解复用器是桌面端与 TUI 真正可用的关键，不可长期依赖系统外置解码库。
2. **断流被误判为曲目结束**：直播流没有固定结束点，任何缓冲欠载若直接返回 `Iterator::None`，都会导致 `rodio::Sink` 触发 `TrackEnded`。`LiveAudioSource` 必须在内部隔离网络抖动（短暂静音缓冲 + 有限次退避重连），仅在所有候选彻底不可达时报告 `LoadFailed`；`advance_playback` 对电台模式必须短路，不得落入歌曲队列的自动下一首/连续失败跳曲逻辑。
3. **音频回调被阻塞**：直播解码若发生在 cpal 回调线程，一次网络欠载就会拖慢整个混音器。解码线程 + PCM 队列的解耦是硬性要求，并需压测“拔网线 / 弱网”场景下 UI 与音频线程均不卡顿。
4. **编解码覆盖不足**：HE-AAC 仅能以 LC 核心层降质播放、Opus / LATM 不可播。应在 Phase 1 就对高点击量的国内台做编码抽样统计；若影响面大，再评估可选的外置解码器开关（见 Non-Goals），而不是在核心引入 C 依赖。
5. **测试与回归门禁**：
   - 在 `lx-music-core` 新增基于 `tiny_http`（已是现有依赖）本地 Mock Server 的离线集成测试，覆盖：ICY metadata 间隔剥离（含跨 `read` 边界与 GBK 标题）、`.m3u`/`.pls` 候选回退、HLS 序列号增量拉取与 ID3 剥离、TS 包音频提取、切台代次取消竞态、欠载时不触发 `TrackEnded`；`ICY 200 OK` 状态行可用裸 `TcpListener` 模拟；
   - 为 `classifier.rs` 与 `store.rs` 编写完整离线单测（省份推断边界、26 流派去重、全量同步保留自定义电台），全部纳入 `cargo test --locked -p lx-music-core -p lx-music-tui` 常规回归。


---

## 附录 A：审核修订记录

2026-12-07 对照当前代码（`crates/lx-music-core`、`crates/lx-music-tui`、`src/ui`）与 `D:\tmp\shortwave` 原型逐项核对后修订：

| 类别 | 原文问题 | 修订 |
| :--- | :--- | :--- |
| 事实错误 | 主库写作 `lx-music.db`、路径 `<data_dir>` | 实际为 `core::paths::db_path()` → `<app_dir>/lx.data.db`；`radio.db` 改为 `paths::radio_db_path()`，同目录、兼容 `portable/` |
| 事实错误 | 引用不存在的 `play_single` | 改为实际入口 `play_list` / `play_music` / `play_index` / `play_queue_item` / `AppState::play_from_list` |
| 事实错误 | 城市词典 “180+” | Shortwave `_CITY_TO_PROVINCE` 实为约 275 条 |
| 事实错误 | Symphonia 特性缺 `vorbis`/`wav`，含对流式无用的 `isomp4`；未说明已有依赖 | 固定 `symphonia 0.5`（与 lock 中 0.5.5 合并），特性改为 `mp3/aac/ogg/vorbis/flac/pcm/wav` |
| 事实错误 | TS 解复用声称支持 LATM AAC（`0x11`） | Symphonia 不支持 LATM，改为识别后判为不支持 |
| 架构缺陷 | Symphonia 直接在 `LiveAudioSource::next()` 中解码 | `next()` 运行在 cpal 回调内，阻塞读会卡死混音器；改为“解码线程 + 有界 PCM 队列 + 非阻塞取样” |
| 架构缺陷 | 未考虑 `RefreshFx` | 现有实现依赖 `loaded_path` 重开文件，直播下 EQ 开关会失效；补充直播分支 |
| 架构缺陷 | 未考虑 `advance_playback` / `MAX_CONSECUTIVE_ERRORS` | 电台源结束会落入“队列自动下一首/连续失败跳曲”；补充短路规则 |
| 架构缺陷 | 流请求未说明总超时 | `core/http.rs` 共享客户端带总超时，会截断无限流；改为专用客户端 `timeout(None)` + 看门狗 |
| 协议遗漏 | 未覆盖 `ICY 200 OK` 状态行、StreamTitle 编码 | 增加 `TcpStream` HTTP/1.0 回退与 UTF-8→GBK 解码回退 |
| 协议遗漏 | HLS packed audio 的 ID3 头、`DISCONTINUITY`、fMP4、加密 | 补充 ID3 剥离、解码器重建；明确 fMP4/SAMPLE-AES 不支持，AES-128 可选 |
| 协议遗漏 | 采样率/声道变化 | 补充 `current_frame_len()` 分段对齐要求（`UniformSourceIterator` 依赖） |
| 资源治理 | 全量同步把 3–5 万条电台全部缓存在内存 | 改为第二条写连接 + 暂存表分批写入，再单事务替换 |
| 资源治理 | `radio_context: Arc<[RadioStation]>` 复制整组 | 改为“查询描述 + 当前 uuid”，按 SQL 取相邻台 |
| 一致性 | “零常驻轮询”与 HLS 清单轮询、LIVE 计时矛盾 | 明确两项例外，均与播放绑定，且复用现有 `ui_tick` |
| 一致性 | “仅刷新国内”只合并不删除 | 改为单事务替换国内非自定义子集 |
| 一致性 | 自定义电台在五个分类中无归属 | 自定义台自动加入收藏（与 Shortwave 一致） |
| 一致性 | TUI `a` 与歌曲操作 `a`=加入歌单冲突；未提 `Tab::ALL` | 电台页使用独立 `handle_radio_key`，补充 `Tab::ALL: [Tab; 8]` 与 `8` 键 |
| 一致性 | MPRIS `CanSeek` 当前为静态 `true` | 补充按 `ActiveMedia` 动态 `PropertiesChanged`；补充 `power.rs` |
| 可执行性 | Shortwave `favorites.slib` 一键导入 | SWC1 为私有二进制，改为 Python 侧导出 JSON/M3U 后导入 |
| 其他 | `urljoin`（Python 术语）、“阻塞 `reqwest::Client`” | 改为 `Url::join`、`reqwest::blocking::Client`；补充 Radio Browser 要求的 UA 与 `ClientBuilder::resolve` |
