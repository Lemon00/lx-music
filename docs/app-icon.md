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

本机 exe 的 Authenticode 状态为 NotSigned。未读取 360 的隔离记录或检测名称，无法确认删除原因，也不能保证增加图标或签名便不再拦截。请保留检测名称、文件 SHA-256 与对应构建，检查来源后走厂商误报申诉；发行签名需要发布者自己的证书。此修改没有关闭防护、添加白名单或更改检测行为。

## Linux

旧压缩包只有按图标名引用的 desktop 文件，未把图标注册到用户的主题目录，也没有把 Exec 指向实际安装路径。

新包解压到固定位置后运行：

```sh
python3 ./install-desktop.py
```

脚本将本应用的图标复制到 XDG_DATA_HOME/icons/hicolor，并在 XDG_DATA_HOME/applications/org.lxmusic.gtk.desktop 写入绝对程序路径；默认 XDG_DATA_HOME 为 ~/.local/share。不需要 sudo。移动目录后重新执行。脚本只注册当前包，不移动程序或用户音乐数据。

Linux 文件管理器中的原始 ELF 文件可能仍显示通用可执行文件图标，请从注册后的应用菜单入口启动。Linux 托盘当前未实现，本次不增加托盘支持。Wayland 的应用菜单图标与 app ID 匹配，不等于窗口标题栏一定绘制图标。

验证：Windows 桌面程序重新构建成功；无文件搜索路径的 GTK 图标查找测试通过；Linux 桌面注册夹具 2 项通过；Linux 打包夹具 6 项通过。Linux 桌面环境未在本机实测。
