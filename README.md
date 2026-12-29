# LX Music (Desktop + TUI)

**本项目只为在配备 4 GB 内存的 Linux 机器上运行而开发，不适合高性能机器。**

Rust + GTK4 桌面端（`lx-music`）与终端前端（`lx-music-tui`）共用 `lx-music-core`。本地音乐可直接播放。内置平台适配器提供搜索、排行榜、歌单、歌词和封面。

[查看 v1.0.3 版本说明](docs/release-v1.0.3.md)。首次启动会升级数据库，`v1.0.1` 无法直接打开新版数据库。升级前请退出两个前端并备份数据目录。

## 项目局限

- **在线播放需要自己配置**。应用不内置在线歌曲播放地址。需要导入可用的 JS 音源脚本，HTTP 搜索接口不能单独提供播放地址。第三方接口变化可能导致搜索、歌词或播放失效。
- **轻量模式会减少视觉效果**。封面流光、波浪进度等效果会关闭。窗口较小时，歌单封面需要滚动查看。
- **在线歌单按页播放**。每页最多 100 首，播放完当前页后不会自动加载下一页。
- **文件夹导入只扫描一次**。之后往目录里加歌，需要再次导入。移动或重命名文件后，原路径可能失效。
- **大曲库仍会占用内存**。递归导入文件夹和打开完整歌单时会在内存中整理歌曲信息。4 GB 是目标机器的内存容量，实际占用随曲库大小、封面和播放功能而变。
- **同步快照上限为 2 MiB**。曲库较大时可能无法同步，可以使用统一备份迁移曲库。
- **备份不能单独完成整机迁移**。统一备份不包含音频文件、下载任务、缓存或自定义音源脚本。换机时需要另存音乐和脚本，路径变化后可能需要重新定位或导入。

## 本地音乐与窗口

桌面版点击侧栏“本地音乐”进入“本地歌曲”。点击“导入歌曲”可多选文件，点击“导入文件夹”会连同子文件夹一起扫描。也可从顶栏“更多功能与本地导入”菜单导入。在自建歌单或“我喜欢的音乐”中导入会写入当前歌单，其他位置默认写入“本地歌曲”。导入完成后会提示目标歌单，浏览中的页面保持不变。

文件选择和文件夹扫描都忽略扩展名大小写，支持识别 `.FLAC`、`.WAV` 和 `.wave` 等文件。导入结果按目标歌单统计新增、已存在、替换和跳过的数量。再次导入同一路径、内容未变的歌曲会计入“已存在”。

升级旧库、恢复旧版备份或导入旧版歌单时，“试听与缓存”中的本地文件记录会移入“本地歌曲”。音频文件仍在原路径，其他歌单中的收藏会保留。

播放本地文件时，详情页按文件信息显示格式和可读取的音质参数。调整主窗口后会记住普通尺寸及最大化状态，迷你模式不会覆盖普通尺寸。

## Layout

```text
crates/
  lx-music-core/          无头后端核心（application / core / source / player / services）
  lx-music-tui/           终端前端（`lx-music-tui` 二进制）
src/
  main.rs                 GTK4 桌面前端入口（`lx-music` 二进制）
  lib.rs                  重导出 lx_music_core 并挂载 ui 模块
  runtime_env.rs          GTK4 运行时环境准备
  ui/                     GTK4 界面、主题、托盘、全局快捷键、桌面歌词
resources/icons/          应用图标（window / tray / .desktop）
```

## Run

GTK 全模块界面参照 [界面原型](docs/ui-preview/index.html)，模块对应、响应式布局与验证命令见 [UI 优化实现与验收](docs/ui-implementation.md)。

### TUI 终端版 (`lx-music-tui`)，无需 GTK4 依赖：

```
cargo run -p lx-music-tui --release
```

