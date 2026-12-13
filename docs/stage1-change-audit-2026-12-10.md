# 阶段 1 工作区修改校验报告（2026-12-10）

> 校验范围：当前工作区全部 28 个已修改文件、12 个新增源码/文档/工作流文件及未跟踪杂项文件（覆盖播放诊断、电台线路偏好与状态、音频输出设备切换、本地 ReplayGain、智能歌单、统一备份与恢复、天青色主题与界面调整、`.github/workflows/tests.yml`）。
> 校验原则：**只检不改**，本轮仅输出校验结论与后续修复清单，未改动任何源码、测试或配置文件。

## 总体结论

**不建议直接原样提交或发版。**

工作区代码可正常通过全量编译检查与离线 Node/Python 回归脚本，但静态审计与工具检查共发现 **2 项 P0 缺陷、4 项 P1 问题、4 项 P2 工程卫生/CI/文档问题**；同时受限于当前非交互 Windows 终端的进程初始化错误（`0xc0000142`），Rust 运行态单测、GTK 视觉回归及四场景性能基线尚未完成实测，需要在本地正常终端补跑验收。

---

## 一、已执行校验项与结果

| 校验项 | 执行命令 / 范围 | 结果 | 说明与备注 |
| :--- | :--- | :--- | :--- |
| 全量编译检查 | `pwsh ./scripts/verify-interface.ps1 -Stage check`（`cargo check --offline --locked --all-targets`） | **通过** | `lx-music-core`、`lx-music-tui`、`lx-music-gtk` 全目标编译 0 错误 |
| 宿主 Shim 离线回归 | `node scripts/test-bootstrap.mjs` | **通过** | 全部检查通过（退出码 0） |
| 数据库迁移回归 | `python scripts/test-db-migration.py` | **通过** | 2/2 用例通过（退出码 0） |
| CSS 主题占位符校验 | 静态比对 `src/ui/theme.rs` 与 `src/ui/theme/interface.css` 中的 `@TOKEN@` | **通过** | 所有 CSS 占位符与替换键 100% 匹配，无漏替换或冗余替换 |
| Rust 代码格式检查 | `cargo fmt --all -- --check` | **未通过** | 6 个文件格式不合规（见 P2-8） |
| Markdown 断链扫描 | 扫描 `README.md` 与 `docs/*.md` 相对路径链接 | **未通过** | 检出 8 处断链（见 P2-10） |
| Core / TUI / GTK 测试运行 | `cargo test --locked -p lx-music-core -p lx-music-tui --all-targets` / `-Stage theme` | **运行受限** | 编译成功，但当前非交互终端执行测试 exe 均报 `0xc0000142 (STATUS_DLL_INIT_FAILED)`，非代码编译问题，待本地正常终端或 CI 补跑 |
| `cargo clippy` 静态检查 | `cargo clippy --offline --locked --workspace --all-targets` | **未运行** | 本机 `stable-x86_64-pc-windows-gnu` 未安装 `cargo-clippy.exe` |
| 四场景性能与实机设备验收 | `bench-lightweight.ps1` / `profile-playback.py` / 声卡热插拔 | **待完成** | 需结合本轮修改在本地实机环境补齐 |

---

## 二、P0 问题（架构红线退化 / 性能缺陷 — 提交前必须修复）

### 1. 音频线程在暂停状态下退化为 250ms 持续轮询并误触发设备重载

- **位置**：`crates/lx-music-core/src/player/audio.rs`（L162–L170、L256–L290、L302–L306、L317–L327）
- **问题描述**：
  1. 循环内对超时与设备巡检仅判断了 `if sink.is_some()`，未区分播放态与暂停态（`!s.is_paused()`）。L321–L327 将 `timeout` 强制钳制为 `<= 250ms`，直接覆盖了 L318 原先专门按 `sink.as_ref().is_some_and(|s| !s.is_paused())` 计算的 `sleep_timer.receive_timeout(...)`，导致**暂停静置零唤醒**红线退化为每 250ms 唤醒一次并重复执行 `output.suspend()`（L302–L306）。
  2. 暂停状态下每 2 秒仍会触发 L258–L278 的系统设备枚举（`Player::output_devices()` 与 `default_output_device()`）；当用户处于暂停态插拔耳机导致系统默认设备变更时，会直接触发 `p.default_output_changed(generation)` → `reopen_output_locked()` → `load_at_locked()`，导致音频设备在暂停态被重新打开并重新解码音频文件。
  3. 兜底分支 `OutputStream::try_from_device(&device)`（L162–L170）没有传入并挂载 `failed: Arc<AtomicBool>` 断连回调，走兜底输出流时无法及时感知设备异常断开。
