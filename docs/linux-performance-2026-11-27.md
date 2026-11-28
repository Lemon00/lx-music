# Linux 内存与本地播放验证（2026-11-27）

本轮保留 Linux 分配器的小幅调整及音频混音优化。Linux 播放 PSS 从 58.71 MiB 到 58.18 MiB，减少约 0.53 MiB（0.9%）；没有得到大幅降低 Linux 内存的结果。Windows 本地离线解码/混音基准中位耗时减少 30.5%，这是处理环节的收益，不能等同于整个播放器 CPU 降低 30.5%。

按用户要求，功能验证和 CPU 对照在 Windows 本地进行，`10.2.2.24` 用于 Linux 内存采样。用户澄清分工前已在 Linux 做过编译及功能检查；澄清后未继续在那里安排 CPU 基准或功能测试。

## 修改及保留理由

- `src/core/mem.rs`：Linux GNU 启动时将 glibc arena 数上限设为 2，减少工作线程退出后的堆保留。若用户设置了 `MALLOC_ARENA_MAX` 或 `GLIBC_TUNABLES` 中的 `glibc.malloc.arena_max`，保留用户选择。它不限制程序可用内存；大量并发分配场景仍可能有锁竞争，本次播放测试不代表这类负载。
- `src/player/audio_mixer.rs`：在音频回调开始时接收新队列、结束时移除已结束队列；单队列直接输出，多个队列仍可混合，支持暂停中的音效重建和定位。原混音器每个采样都会搬移活动源列表。Rodio 默认设备回退仍使用原实现。
- `scripts/profile-playback.py`：修正 Linux 内存统计，分别记录 RSS、USS、PSS、匿名常驻页与 swap，保存各阶段的 `smaps`。不再把 VMS 当成私有内存，也不将预留线程栈视为实际占用。
- `examples/playback_profile.rs`：等待 GTK 界面初始化后开始采样；持续检查播放状态与时钟，避免把意外暂停混入播放 CPU。自动测试使用独立窗口标题，并禁用本地快捷键和键盘焦点。

此前完成的暂停挂起输出、停止/结束释放输出、关闭音效直通播放、减少设置复制和 QuickJS 等待轮询仍保留。此前的 Windows Direct3D 内存优化单独记录在 `playback-performance-2026-11-27.md`，其约 70 MiB 的收益不能套到 Linux。

## Linux 内存实测

环境：`10.2.2.24`，Ubuntu / Linux 6.14，GTK 4.14.5，6 个逻辑核，约 12 GiB 内存，XRDP 的真实 Xorg `:11`，Cairo。使用 `release-fast` 构建、空便携数据、同一首约 130 秒的《夜的钢琴曲五》缓存，固定为本地曲目，避免封面和歌词网络请求影响对照；仍导入未经修改的星海 v3.2.22。

每秒采样，排除每个阶段前 7 秒。对照为 `target/linux-profile-20261127/before-repeat/metrics.json` 与 `controlled-final/metrics.json`。数值是有限时段的均值，机器上其他进程对共享页的映射会影响 PSS/USS。

| 阶段 | USS 前 → 后（MiB） | PSS 前 → 后（MiB） | RSS 前 → 后（MiB） |
| --- | --- | --- | --- |
| 导入后待机 | 43.38 → 42.94 | 47.37 → 46.94 | 64.27 → 63.85 |
| 播放 | 52.70 → 52.19 | 58.71 → 58.18 | 78.91 → 78.34 |
| 暂停 | 52.82 → 52.32 | 58.82 → 58.30 | 79.02 → 78.45 |
| 恢复播放 | 52.82 → 52.32 | 58.83 → 58.30 | 79.03 → 78.45 |
| 停止 | 52.28 → 51.79 | 57.96 → 57.44 | 77.48 → 76.91 |
| 自然结束 | 52.50 → 52.02 | 58.12 → 57.61 | 77.50 → 76.95 |

播放匿名常驻内存从 20.59 MiB 到 20.13 MiB。早期单独设置 arena 的试验曾下降约 4 MiB，后续对照未重现这个幅度，因此不用它作为最终收益，也不能将整个差额单独归因于 arena 设置。