歌词页（按 `6`）的特效覆盖整个歌词面板，并在歌词、翻译及文字间空格周围留白。按 `v` 切换柱状频谱、对称蝶翼、双轨波纹、音符矩阵、星环脉冲，按 `e` 开关特效。柱状和蝶翼随实际音频变化，暂停时逐渐回落；TUI 会按需开启采样，无需打开桌面版的音频可视化设置。启动时传入 `--no-fx` 可关闭特效。

歌单页（按 `2`）支持 `/` 或 `Ctrl+F` 搜索歌名、歌手和专辑，Enter 提交；`[` / `]` 或 PageUp / PageDown 翻页，每页最多 100 首。过滤时 Enter 播放当前页，Esc 清除过滤并恢复完整歌单；输入中按 Esc 仅取消编辑。查询在工作池执行，快速切换时过时结果会被丢弃。

TUI 空闲且频谱回落后只等待事件，不再每 65 毫秒重绘。播放中保留特效刷新；关闭特效时，歌词页每 200 毫秒、其他页面每秒更新。暂停中的睡眠定时器按截止时间等待，操作仍会立即唤醒控制线程。设计复核与后续计划见 [轻量功能路线图](lightweight_feature_roadmap.md)。

### GTK4 桌面版 (`lx-music`)，需要 Rust 1.89+ 与 GTK4 4.12+ 开发环境（`pkg-config gtk4`）：

```
cargo run --release --bin lx-music
```

两个前端均支持 `-v`（或 `--version`）输出版本后退出，不启动界面或播放器：

```text
lx-music -v
lx-music-tui -v
```

输出格式分别为 `lx-music <版本号>` 和 `lx-music-tui <版本号>`，两个前端共用编译时确定的版本：

- GitHub Actions 通过 tag 发布时，使用本次构建的 tag，去掉开头的 `v`（例如 `v0.0.5` → `0.0.5`）。
- 本地构建或通过分支手动构建时，使用 `git describe --tags --match 'v[0-9]*'`；在 tag 之后有新提交时显示为 `0.0.5-2-gabcdef0`，便于区分开发构建。
- 没有可用 tag、Git 或 Git 元数据时，回退到 `lx-music-core/Cargo.toml` 中的版本号。

发布新版本只需给对应提交打上新的 `v*` tag 并推送，无需同步修改两个前端的 Cargo 版本。版本不包含未提交修改标记，程序运行时不访问 GitHub。

Windows: install GTK4 via MSYS2 / gvsbuild, then run from a shell that can see `gtk4`.

Windows 本地日常运行可使用优化构建（需要已安装的 MSYS2 GTK4）：

```
scripts\build-debug.cmd --locked --profile release-fast --bin lx-music
scripts\run-release.cmd
```

数据位于 `target/release-fast/portable`，与调试版的数据目录独立。调试版未启用编译优化，不适合衡量日常播放 CPU 占用。真实播放测量与优化说明见 `docs/playback-performance-2026-11-27.md`。

Windows 默认使用 Cairo；GTK 4.20 及以上同时使用软件呈现，避免额外初始化 Direct3D/DirectComposition。本机缓存歌曲实测播放私有内存约 44 MiB（窗口尺寸和内容会影响占用）。显式设置 `GSK_RENDERER=gl` 可使用硬件渲染，此时程序不会添加这些禁用标志。

Linux 内存及本地混音 CPU 对照见 [测量记录](docs/linux-performance-2026-11-27.md)：测试环境播放约 58 MiB PSS / 78 MiB RSS，本轮内存降幅不足 1%；混音基准收益与整个播放器 CPU 占用分别记录。

## Pack

Windows (needs MSYS2 UCRT64 + gtk4):

```
pwsh ./scripts/build-windows.ps1
```

Windows 包默认用 Rust 自带的 LLD 链接器（改善 PE 导入表结构、降低杀毒静态误报，并只打包严格的 PE 静态导入闭包 + SVG 图标 loader）；如需回退到 GNU ld.bfd 可加 `-NoLld`。

