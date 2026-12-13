# 项目整体复核与修复记录

日期：2026-12-13。基线为 132dc26 与当前工作区（含新增源码）。本轮修复队列拒绝处理，并扩大到播放、GTK/TUI、SQLite、备份恢复、下载、音源、远程服务、构建脚本与 CI 的检查。此文更新同日早期审查的验证结果；不是逐行穷尽审计，也不是全平台发布认证。

## 已修复

1. **队列饱和导致播放卡在加载中。** 歌曲和电台加载均处理拒绝，撤销请求代次，清除加载与播放意图，保留当前条目及进度并显示重试提示。调度拥堵不进入坏曲目自动跳过策略。设备切换重新加载被拒绝时，也不会重新写回播放意图。
2. **前端加载及操作控件无法恢复。** TUI 的搜索、歌单、榜单、电台和工具命令均处理拒绝。GTK 公共 fetch 通过正常结果通道投递错误，旧请求不能覆盖新请求；同步、缓存清理、队列保存及工具面板恢复控件。导入、删除、换序、定位等用户操作被拒绝时显示提示；封面等可选工作仍允许丢弃。调度函数增加 `must_use`，提醒后续调用者处理结果。
3. **Windows 迷你播放器保持普通窗口大小。** 实测旧行为停在 820×648。改为测量窗口内容，并在布局帧更新约束后调用已有 Win32 调整逻辑；回归中缩为 560×154，展开后恢复原尺寸。保留原有交互测试断言。
4. **TUI 工具导航电台页跳到了歌单页。** 补齐 `Page::Radio` 映射，增加实际导航结果测试。
5. **数据库迁移验证脚本在源码拆分后失效。** 脚本改读 migrations.rs 的初始化 SQL 与 db.rs 的排序迁移 SQL。另用真实 Rust/SQLite 事务验证：故障回滚 schema、版本和旧数据；修复后可重试并重复打开；新版本库拒绝降级。
6. **测试门禁与格式。** 修正 HTTP 夹具未正确读取完整请求头导致的 Clippy 错误；完成 Rust 格式整理。Linux CI 配置加入完整 workspace/GTK+Xvfb、fmt、Clippy、迁移、JS 桥接与打包夹具。工作流只在本地解析配置，尚未远程执行。

播放饱和测试先在旧实现上明确失败（`rejected track must leave loading state`），修复后通过。核心与前端饱和测试在独立子进程中占满工作线程及队列，并设置进程超时，避免与其他用例共享拥堵状态或出现永久挂起。

## 现有改动复核

| 领域 | 本轮确认 | 边界 |
| --- | --- | --- |
| 播放控制与电台 | 暂停/恢复、并发控制、旧回调、线路回退、音频确认、切换设备相关测试通过 | 测试声卡由命令通道替代，不代表真实设备验收 |
| 备份恢复 | 已有恢复日志与 SQLite 提交标记；新增未提交启动补偿、已提交日志清理测试通过 | 未做逐阶段 kill 或真实断电实验 |
| SQLite | 已有版本事务；升级失败回滚及新版本拒绝测试通过 | 大库性能、跨进程恢复并发未专项验证 |
| 下载身份 | 平台、歌曲 ID、音质参与 SHA-256，文件标签保留 128 位；测试通过 | 新路径命名与旧下载命名不同，旧文件自动迁移未实现 |
| 音量 API | 请求 value 统一按百分数处理，含 0、0.5、1、1.01、100 的测试通过 | 既有按 0～1 请求的客户端需使用百分数 |
| release panic | 当前 release 与 release-fast 均为 unwind | 未执行发行配置的故障注入 |
| GTK 主题与页面 | 主题 CSS、响应式布局、搜索建议、迷你/展开、电台及工具交互通过 | 搜索测试仍输出一条 GtkText focus-out 警告，行为断言通过 |
| 音源与插件 | 离线 core 测试及 JS 兼容层脚本通过 | 真实平台接口、私有脚本、联网长期稳定性未验收 |

## 最终验证

本机 Windows GNU、GTK4/MSYS2；将 TEMP/TMP 指向工作区 target 内的独立目录，避免默认临时目录权限导致的伪失败。桌面测试实际执行，没有因缺少显示而跳过。

