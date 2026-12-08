# GTK 界面实现与验证

界面依据 [原型](ui-preview/index.html) 实现，使用共享主题和自适应布局。覆盖歌单广场、搜索、榜单、我的列表、电台、下载、播放详情、队列、工具和全部设置子页。

- 全局：统一浅色、深色主题的背景、边框、按钮、文字层级和焦点样式；窄窗口压缩导航。
- 列表页面：统一加载、空白、失败状态和分页；歌曲操作通过公共组件实现。
- 电台：横向分类、分组侧栏、搜索、收藏及分页；右侧列表省去重复分类标题。
- 播放：直播显示 LIVE、连接和缓冲状态，详情页显示电台资料；直播不显示歌曲进度操作。
- 下载：使用实际任务进度，自适应任务信息和操作区域。
- 设置：宽窗口显示分类侧栏，窄窗口使用选择框。

## Windows 本地验证

需要已安装 GTK4 开发环境。脚本默认使用 `D:\msys64\ucrt64`，也可通过 `MSYSTEM_PREFIX` 指定目录。

```powershell
pwsh ./scripts/verify-interface.ps1 -Stage check
pwsh ./scripts/verify-interface.ps1 -Stage theme
pwsh ./scripts/verify-interface.ps1 -Stage ui
pwsh ./scripts/verify-interface.ps1 -Stage build
```

`ui` 阶段运行 `interface_design`、`radio_catalog`、`search_input` 三组 GTK 集成测试，需要图形桌面。日志和截图保存在 `target/interface-modules-20261208/`。截图覆盖浅色、深色及 820、980、1280 宽度。

电台核心与 TUI 可独立验证：

```sh
cargo test --locked -p lx-music-core --lib radio::
cargo test --locked -p lx-music-tui
```

Windows 的验证结果不能替代 Linux 图形环境及真实电台直播可用性测试。

2026-12-08 提交前运行 `cargo test --offline --locked --workspace --all-targets`：258 项通过，1 项平台联网测试按配置忽略；GTK 三组集成测试全部通过。`cargo build --offline --locked --workspace --bins` 构建 GTK/TUI 成功。电台目录使用正式转换器重复生成，二进制、版本及报告逐字节一致。搜索测试仍会出现 GTK 的 focus-out 警告，但输入、建议与焦点断言均通过。