Output: `dist/lx-music-windows-x64.zip` (`lx-music.exe` + GTK DLLs) and `dist/lx-music-tui-windows-x64.exe`.

Linux:

```
chmod +x scripts/build-linux.sh
./scripts/build-linux.sh
```

Output: `dist/lx-music-linux-x64.tar.gz`.

GitHub Actions: push a `v*` tag or run the `release` workflow. Artifacts are uploaded; tags also create a GitHub Release. Do not cross-compile GTK4 Windows exe from Linux.

## Data

网络电台内置中文名称及多级分类，GTK/TUI 共用紧凑二进制目录、收藏与收听记录。更新 `docs/stations_full.json` 后运行 `cargo run --locked -p lx-music-core --example build_radio_catalog -- docs/stations_full.json`，再构建应用即可接入新数据。生成时排除非洲、中东及可识别的阿拉伯语台；字段约定、转换报告及旧库迁移见 [电台数据接入与更新](docs/radio-data-pipeline.md)。

- Default: OS config dir `/lx-music-gtk`
- Portable: create a `portable` folder next to the executable

## 轻量功能（2026-11-26）

- **下一首／稍后播放**：歌曲行的更多菜单中加入；播放条的队列按钮可查看、移除、清空待播歌曲，或立即切到下一首。最多 128 首，同一首再次加入会调整位置；插播结束后按原播放模式接回原列表。手动从歌曲列表重新开始播放会清空待播队列。
- **恢复播放进度**：设置 → 播放 →「记住歌曲与播放进度」，默认关闭。暂停、定位、切歌和退出时保存；开启自动播放也不会把上次已暂停的歌曲自动播出。恢复为暂停状态时，点击播放才加载音频并定位。异常退出可能丢失最近进度；待播队列不跨重启保存。
- **歌单内搜索**：我的列表新增搜索框，支持歌名、歌手和专辑的字面匹配；Ctrl+F 聚焦，按回车提交。结果每页最多 100 首，播放与批量操作仅作用于当前显示结果；清除搜索返回完整本地列表。
- **单曲歌词微调**：播放条的歌词菜单提供提前／延后 100 毫秒及重置。微调按歌曲保存，作用于状态栏和桌面歌词，重置保留歌词文件原有的 `[offset:]`。
- **在线歌单分页**：GTK 和 TUI 每页最多显示 100 首，只播放当前页，不预取下一页。TUI 在歌单详情用 `[` / `]` 或 `PageUp` / `PageDown` 翻页，`r` 重载或重试，`Esc` / `Backspace` 取消加载并返回。翻页失败时保留当前页和选中项。外部平台返回缺失或受限歌曲时仍可能无法取得完整内容。

这些功能复用现有工作池与界面刷新，没有新增常驻轮询、定时保存或音频预加载。队列、搜索和分页在使用时仍有计算及内存成本。说明与验证记录见 `docs/lightweight-features-2026-11-26.md`。

## 日常工具（2026-12-07）

GTK 和 TUI 均可按 `Ctrl+K` 打开命令面板。GTK 也可从顶栏“更多功能与本地导入”菜单选择“命令面板”。支持查找本地歌曲和歌单、页面跳转、播控、主题及轻量模式切换，并提供最近播放/次数统计、音源状态与手动重试/换源、失效文件巡检与路径重新定位。播放统计保留最近 10000 次有效会话。巡检和候选查询由用户触发，清空记录与更新路径需要确认。

换源候选仅对发起查询时的那次播放有效。切歌、停止或重新播放同一首歌后，需要重新查找候选。

队列支持调序和保存为新歌单：GTK 在队列抽屉中用箭头或拖拽操作；TUI 按 `L` 打开、`Tab` 切换分区，`U`/`D` 调序、`s` 保存。同一歌曲可按独立队列条目操作；保存时沿用歌单的 ID 去重规则，并提示合并数量。