- **建议修复方向**：
  - 仅在活跃播放态（`sink.as_ref().is_some_and(|s| !s.is_paused())`）下启用 250ms 超时与 2 秒设备状态检查；暂停态保持原有无额外轮询的阻塞等待，待用户恢复播放时再校验输出设备是否变化或失效。
  - 排查并统一兜底输出流与调优输出流的异常断开通知机制。

### 2. 智能歌单 `smart_songs` 存在 N+1 查询且缺少 `id` 索引（大曲库 O(N×M) 退化）

- **位置**：`crates/lx-music-core/src/core/db/smart.rs`（L234–L273）与 `crates/lx-music-core/src/core/db.rs`（L81–L95、L167）
- **问题描述**：
  - `my_list_music_info` 表主键为 `(list_id, id)`，现有索引只有 `idx_music_list ON my_list_music_info(list_id)`（`db.rs` L167），**缺少以 `id` 为前导列的索引**。
  - `smart_songs` 在遍历主查询结果的 Rust 循环内，对每首候选歌曲逐条执行 `SELECT ... FROM my_list_music_info WHERE id=?1 ORDER BY (source='local') DESC, list_id LIMIT 1`（`smart.rs` L254–L255）。在曲库规模较大且开启 `local_only` 或设置了较多屏蔽规则时，需要扫描超过 500 个候选并触发数百至数千次 `my_list_music_info` 全表扫描。
- **建议修复方向**：
  - 在 `db.rs` 建表/建索引阶段增加 `CREATE INDEX IF NOT EXISTS idx_music_id ON my_list_music_info(id);`（或覆盖排序条件的联合索引 `(id, source, list_id)`）。
  - 评估在主 SQL 中通过关联/窗口函数一次性返回首选曲库元数据，消除 Rust 侧逐条查询的 N+1 往返。

---

## 三、P1 问题（边界缺陷、竞态与高影响视觉变更 — 建议合入前处理）

### 3. 统一备份恢复 `restore_backup` 存在双次写盘、锁释放窗口竞态与校验边界缺失

- **位置**：`crates/lx-music-core/src/application/backup.rs`（L364–L404）、`crates/lx-music-core/src/core/db/backup.rs`（L127–L158）、`crates/lx-music-core/src/core/settings.rs`（L502–L505）
- **问题描述**：
  1. **双次写盘与锁窗口竞态**：`restore_backup` 在 `restore_data_backup_with` 内部调用 `self.settings_file.save(&settings)` 后于 L390 `drop(serial)` 释放 `persist_lock`，紧接着在 L391 调用 `self.apply_settings(settings)` 再次加锁并写盘。在释放到重新加锁的窗口期内，若后台防抖线程触发 `flush_settings()` → `settings_snapshot()`，此时 `player` 尚未同步新音量/播放模式/静音状态，导航也尚未更新，可能把旧状态短暂写回 `settings.json`；且正常路径不必要地写入两次磁盘。
  2. **失败回滚无条件写盘**：当 `restore_data_backup_with` 在 `settings_file.save` 之前或因 `settings.json` 被锁失败时，L371–L372 仍会无条件尝试写入电台文件与 `settings.json` 进行回滚，可能产生多余 I/O 或掩盖原始错误上下文。
  3. **校验边界缺口**：`DatabaseBackup::validate()`（`db/backup.rs` L127–L158）校验了 `manual_lyric:*` 与 `smart_playlist_rules`，但未校验 `radio_route:*` 的值长度/URL 合法性，也未限制 `dislikes.len()` 与 `lyrics_and_rules.len()` 上限；`Settings::validate()`（`settings.rs` L502–L505）未校验 `output_device` 的长度上限。
- **建议修复方向**：
  - 将“仅更新内存/Player/导航状态”的逻辑从 `apply_settings` 拆出，与 `restore_data_backup_with` 放在同一把 `persist_lock` 临界区内完成并清除 `persist_dirty`，避免双次写盘与防抖回写竞态。
  - 按需执行外部存储回滚，并补齐 `radio_route:*`、`dislikes`、`lyrics_and_rules` 和 `output_device` 校验边界。