修改后播放阶段的 PSS 映射中：主堆约 13.83 MiB、其它匿名映射 3.30 MiB、程序映射 10.29 MiB、GTK 6.80 MiB、Noto CJK 常规及粗体共 9.80 MiB、librsvg 3.24 MiB、X 共享缓冲 1.43 MiB。映射占用不等同于泄漏；继续大幅减少需要改变字体、界面或依赖策略，本轮未牺牲中文显示和现有功能。

独立构建及数据位于远端 `/home/wq/code/lx-music-gtk-profile-20261127`，该目录的 `target` 链接至 `/tmp/lx-music-gtk-profile-target-20261127`。原 `/home/wq/code/lx-music-gtk` 的未提交代码和构建保持原状。

## 本地 CPU 基准与验证边界

Windows 本地使用同一缓存音频、双声道 48 kHz、4096 个采样一块，每轮解码 120 秒音频，以交替顺序运行新旧混音器六组。原始数据在 `target/local-profile-20261127/mixer-bench.csv`；可复现程序为 `examples/audio_mixer_bench.rs`。

| 实现 | 中位耗时（秒） |
| --- | --- |
| Rodio 动态混音器 | 0.893188 |
| 按回调分块混音 | 0.620686 |

六组结果均减少耗时且输出校验和相同；中位耗时减少 30.5%。按 120 秒音频折算约节省 0.23 个百分点的单核处理时间，但离线连续计算没有真实设备等待、界面刷新和系统调度，因此该折算仅解释量级，不作为整机 CPU 实测。专门的单元测试还逐采样比较单/双声道、重采样、混音及延后加入的源，并检查暂停、恢复、销毁队列后的静音。

最初 Windows 窗口测量发现播放阶段提前暂停，其中原版还在音效恢复断言失败。用户随后确认手动暂停了有声测试，并要求后续静音。原始 `after/portable/result.json` 虽返回成功，不能证明其 32 秒测量区间持续播放；`before`、`after` 的整机 CPU 对照已作废。加强断言后的 `verified`、`verified2` 正确报告播放中断，防止低占用误报为优化收益。目前不据这些数据宣称整机 CPU 有确定下降。后续自动测试默认音量为 0，仍完整解码、混音并向设备输出。

最终库测试在 Windows 本地为 165 通过、1 忽略。Linux 较早一版为 166 通过、1 忽略；最终混音实现另外有 2 项定向测试通过，最终 Linux 固定资源测量的控制流程返回 `ok: true`。忽略项为项目原有外部联网测试。

最终 Windows 静音实测 `target/local-profile-20261127/silent-final/portable/result.json` 返回 `ok: true`：导入音源、持续播放 32 秒、暂停、暂停中定位、恢复持续播放、停止重播、自然结束及暂停中开启/关闭音效均通过。该轮单核 CPU 为播放 3.33%、恢复播放 3.99%、暂停 1.00%、自然结束 0%；没有有效的同条件旧版静音对照，因此仅作为当前占用记录。保留与此前相同的 GLib D-Bus 启动警告，未影响流程。程序测试不代替人工音质试听。

本地 `target/release-fast/lx-music-gtk.exe`、`playback_profile` 和 `audio_mixer_bench` 已完成优化构建；日常运行版的音量设置保持用户原值，静音只应用于独立自动测试目录。

星海 v3.2.22 的初次 Linux 在线解析、下载、解码播放成功，记录在 `online-xinghai`；后来 `final-online` 再测因服务请求超时失败。Linux 没有物理声卡，默认输出通往虚拟音频 sink；捕获到非零音频信号，证明有解码输出，不代表扬声器试听。Windows 使用本机默认音频设备。固定缓存验证不能用来承诺在线音源持续可用。

## 重现

```sh
cargo build --locked --profile release-fast --example playback_profile
python scripts/profile-playback.py target/release-fast/examples/playback_profile source.js target/new-profile saved-song.json
cargo run --locked --profile release-fast --example audio_mixer_bench -- /path/to/audio
```

Windows 可先使用 `scripts/build-debug.cmd` 设置 GTK 构建环境，程序名带 `.exe`；采样脚本依赖 Python `psutil`。输出目录必须不存在；省略 `saved-song.json` 时执行在线搜索、解析和下载。Linux 应在可用的桌面音频会话下运行。CPU 百分比的 100% 为一个逻辑核，RSS 含共享常驻页，PSS 按共享者分摊，USS 为独占常驻页；三者均不同于 Windows 私有提交。