功能边界、资源上限和验证记录见 [日常工具实现记录](docs/productivity-features-2026-12-07.md)。Windows/Linux 四场景性能验收仍待完成。

## Custom source

Settings → 基本设置 → 「从文件导入」/「导入粘贴内容」。支持两种源，可同时使用。

### 桌面版 `.js` 自定义源脚本

内置 QuickJS 运行时执行原版脚本，`window.lx` 宿主 API 与桌面版一致：

- `lx.EVENT_NAMES` / `lx.on(request)` / `lx.send(inited|updateAlert)`
- `lx.request(url, options, callback)`（默认不跟随重定向，与 needle 行为一致）
- `lx.utils.buffer`（Node `Buffer` 语义）、`lx.utils.zlib`、`lx.utils.crypto`（md5 / aesEncrypt / rsaEncrypt / randomBytes）
- `lx.currentScriptInfo`、`lx.version = 2.0.0`

脚本提供的是 `musicUrl`（以及 `local` 源的 `lyric` / `pic`），**不提供搜索** —— 这与桌面版一致，搜索由应用自身负责。

### HTTP 源

| Method | Path | Result |
| --- | --- | --- |
| GET | `/search?q=` | `{ "list": [ { "id", "name", "singer", "album", "pic_url" } ] }` |

也可粘贴 `http://...` 或含 `endpoint`/`url` 的 JSON。

HTTP 源用于扩展搜索等接口，不用于播放 URL 解析。未配置 JS 源时仍可使用内置在线搜索，但不能在线播放。选择本地平台可搜索“本地歌曲”“试听与缓存”和“我喜欢的音乐”。

## 同步与验证

同步导出服务仅监听本机回环地址，没有跨设备认证协议；跨机使用需要另行配置安全隧道，不要直接转发未认证端口到公网。端口绑定失败会显示提示。

不依赖 GTK 或显示服务的共享核心及 TUI 回归：`cargo test --locked -p lx-music-core -p lx-music-tui`。仍需平台音频库的构建依赖（Linux 为 ALSA 开发包）；测试不打开音频设备。根包的 `--no-default-features --lib` 不会运行依赖包中的核心单元测试。

其它离线回归可运行 `node scripts/test-bootstrap.mjs`、`python scripts/test-db-migration.py`。可选的第三方源验证为 `node scripts/test-source-fixture.mjs <墨澜聚合音源_lyric_v2.1.0.js路径>`，该源文件不随仓库提供。完整桌面回归使用 `cargo test --locked --workspace --all-targets`。Linux CI 使用 Xvfb 和 Openbox，运行方法及工作流触发条件见[测试与回归](docs/testing.md)。真实平台联网测试默认忽略，只有明确授权时才执行 `cargo test -- --ignored`。

模块边界、配置生效时机与验证记录见 `docs/architecture-2026-11-25.md`。

跨模块复核、修复清单与真实运行验证见 `docs/cross-module-review-2026-11-26.md`。

实际音频设备的端到端验证：先运行 `cargo build --locked --no-default-features --example runtime_smoke`，再把 `target/debug/examples/runtime_smoke`（Windows 为 `.exe`）复制到新的独立目录，在其旁边创建空的 `portable` 目录并运行该副本。程序拒绝使用非空数据目录，只访问本机 HTTP 夹具，以音量 0 播放生成的静音音频；覆盖搜索、JS 源、下载、收藏、同步、API 鉴权、暂停/恢复/定位、离线播放和退出，在 `portable/runtime-smoke.json` 写出结果。需要可用的默认音频设备；这项验证不证明外部平台接口可用或实际音质。

## Open API

Enable in settings. Enablement, port and token changes apply automatically. Default `127.0.0.1:23330`.

`/status` `/play` `/pause` `/toggle` `/next` `/prev`

## License

Apache-2.0, plus the original LX Music terms: do not keep copyrighted data longer than 24 hours, obey local law, support official releases.