### 4. 直播流 `run_live_pipeline` 在主动取消时仍先上报 `"连接中断"`

- **位置**：`crates/lx-music-core/src/player/stream.rs`（L507–L512）
- **问题描述**：L507 `(callbacks.on_route)(index, reconnects + 1, "连接中断");` 写在 `match result` 之前，导致用户在正常切台、暂停或退出（返回 `Ok(StreamExit::Cancelled)`）时，诊断与线路状态中仍会先记录一次“连接中断”。
- **建议修复方向**：将 `"连接中断"` 上报移入 `Ok(StreamExit::EndedAfterAudio)` 与 `Err(err)` 分支，取消路径不再上报中断。

### 5. 工具命令面板细节不一致

- **位置**：`crates/lx-music-core/src/application/commands/features.rs`（L319–L368）
- **问题描述**：
  1. `Action::ExportDiagnostics`（L323）输出文件名为 `playback-{now_ms}.json`，未像备份文件（`backup.rs` L335–L339）那样附加 UUID，连续快速导出时可能覆盖同一毫秒的文件。
  2. `Action::PlaySmart`（L358）与 `Action::SaveSmart`（L364）在重新查询 `smart_songs` 前未像 `Request::Smart`（L250）那样调用 `state.player.flush_listening_history()`，在快速点击播放/保存快照时可能漏掉当前播放会话的刚需刷盘记录。
- **建议修复方向**：诊断文件名补充短 UUID（或自增后缀）；在执行 `PlaySmart` / `SaveSmart` 前补齐 `flush_listening_history()`。

### 6. UI 视觉/主题高影响变更待截图与设计确认

- **位置**：
  - `src/ui/theme.rs` L407：`TYPE_BOOST` 由 `1.12` 上调至 `1.25`（全局字体整体放大约 11.6%）并改用整数像素取整。
  - `src/ui/desktop_lyric.rs` L275：桌面歌词底色由半透明黑 `rgba(0.0, 0.0, 0.0, 0.35)` 改为硬编码天青深色 `rgba(0.078, 0.169, 0.161, 0.90)`。
  - `crates/lx-music-tui/src/theme.rs`：将原 `nordic_mist_slate`（星雾灰蓝）的配色与显示名直接改为深绿色「夜林薄荷 · 柔和深绿」，新增 `tianqing` / `tianqing_dark`。
  - `crates/lx-music-core/src/core/settings.rs` L260–L274：默认主题与桌面歌词默认颜色切换为天青色系。
- **建议确认**：
  - 跑通 `verify-interface.ps1 -Stage ui` 后逐张检查 `820` / `980` / `1280` 宽度截图，确认字号放大 11.6% 后表格行、按钮胶囊及设置项无截断或换行溢出。
  - 确认桌面歌词硬编码 90% 不透明天青底色在用户切换樱花/冰川蓝/橙红等非天青主题时是否符合视觉预期（或改为随主题/设置可配）。

---

## 四、P2 问题（仓库卫生、CI 门禁与文档断链 — 阶段 1 发版前必须收口）

### 7. 未跟踪杂项与无关脚本风险

- **检出内容**：
  - `loop_atomcode_login.py`（3,639 字节）：本地自动化辅助脚本，与本项目无关，**严禁误提交**。
  - `.atomcode/`、`.security/`：本地工具目录，当前未在 `.gitignore` 中配置忽略。
  - `docs/ui-preview/LX-Music-new.html`（220,814 字节）：未跟踪的新版界面原型，需明确是替换 `docs/ui-preview/index.html`、作为新参考归档，还是清理出工作区。

### 8. 代码格式未通过 `rustfmt` 与 CRLF 换行警告

- **`cargo fmt --all -- --check` 失败文件（共 6 个）**：
  - `build.rs`
  - `crates/lx-music-core/src/application/backup.rs`
  - `crates/lx-music-core/src/core/db/smart.rs`
  - `crates/lx-music-core/src/core/db.rs`
  - `crates/lx-music-core/src/player/control_tests.rs`
  - `crates/lx-music-tui/src/widgets.rs`
- **CRLF/LF 混用警告（4 个文件）**：`crates/lx-music-core/src/radio/user.rs`、`src/ui/components/queue_drawer.rs`、`src/ui/theme.rs`、`src/ui/theme/interface.css`。建议新增 `.gitattributes` 统一源码与脚本的换行符策略。

