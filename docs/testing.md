# 测试与回归

核心与终端前端的常规回归命令：

```sh
cargo test --locked -p lx-music-core -p lx-music-tui --all-targets
```

推送任意标签到 GitHub 都会触发 [`tests` 工作流](../.github/workflows/tests.yml)。直接推送分支不会触发测试，但向已有 PR 的源分支追加提交时，PR 更新仍会触发检查。也可以手动运行测试（`workflow_dispatch`）。推送 `v*` 标签时，还会触发独立的 `release` 工作流。

Linux 作业在 Xvfb 和 Openbox 下运行完整工作区测试，另检查格式、Clippy、数据库迁移、JS 桥接与打包。Windows GNU 作业运行核心和 TUI 测试。核心播放测试无需声卡、真实电台或 GTK 显示环境。GTK 集成测试需要显示环境，窗口最大化测试还需要窗口管理器。

Windows 的默认临时目录不可写或 SQLite 无法建库时，可在当前 PowerShell 会话设置独立目录：

```powershell
$env:TEMP = Join-Path (Get-Location) 'target/test-tmp'
$env:TMP = $env:TEMP
New-Item -ItemType Directory -Force -Path $env:TEMP | Out-Null
cargo test --locked -p lx-music-core -p lx-music-tui --all-targets
```

桌面完整回归使用 `cargo test --locked --workspace --all-targets`。Windows 还需将本机 GTK4 的 bin 加入 PATH，设置对应的 PKG_CONFIG 和 PKG_CONFIG_PATH；Linux GTK 测试中的窗口最大化需要窗口管理器，可使用 `xvfb-run -a bash -c 'openbox --sm-disable & sleep 1; cargo test --locked --workspace --all-targets'`。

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

## 下载、恢复和大列表

- `core::db::backup` 在恢复前快照回调中使用第二个 SQLite 连接尝试写入，验证写锁覆盖快照和替换，快照失败时不改数据库和提交标记。
- `player::download` 使用临时数据库和本地 WAV，验证损坏历史、整批损坏的等待任务、空闲唤醒和单任务歌词重试。`core::db` 另测进度去重、暂停和删除后的迟到写入。
- GTK 的 `tests/search_input.rs` 验证进度连续变化后原进度条更新到 75%，移除任务后控件解绑。TUI 测试覆盖进度与异步读取交错、同 ID 切榜、翻页失败、内置歌单、连续跳转和可见区收藏缓存失效。
- 本地巡检回归在第 100 首的分页边界放入同 ID 不同路径的记录，检查跨歌单去重和并发删除后的下一页。完整歌单另测缺少排序记录、负序号和重号下的顺序与元数据。

## 本地音乐与窗口

- `player::local` 用临时目录检查多层文件夹、大小写扩展名、损坏文件和 FLAC 音质。`application::state` 检查后台导入完成后仍停留在用户选中的页面和歌单，并验证同批重复、跨歌单导入、重新定位及文件替换时的统计。
- `core::db` 用 4500 条本地记录验证旧库迁移后的歌曲顺序、续播位置、歌词偏移和 2 MiB 同步上限。另测事务回滚和重试、旧版歌单 JSON、同步快照与统一备份的归类，以及拒绝向“本地歌曲”写入无本地路径的条目。
- `tests/search_input.rs` 检查文件过滤器的大小写匹配、侧栏入口、窄窗口大字体下的导入和批量按钮、歌曲总数、最大化及迷你模式切换，并验证选择 900 × 600 档位后重建窗口能恢复尺寸。`tests/interface_design.rs` 在 820 × 540 到 980 × 670 的多个窗口档位下检查首行歌单封面和说明区域，覆盖字号 20 和 32。

使用说明见 [播放与数据工具](playback-tools.md)。