| 检查 | 结果 |
| --- | --- |
| `cargo test --offline --locked --workspace --all-targets` | 退出码 0；core 263 通过、1 忽略；GTK 单元 10、桌面集成 3、TUI 21、示例目标 2 通过；合计 299 通过（不重复计子进程输出） |
| `cargo clippy --offline --locked --workspace --all-targets` | 退出码 0，仍有类型复杂度、大枚举、风格等警告；未使用 `-D warnings` |
| `cargo fmt --all -- --check` | 通过 |
| `git diff --check` | 通过 |
| `python scripts/test-db-migration.py` | 2 项通过 |
| `node scripts/test-bootstrap.mjs` | 全部检查通过 |
| `scripts/test-build-windows.ps1` | 7 项打包夹具检查通过；没有构建完整发行包 |
| tests.yml YAML 解析 | 通过；未运行远程 CI |

忽略项是需要显式联网的 `source::builtin_songlist::tests::wy_weapi_list_and_tags`。最初默认临时目录出现的 175 项失败不能视为 175 项业务缺陷；换用可写目录后获得上述完整结果。

本地原始日志：

- [完整 workspace 回归](../target/review-2026-12-13/workspace-tests.log)
- [Clippy 输出](../target/review-2026-12-13/clippy.log)
- [修复前的饱和回归失败证据](../target/review-2026-12-13/review-saturation-before.log)
- [迁移脚本](../target/review-2026-12-13/migration.log)、[JS 桥接](../target/review-2026-12-13/bootstrap.log)、[Windows 打包夹具](../target/review-2026-12-13/packaging-windows.log)

target 为本机构建产物，不随 Git 提交；测试方法见 [testing.md](testing.md)。

## 仍需处理的问题

以下是代码确认的问题或有明确触发条件的风险，未因测试通过而视为已解决。P1 表示影响隐私或控制令牌；P2 表示功能或可靠性；P3 表示工程质量。

| 级别 | 位置 | 问题与触发条件 | 后续处理 |
| --- | --- | --- | --- |
| P1 | core/services/openapi.rs：`spawn`、`token_ok` | 启用 LAN 时仍为明文 HTTP，且接受查询参数 token；不可信网络可能暴露控制令牌 | 明确 TLS/代理接入及令牌轮换方案，迁移到认证头；默认回环降低暴露面 |
| P1 | core/services/sync.rs：`spawn_server` | 启用同步后，本机其他可连接进程可无认证读取导出；服务已拒绝 LAN 监听 | 配对或令牌认证，并明确兼容迁移 |
| P2 | core/player/download.rs：`write_sidecars` | 歌词获取和写入失败仍不影响主下载完成状态，也无附属文件警告 | 区分音频完成与附属失败，原子写入并提供独立重试 |
| P2 | core/application/scheme.rs：`apply_startup_args` | `lxmusic://play` 与 search 最终都调用搜索，未自动播放 | 定义协议选择行为，保留动作类型，或明确别名语义 |
| P2 | core/services/sync.rs：`export_snapshot` | 完整构造快照后才判断 2 MiB，大库可能在拒绝发送前消耗大量内存和服务时间 | 限额构造、分页或增量同步 |
| P2 | core/plugin/host.rs：`ServiceReconciler::try_spawn` | 队列满时清除 running，但 dirty 需等下一次 schedule 才重试；服务设置可能暂未应用 | 增加明确失败提示及有界重试触发，避免阻塞设置线程 |
| P2 | core/core/db.rs：兼容查询包装 | 已有 Result 接口，但部分包装仍将查询错误降级为 None/false；UI 不能完整区分读取失败与缺失 | 按调用链逐步迁移到 Result，错误时保留上一次有效状态 |
| P3 | workspace/CI/依赖 | Clippy 警告仍多；声明了 Rust 1.89，但本轮未实际使用该工具链验证；未查依赖漏洞数据库 | 分批清理警告，增加最低版本作业及独立依赖审计 |

上表 core/ 前缀指 `crates/lx-music-core/src/`，例如 core/services/openapi.rs 即该目录下 services/openapi.rs。

未执行 Linux/macOS 实机、真实声卡/蓝牙热插拔、长期播放、内存压力基准、渗透测试、发行包安装或真实断电恢复。本轮完成了可在当前机器复现的修复及整体复核，仍不应据此声明项目没有缺陷或达到完整发布验收。