### 9. CI 门禁覆盖不足与禁用工作流残留

- **位置**：`.github/workflows/tests.yml`、`.github/workflows/ci.yml.disabled`
- **问题描述**：
  - 新增的 `tests.yml` 仅执行 `lx-music-core` 与 `lx-music-tui` 测试，尚未纳入 `cargo fmt --check`、`cargo clippy`、`node scripts/test-bootstrap.mjs`、`python3 scripts/test-db-migration.py`，也未恢复 Linux `xvfb-run` 下的 GTK 编译与界面集成测试。
  - 仓库仍残留 `.github/workflows/ci.yml.disabled`（内含旧产物名 `lx-music-gtk-linux-x64.tar.gz`），建议合并所需检查步骤到 `tests.yml` 后清理该禁用文件。

### 10. 文档断链（8 处）与旧路线图基线滞后

- **断链清单**：
  - `README.md`（3 处）：`lightweight_feature_roadmap.md`、`docs/linux-performance-2026-11-27.md`、`docs/productivity-features-2026-12-07.md`（正文亦引用了同批不存在的日期归档文档）。
  - `docs/long-term-feature-roadmap.md`（5 处）：`product-analysis-and-roadmap.md`（出现 2 处）、`../lightweight_feature_roadmap.md`、`roadmap-code-review-2026-12-07.md`、`productivity-features-2026-12-07.md`。
- **同步建议**：清理或更正指向已删除/未创建文档的链接，并按当前实际已落地的模块（`M3U`、内嵌封面、手动歌词、命令面板、ReplayGain、输出设备、智能歌单、统一备份）同步更新路线图中的“当前状态”。

---

## 五、建议的修复顺序、提交拆分与验收清单

### 建议修复顺序
1. **先修 P0（1, 2）**：恢复音频线程暂停零唤醒语义并补齐 `idx_music_id` 索引。
2. **再修 P1（3–5）与确认（6）**：消除 `restore_backup` 双写盘与锁窗口竞态、补齐校验边界、修正 `stream.rs` 取消阶段上报与 `features.rs` 细节，并通过视觉截图确认主题与字号缩放效果。
3. **最后收口 P2（7–10）**：清理 `loop_atomcode_login.py` 等杂项、完善 `.gitignore` 与 `.gitattributes`、运行 `cargo fmt`、补全 `.github/workflows/tests.yml` 门禁并修复 8 处文档断链。

### 建议分拆提交（Commit Plan）
1. `feat(player): add playback diagnostics, route selection, device switching and ReplayGain`（含 `audio.rs`、`devices.rs`、`diagnostics.rs`、`replaygain.rs`、`stream.rs`、`control_tests.rs`、`test_support.rs` 等）
2. `feat(core): add smart playlists and unified backup/restore`（含 `db/smart.rs`、`db/backup.rs`、`application/backup.rs`、`commands/features.rs`、`radio/*` 等）
3. `feat(ui,theme): introduce tianqing palette and wire playback/backup tools`（含 `build.rs`、`settings.rs`、`src/ui/*`、`crates/lx-music-tui/src/theme.rs`、`tests/*`）
4. `chore(ci,docs): enable workspace checks, format files and fix doc links`（含 `.github/workflows/tests.yml`、`.gitignore`/`.gitattributes`、`docs/*`、`README.md`）

### 阶段 1 发版前本地必跑验收命令
```powershell
# 1. 格式与静态检查
cargo fmt --all -- --check
cargo clippy --workspace --all-targets

# 2. 核心、TUI 与脚本回归
cargo test --locked -p lx-music-core -p lx-music-tui --all-targets
node scripts/test-bootstrap.mjs
python scripts/test-db-migration.py

# 3. GTK4 主题、界面截图与构建验证（需正常桌面会话 + MSYS2 GTK4）
pwsh ./scripts/verify-interface.ps1 -Stage theme
pwsh ./scripts/verify-interface.ps1 -Stage ui
pwsh ./scripts/verify-interface.ps1 -Stage build

# 4. 四场景性能基线与实机设备测试
pwsh ./scripts/bench-lightweight.ps1
# 以及 Linux/Windows 实机验证：空闲 / 暂停 / 播放 / 最小化托盘 + 声卡/蓝牙热切换与拔插
```
