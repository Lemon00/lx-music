# 测试与回归

核心与终端前端的常规回归命令：

```sh
cargo test --locked -p lx-music-core -p lx-music-tui --all-targets
```

[`tests` 工作流](../.github/workflows/tests.yml) 只响应 `pull_request` 和手动运行（`workflow_dispatch`）。直接推送分支或标签不会触发测试。向已有 PR 的源分支追加提交时，PR 更新仍会触发检查。推送 `v*` 标签时，独立的 `release` 工作流照常运行。

Linux 作业在 Xvfb 和 Openbox 下运行完整工作区测试，另检查格式、Clippy、数据库迁移、JS 桥接与打包。Windows GNU 作业运行核心和 TUI 测试。核心播放测试无需声卡、真实电台或 GTK 显示环境。GTK 集成测试需要显示环境，窗口最大化测试还需要窗口管理器。

Windows 的默认临时目录不可写或 SQLite 无法建库时，可在当前 PowerShell 会话设置独立目录：

```powershell
$env:TEMP = Join-Path (Get-Location) 'target/test-tmp'
$env:TMP = $env:TEMP
New-Item -ItemType Directory -Force -Path $env:TEMP | Out-Null
cargo test --locked -p lx-music-core -p lx-music-tui --all-targets
```

桌面完整回归使用 `cargo test --locked --workspace --all-targets`。Windows 还需将本机 GTK4 的 bin 加入 PATH，设置对应的 PKG_CONFIG 和 PKG_CONFIG_PATH；Linux GTK 测试中的窗口最大化需要窗口管理器，可使用 `xvfb-run -a bash -c 'openbox --sm-disable & sleep 1; cargo test --locked --workspace --all-targets'`。

## 文件夹与歌单离线基准

```sh
cargo test --locked -p lx-music-core --profile release-fast --lib folder_scan_benchmark -- --ignored --nocapture
cargo test --locked -p lx-music-core --profile release-fast --lib local_memory_benchmark -- --ignored --nocapture
cargo test --locked -p lx-music-core --profile release-fast --lib library_queue_benchmark -- --ignored --nocapture
cargo test --locked -p lx-music-core --lib populated_folder_benchmark -- --ignored --nocapture
```

第一项在测试临时目录创建 1 万个合成 WAVE 文件，检查普通更新的标签读取次数、首次扫描和取消耗时。第二项仅在 Linux 使用 `/proc/self/smaps_rollup` 读取 1 万、5 万首模拟本地歌单加载和暂停恢复前后的进程 RSS/PSS。第三项测分页和队列操作。第四项仅在 Linux 运行，以 Debug 构建对照 5 万首存量库有无排序索引时的写入、查询计划及索引空间，并测量目录迁移、峰值内存和取消延迟。不要去掉测试名称运行所有忽略项，以免触发真实平台联网测试。合成测试不代表真实磁盘、声卡和目标机长时间采样结果。

## 队列饱和与恢复

播放、GTK 公共页面加载和 TUI 的饱和回归在独立子进程中占满两个线程池及队列，通过真实入口验证拒绝后退出加载状态、允许重试、保留歌曲与进度、忽略旧请求。进程超时会终止子进程，不会堵住测试进程。测试先在旧实现上确认了歌曲加载卡住的失败，再验证修复。

歌曲的调度失败不会进入坏曲目自动跳过策略；切换音频设备时遇到饱和也保持可重试的暂停状态。GTK 页面通过正常结果通道显示错误，缓存清理、同步、保存队列及工具面板会恢复操作控件；用户操作被拒绝会显示繁忙提示。封面等可选任务仍允许丢弃。

迁移测试验证旧库升级失败时 schema、版本号和旧数据同时回滚，移除故障后可重复升级，并拒绝打开更新版本的数据库。备份恢复测试覆盖未提交日志的启动补偿与已提交日志的清理；这不等于真实断电或逐阶段强制结束进程实验。

## 播放控制测试

```sh
cargo test --locked -p lx-music-core --lib player::control_tests
```

`crates/lx-music-core/src/player/control_tests.rs` 通过界面、快捷键和远程控制实际使用的 `toggle()`、`pause()`、`resume()`、`stop()` 等公开入口验证行为。音频设备由命令通道替代，电台地址通过可控解析回调提供；本机临时 HTTP 服务返回音频，继续走实际的流解码和播放确认逻辑。

覆盖播放中、连接中、暂停、停止、失败、流结束后的状态转换，以及连续点击、并发点击、切台、退出和迟到的异步结果。断言同时检查播放状态、音频命令、事件、请求代次和歌曲队列。普通歌曲的暂停/恢复另有对照测试，避免把电台断开重连的行为误用于歌曲。

这类控制测试通过 `test_support::with_deadlock_timeout` 在独立子进程中运行，10 秒内未完成即终止子进程并报告失败。超时覆盖整个测试和析构过程，防止出现“测试已超时，但清理时再次等待同一把锁”的挂起。解析、音频确认等同步点使用有界通道等待，避免依赖任意延时猜测线程是否完成。

