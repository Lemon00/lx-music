# 电台数据更新

GTK 和 TUI 共用 `crates/lx-music-core/assets/radio-catalog.bin`。正式输入为 UTF-8 JSON 数组 `docs/stations_full.json`，转换在构建阶段完成。

## 更新步骤

1. 更新 `docs/stations_full.json`；同一电台的正整数 `id` 必须保持不变。
2. 在仓库根目录执行：

   ```sh
   cargo run --locked -p lx-music-core --example build_radio_catalog -- docs/stations_full.json
   ```

3. 检查 `crates/lx-music-core/assets/radio-catalog.report.json` 中的收录数、过滤数和拒绝原因。
4. 将源 JSON、二进制目录、`.version` 和 `.report.json` 一起保存，再重新构建应用。

Windows 本地 GTK 构建可运行 `pwsh ./scripts/verify-interface.ps1 -Stage build`；TUI 使用 `cargo build --locked -p lx-music-tui`。

生成器默认读取 `docs/radio-source-labels.json`。当前该文件为 `{}`，表示完全使用正式源中的名称和分类。可选参数为 `[labels.json] [output.bin]`，可用于生成候选目录；程序会回读全部记录，验证成功后才替换输出。

## 正式格式

```json
[
  {
    "id": 1,
    "name": "CNR 中国之声",
    "root": "国内电台 / 推荐电台",
    "path": "央广",
    "primary_url": "https://example.test/live.m3u8",
    "urls": ["https://example.test/live.m3u8", "https://example.test/backup.mp3"],
    "countrycode": "CN",
    "language": "chinese"
  }
]
```

`urls` 必须保留，即使为空数组。`path` 接受分号分隔的字符串或字符串数组。`countrycode`、`language`、`codec`、`bitrate` 可选；`offset`、`len`、`plain` 等来源信息不存入运行目录。源中名称优先，缺失时才从映射文件补充。

如需明确指定全部人工分类，可提供 `entries` 数组，例如 `[{"category":"Domestic","group":"央广","position":0}]`。类别为 `Recommended`、`Comprehensive`、`Domestic`、`Foreign`、`Genres`；推荐分组名为空，其余非空。未指定的分类维度仍可能自动推断。

## 过滤与验证边界

转换器仅接收 HTTP(S) 线路，去重并保留主备线路；已知节目网页排列在直接播放地址之后。转换沿用非洲、中东及可识别阿拉伯语电台的排除规则。缺少地区或语言资料时，报告记录未知数量；不能据此认定这些台已经人工审核。

转换不会联网验证播放状态。带有 `action`、`verified_urls` 等字段的临时检查报告，应先在临时目录整理成上述正式格式，再运行原转换器。

2026-12-08 的正式源有 4,670 条记录，转换收录 4,662 条，过滤地区 5 条、可识别阿拉伯语 3 条。源未提供语言字段，报告中的语言信息均为未知。

## 应用内存储

用户数据目录的 `radio/` 保存分块二进制目录、`CURRENT` 和 `user.bin`。应用通过目录版本检测内置数据更新；稳定的 `cradio:<id>` 用于关联收藏和历史。下架电台的收藏与历史资料通过快照保留，用户自定义台和人工分类继续保留。

旧 `radio.db` 仅在首次迁移时只读打开，原文件不删除。当前没有运行时导入 JSON 的入口，更新内置数据后需重新构建应用。
