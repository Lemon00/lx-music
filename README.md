# LX Music GTK

Rust + GTK4 remake of LX Music desktop. Built-in platform adapters provide search, charts, playlists, lyrics and artwork. Online playback requires a user-configured JavaScript source; local files work without one.

## Layout

```
src/
  main.rs                 desktop composition and runtime ownership
  lib.rs                  application library (desktop feature is optional)
  application/            commands, navigation, shared settings, service lifecycle
  core/                   models, persistence, events, HTTP policy, paths
  source/                 platform adapters, script registry/engine, lyric cache
  player/                 playback control, audio adapter, resources, downloads
  ui/                     GTK4 shell, settings page, theme, tray, hotkeys, desktop lyric
  services/               OpenAPI, sync, MPRIS, power management
resources/icons/          app icon (LX Music brand) for window / tray / .desktop
```

## Run

Needs Rust 1.89+ and a working GTK4 4.12+ development stack (`pkg-config gtk4`).

```
cargo run --release
```

Windows: install GTK4 via MSYS2 / gvsbuild, then run from a shell that can see `gtk4`.

Windows 本地日常运行可使用优化构建（需要已安装的 MSYS2 GTK4）：

```
scripts\build-debug.cmd --locked --profile release-fast --bin lx-music-gtk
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

Output: `dist/lx-music-gtk-windows-x64.zip` (`lx-music-gtk.exe` + GTK DLLs).

Linux:

```
chmod +x scripts/build-linux.sh
./scripts/build-linux.sh
```

Output: `dist/lx-music-gtk-linux-x64.tar.gz`.

GitHub Actions: push a `v*` tag or run the `release` workflow. Artifacts are uploaded; tags also create a GitHub Release. Do not cross-compile GTK4 Windows exe from Linux.

## Data

- Default: OS config dir `/lx-music-gtk`
- Portable: create a `portable` folder next to the executable

## 轻量功能（2026-11-26）

- **下一首／稍后播放**：歌曲行的更多菜单中加入；播放条的队列按钮可查看、移除、清空待播歌曲，或立即切到下一首。最多 128 首，同一首再次加入会调整位置；插播结束后按原播放模式接回原列表。手动从歌曲列表重新开始播放会清空待播队列。
- **恢复播放进度**：设置 → 播放 →「记住歌曲与播放进度」，默认关闭。暂停、定位、切歌和退出时保存；开启自动播放也不会把上次已暂停的歌曲自动播出。恢复为暂停状态时，点击播放才加载音频并定位。异常退出可能丢失最近进度；待播队列不跨重启保存。
- **歌单内搜索**：我的列表新增搜索框，支持歌名、歌手和专辑的字面匹配；Ctrl+F 聚焦，按回车提交。结果每页最多 100 首，播放与批量操作仅作用于当前显示结果；清除搜索返回完整本地列表。
- **单曲歌词微调**：播放条的歌词菜单提供提前／延后 100 毫秒及重置。微调按歌曲保存，作用于状态栏和桌面歌词，重置保留歌词文件原有的 `[offset:]`。
- **在线歌单分页**：详情页提供上一页、下一页和重新加载，每页最多 100 首，播放按钮明确标注「播放当前页」。仅保留当前页，不预取后续歌曲；外部平台返回缺失或受限歌曲时仍可能无法取得完整内容。

这些功能复用现有工作池与界面刷新，没有新增常驻轮询、定时保存或音频预加载。队列、搜索和分页在使用时仍有计算及内存成本。说明与验证记录见 `docs/lightweight-features-2026-11-26.md`。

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

HTTP 源用于扩展搜索等接口，不用于播放 URL 解析。未配置 JS 源时仍可使用内置在线搜索，但不能在线播放。选择本地平台可搜索本地/收藏列表。

## 同步与验证

同步导出服务仅监听本机回环地址，没有跨设备认证协议；跨机使用需要另行配置安全隧道，不要直接转发未认证端口到公网。端口绑定失败会显示提示。

不依赖 GTK 或显示服务的应用层回归：`cargo test --locked --no-default-features --lib`。仍需平台音频库的构建依赖（Linux 为 ALSA 开发包）；测试不打开音频设备。

其它离线回归：`node scripts/test-bootstrap.mjs`、`node scripts/test-source-fixture.mjs`、`python scripts/test-db-migration.py`。完整桌面回归使用 `cargo test --locked`；Linux GTK CSS 验证需要显示服务，CI 使用 `xvfb-run -a cargo test --locked`。真实平台联网测试默认忽略，只有明确授权时才执行 `cargo test -- --ignored`。

模块边界、配置生效时机与验证记录见 `docs/architecture-2026-11-25.md`。

跨模块复核、修复清单与真实运行验证见 `docs/cross-module-review-2026-11-26.md`。

实际音频设备的端到端验证：先运行 `cargo build --locked --no-default-features --example runtime_smoke`，再把 `target/debug/examples/runtime_smoke`（Windows 为 `.exe`）复制到新的独立目录，在其旁边创建空的 `portable` 目录并运行该副本。程序拒绝使用非空数据目录，只访问本机 HTTP 夹具，以音量 0 播放生成的静音音频；覆盖搜索、JS 源、下载、收藏、同步、API 鉴权、暂停/恢复/定位、离线播放和退出，在 `portable/runtime-smoke.json` 写出结果。需要可用的默认音频设备；这项验证不证明外部平台接口可用或实际音质。

## Open API

Enable in settings (restart). Default `127.0.0.1:23330`.

`/status` `/play` `/pause` `/toggle` `/next` `/prev`

## License

Apache-2.0, plus the original LX Music terms: do not keep copyrighted data longer than 24 hours, obey local law, support official releases.