新增播放行为时，应通过实际调用入口覆盖对应的媒体类型与状态，不能只测试内部辅助函数或直接修改状态来代表操作成功。修复死锁时，先在旧实现上运行回归用例，确认其明确失败，再验证修复后的结果。

## 播放工具与用户数据

`player::control_tests` 还覆盖暂停歌曲切换输出后的进度、音频迟到确认、暂停电台更换线路及设备、旧线路回调、成功线路优先级。`player::stream` 使用本地 HTTP 服务验证首线路失败后的真实解码与备用线路连接状态。

`player::replaygain` 验证标签缺失、专辑回退、非法数值和峰值限制；`player::diagnostics` 验证记录数量上限与导出脱敏；`player::devices` 验证断连后的暂停、进度和旧设备错误隔离。音频命令测试不等于真实声卡测试，发布前仍需验证声卡/蓝牙设备的切换与拔插。

`core::db::smart` 验证时间窗口、收藏过滤、去重和规则保存；`core::db::backup` 验证整笔回滚、歌词与偏移及迟到历史写入隔离；`application::state::backup` 通过真实设置文件、电台存储和工具命令验证备份往返、恢复前快照、文件被替换后的预览一致性及写入失败；`radio::store` 验证缺少原目录时收藏仍可恢复、损坏文件不覆盖当前数据。

### 电台边界回归

```sh
cargo test --locked --offline -p lx-music-core --lib -- radio:: player::stream::
cargo test --locked --offline -p lx-music-core --lib audit_blocking_live_timeout -- --ignored --nocapture
```

- 使用本机 HTTP 和临时目录验证单线路慢起播、清单与主线路顺序、取消后不再跟随重定向，以及 8 个静默连接在对端断开前归还名额。第二条命令单独验证持续有数据的连接可超过 12 秒，停滞读取则超时。
- HLS 同时检查正文长度、实际交付的音频前缀与游标。未请求范围时拒绝 206 或携带 `Content-Range` 的正文；显式字节范围必须匹配。另测断流恢复、缺片跳过和欠载后的声道顺序。
- 电台库测试覆盖分页、在线搜索与本地库隔离、收藏提交顺序、取消后的 `CURRENT`、`user.bin`、残留目录文件和重新打开后的收藏。

## 下载、恢复和大列表

- `core::db::backup` 在恢复前快照回调中使用第二个 SQLite 连接尝试写入，验证写锁覆盖快照和替换，快照失败时不改数据库和提交标记。
- `player::download` 使用临时数据库和本地 WAV，验证损坏历史、整批损坏的等待任务、空闲唤醒和单任务歌词重试。`core::db` 另测进度去重、暂停和删除后的迟到写入。
- GTK 的 `tests/search_input.rs` 验证进度连续变化后原进度条更新到 75%，移除任务后控件解绑。TUI 测试覆盖进度与异步读取交错、同 ID 切榜、翻页失败、内置歌单、连续跳转和可见区收藏缓存失效。
- 本地巡检回归在第 100 首的分页边界放入同 ID 不同路径的记录，检查跨歌单去重和并发删除后的下一页。完整歌单另测缺少排序记录、负序号和重号下的顺序与元数据。

## 本地音乐与窗口

- `application::relink` 区分仅查路径和核对指纹，验证原路径不占用 5 个候选名额、超限提示和确认时重新校验。`core::db::folders` 用 SQLite 触发器记录索引写入次数，并分别检查无变化、仅时间戳变动和补标签。
- `player::resource` 覆盖替换文件后旧队列、备份恢复的无指纹收藏及等价路径的错播防护；重新定位后检查最终播放文件、歌词与偏移。
- `player::resource::restored_paths` 验证旧备份中带 `./` 的曲库路径不会导致无指纹收藏错播或重扫重复入库。`core::db::folders` 另测扫描根目录之前的 `./`、重复分隔符、增量跳读、替换确认和 Windows 非 ASCII 大小写匹配。Windows 路径查询在各平台用 SQLite 验证，真实文件路径另在 Windows 测试。
- `player::local` 用临时目录检查多层文件夹、大小写扩展名、损坏文件和 FLAC 音质。`application::state` 检查后台导入完成后仍停留在用户选中的页面和歌单。
- `core::db` 用 4500 条本地记录验证旧库迁移后的歌曲顺序、续播位置、歌词偏移和 2 MiB 同步上限。另测事务回滚和重试、旧版歌单 JSON、同步快照与统一备份的归类，以及拒绝向“本地歌曲”写入无本地路径的条目。
- `tests/search_input.rs` 检查侧栏入口、文件夹按钮、最大化及迷你模式切换，并验证选择 900 × 600 档位后重建窗口能恢复尺寸。`tests/interface_design.rs` 检查 980 × 670 和 820 × 540 窗口中首行歌单封面的显示范围。

使用说明见 [播放与数据工具](playback-tools.md)。
