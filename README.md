# LX Music GTK

Rust + GTK4 remake of LX Music desktop. Layout, lists, player bar, desktop lyric, settings, and open API follow the original. Online playback uses a user-configured custom source or local files only. Official-platform scrapers are not included.

## Layout

```
src/
  main.rs           entry
  ui.rs             GTK4 shell and pages
  player.rs         rodio playback
  source.rs         search / boards / songlists
  custom_source.rs  HTTP custom source
  db.rs             sqlite lists / lyrics / downloads
  settings.rs       config_v2.json
  openapi.rs        local HTTP control API
  lyric.rs          LRC parser
  theme.rs          original theme colors
  state.rs          shared app state
  paths.rs          data directory
  models.rs         music / list / page types
```

## Run

Needs a working GTK4 development stack (`pkg-config gtk4`).

```
cargo run --release
```

Windows: install GTK4 via MSYS2 / gvsbuild, then run from a shell that can see `gtk4`.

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
| GET | `/music_url?id=` | `{ "url": "https://..." }` or a local file path |

也可粘贴 `http://...` 或含 `endpoint`/`url` 的 JSON。

未配置任何源时，搜索退回本地/收藏列表。工具栏「导入本地」可导入音频文件。

## Open API

Enable in settings (restart). Default `127.0.0.1:23330`.

`/status` `/play` `/pause` `/toggle` `/next` `/prev`

## License

Apache-2.0, plus the original LX Music terms: do not keep copyrighted data longer than 24 hours, obey local law, support official releases.
