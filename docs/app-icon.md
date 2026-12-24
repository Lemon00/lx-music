# 应用图标与桌面注册

图标采用深天青渐变圆角底、象牙白音符、唱片纹路和一颗暖金点。无文字，便于在小尺寸和不同语言环境中辨认。源文件为 resources/icons/icon.svg，主 PNG 为 1024×1024，hicolor 含 16/24/32/48/64/128/256/512 尺寸及可缩放 SVG，Windows ICO 含 7 个尺寸。

重新生成需要 Pillow、librsvg 的 rsvg-convert 与 GLib 的 glib-compile-resources：

```sh
python scripts/generate-icons.py
```

可分别用 --renderer 和 --resource-compiler 指定工具路径。生成器同时更新 icons.gresource，GTK 使用内嵌资源，单个程序不依赖源码目录的图标文件。无需 AI 图像服务或 API。

## Windows

旧 exe 的 .rsrc 只有 manifest，缺少 RT_ICON/RT_GROUP_ICON。现在 GNU 构建将 resource.o 直接链接到 lx-music，避免资源静态库被丢弃；资源编译失败会阻止构建，避免生成无图标版本。

本机重新构建 target/debug/lx-music.exe 后，objdump 已确认包含 RT_ICON（7 个图像）、RT_GROUP_ICON、版本信息与 manifest。图标缓存可能保留旧版本，旧发行包也不会自动更新；请使用重新构建的程序。图标不等于数字签名。

本机 exe 的 Authenticode 状态为 NotSigned。请保留检测名称、文件 SHA-256 与对应构建，检查来源后走厂商误报申诉；发行签名需要发布者自己的证书。此修改没有关闭防护、添加白名单或更改检测行为。

## 360 静态误报缓解与打包精简

对比不被 360 删除的 cc-switch（`target/windows-gnu/debug/cc-switch.exe`，未 strip 的 dev 构建）与旧版 lx-music release，差异集中在 PE 静态特征而非运行时行为：

- 旧 release 使用 GNU `ld.bfd` 链接，导入表出现 5 个重复的 `kernel32.dll` 描述符、3 个 `ntdll.dll` 描述符（启发式常把重复导入描述符视为加壳后重建导入表）；`MajorSubsystemVersion` 为 4.0/5.2，`MajorLinkerVersion` 为 2.47，无 Load Configuration Directory，且 `strip = true`（`-s`）把符号表完全清空。
- `scripts/build-windows.ps1` 默认改用 Rust 自带的 `ld.lld.exe` 链接（通过 `rustc --print sysroot` 与 `rustc -vV` 的 host 三元组定位 `bin/gcc-ld/ld.lld.exe`，兼容 CI 的 MSVC host 交叉编译到 GNU target，默认向 `CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS` 追加 `-fuse-ld=lld` 与 `-B<gcc-ld>` 只作用于 GNU target，可用 `-NoLld` 退出）：导入表每个 DLL 仅一个描述符，LLD 生成 Load Configuration Directory，链接器版本标为 14.0、子系统版本为 6.0。
- `Cargo.toml` release 改为 `lto = "thin"`、`codegen-units = 16`、`opt-level = 2`、`strip = "debuginfo"`（只去 DWARF 调试信息、保留 `.symtab` 函数符号名），保留 `panic = "unwind"`。
- `build.rs` 的版本信息补齐 `CompanyName`、`OriginalFilename` 等字段，manifest 增加 Windows GUI 程序标配的 `Microsoft.Windows.Common-Controls` v6 依赖与 `asInvoker` 权限声明，`assemblyIdentity` 版本与实际构建版本一致。

Windows 包 DLL 依赖为严格 PE 导入闭包（普通导入，非延迟加载）：

- 根目录 DLL 全部由 `lx-music.exe` 与 SVG loader 的静态 PE 导入闭包决定，Windows 加载器在 `main()` 前就要全部找到。MSYS2 预编译的 `libgtk-4-1.dll` 硬链接了 GStreamer（`libgstplay`/`libgstgl` 等）和 `vulkan-1.dll`、`libepoxy-0.dll`，所以即便运行时 `GTK_MEDIA=none`、强制 Cairo 渲染，这部分 DLL 在 MSYS2 预编译 GTK 下也不能删（删了启动报 `0xC0000135`），但 GStreamer 插件目录不会打包，运行时不会加载插件。
- GDK Pixbuf 在 MSYS2 内置了 PNG/JPEG/TIFF/BMP/GIF/ICO 解码，因此不打包外部 `libpixbufloader-png/jpeg`；SVG 由 `pixbufloader_svg.dll` 提供（MSYS2 真实文件名，旧脚本写 `libpixbufloader-svg.dll` 导致 SVG loader 漏拷、图标无法渲染）。实测 GDK Pixbuf 把 cache 中的裸文件名解析到程序根目录（而不是子目录 `loaders/`），因此包内把唯一的 `pixbufloader_svg.dll` 和 `loaders.cache` 都放在 exe 根目录、cache 内只写 `"pixbufloader_svg.dll"`，无需 `lib/` 子目录也不含构建机绝对路径；`src/runtime_env.rs` 优先指向根目录 `loaders.cache` 并兼容旧位置。
- `share/glib-2.0/schemas` 只保留编译后的 `gschemas.compiled`；Adwaita 主题跳过无用的 `cursors` 目录；`share/icons` 下只放规范的 `hicolor` 目录。

## Linux

旧压缩包只有按图标名引用的 desktop 文件，未把图标注册到用户的主题目录，也没有把 Exec 指向实际安装路径。

新包解压到固定位置后运行：

```sh
python3 ./install-desktop.py
```

脚本将本应用的图标复制到 XDG_DATA_HOME/icons/hicolor，并在 XDG_DATA_HOME/applications/org.lxmusic.gtk.desktop 写入绝对程序路径；默认 XDG_DATA_HOME 为 ~/.local/share。不需要 sudo。移动目录后重新执行。脚本只注册当前包，不移动程序或用户音乐数据。

Linux 文件管理器中的原始 ELF 文件可能仍显示通用可执行文件图标，请从注册后的应用菜单入口启动。Linux 托盘当前未实现，本次不增加托盘支持。Wayland 的应用菜单图标与 app ID 匹配，不等于窗口标题栏一定绘制图标。

验证：Windows 桌面程序重新构建成功；无文件搜索路径的 GTK 图标查找测试通过；Linux 桌面注册夹具 2 项通过；Linux 打包夹具 6 项通过。Linux 桌面环境未在本机实测。
