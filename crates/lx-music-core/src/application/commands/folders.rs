//! Both frontends navigate the same cancellable preview, selection and commit flow.
use super::*;
use crate::core::db::folders::{Preview, PAGE_SIZE};

#[derive(Clone, Debug)]
pub enum Request {
    Manage,
    Scan(PathBuf, bool),
    Diff(Arc<Preview>, usize),
    OldRoot,
    NewRoot(PathBuf),
    Mapping(PathBuf, PathBuf),
    Review(Arc<relink::Mapping>),
}
#[derive(Clone, Debug)]
pub enum Action {
    Forget(PathBuf),
    Toggle(Arc<Preview>, usize, String, bool),
    Commit(Arc<Preview>),
    Migrate(Arc<relink::Mapping>),
}

pub fn view(request: Request) -> ToolRequest {
    ToolRequest::Folders(request)
}

pub fn input_prompt(request: &ToolRequest) -> Option<&'static str> {
    match request {
        ToolRequest::Folders(Request::Manage) => Some("记住此目录：输入音乐目录，Enter 预览"),
        ToolRequest::Folders(Request::OldRoot) => Some("旧根目录：可手填离线磁盘的原路径"),
        ToolRequest::Folders(Request::NewRoot(_)) => Some("新根目录：按相对路径预览迁移"),
        ToolRequest::Files(_) => Some("输入新目录，按 Enter 查找同名文件"),
        _ => None,
    }
}
pub fn with_path(request: &ToolRequest, path: PathBuf) -> ToolRequest {
    match request {
        ToolRequest::Folders(Request::Manage) => view(Request::Scan(path, false)),
        ToolRequest::Folders(Request::OldRoot) => view(Request::NewRoot(path)),
        ToolRequest::Folders(Request::NewRoot(old)) => view(Request::Mapping(old.clone(), path)),
        _ => ToolRequest::Files(Some(path)),
    }
}
fn row(label: impl Into<String>, command: Command) -> ToolRow {
    ToolRow {
        label: label.into(),
        command: Some(command),
    }
}
fn link(label: impl Into<String>, request: Request) -> ToolRow {
    row(label, Command::View(view(request)))
}

pub(super) fn query(
    state: &AppState,
    request: &Request,
    cancel: &Cancellation,
) -> anyhow::Result<ToolPage> {
    let mut page = ToolPage::default();
    match request {
        Request::Manage => {
            page.title = "更新文件夹 · 输入目录预览，确认后记住 · 不删除文件".into();
            page.rows
                .push(link("换盘迁移：旧根目录 → 新根目录", Request::OldRoot));
            for path in state.db.music_folders()? {
                page.rows.push(link(
                    format!("更新 · {}", path.display()),
                    Request::Scan(path.clone(), false),
                ));
                page.rows.push(link(
                    format!("完整重扫 · {}", path.display()),
                    Request::Scan(path.clone(), true),
                ));
                page.rows.push(row(
                    format!("忘记目录（保留歌曲与文件） · {}", path.display()),
                    Command::Folder(Action::Forget(path)),
                ));
            }
        }
        Request::OldRoot => {
            page.title = "选择或输入旧根目录（无需在线）".into();
            for path in state.db.music_folders()? {
                page.rows.push(link(
                    format!("旧目录 · {}", path.display()),
                    Request::NewRoot(path),
                ));
            }
            page.rows.push(link("返回文件夹管理", Request::Manage));
        }
        Request::NewRoot(old) => {
            page.title = format!("{} → 请选择或输入新目录", old.display());
            page.rows.push(link("重新选择旧目录", Request::OldRoot));
        }
        Request::Mapping(old, new) => {
            let mapping = Arc::new(relink::map_root(&state.db, old, new, cancel)?);
            return query(state, &Request::Review(mapping), cancel);
        }
        Request::Review(mapping) => {
            let (old, new) = (&mapping.old, &mapping.root);
            page.title = format!(
                "可迁移 {} · 缺失 {} · 冲突 {} · 不可验证 {}",
                mapping.eligible, mapping.missing, mapping.conflicts, mapping.unverifiable
            );
            if mapping.eligible > 0 {
                page.rows.push(row(
                    format!(
                        "迁移本批 {} 首（仅改引用） · {} → {}",
                        mapping.batch_len(),
                        old.display(),
                        new.display()
                    ),
                    Command::Folder(Action::Migrate(mapping.clone())),
                ));
            }
            page.rows.push(link(
                "刷新迁移预览",
                Request::Mapping(old.clone(), new.clone()),
            ));
            page.rows.push(link("返回文件夹管理", Request::Manage));
        }
        Request::Scan(root, full) => {
            let preview = Arc::new(state.db.scan_folder(root, *full, cancel)?);
            return query(state, &Request::Diff(preview, 0), cancel);
        }
        Request::Diff(preview, number) => {
            let c = &preview.counts;
            page.title = format!(
                "新增 {} · 变更 {} · 缺失 {} · 读取失败 {} · 未变 {} · 标签读取 {}",
                c.added, c.changed, c.missing, c.failed, c.unchanged, c.reads
            );
            let (add, replace) = preview.selected();
            page.rows.push(row(
                format!(
                    "记住此目录并确认：新增 {add} 首、替换 {replace} 首（新 ID，不继承收藏歌词）"
                ),
                Command::Folder(Action::Commit(preview.clone())),
            ));
            if c.missing > 0 || c.added > 0 {
                page.rows.push(link(
                    "缺失项不会删除；若从旧目录搬迁，请先重定位以保留收藏",
                    Request::OldRoot,
                ));
            }
            if *number > 0 {
                page.rows.push(link(
                    "上一页差异",
                    Request::Diff(preview.clone(), number - 1),
                ));
            }
            if number.saturating_add(1).saturating_mul(PAGE_SIZE)
                < c.added + c.changed + c.missing + c.failed
            {
                page.rows.push(link(
                    "下一页差异",
                    Request::Diff(preview.clone(), number + 1),
                ));
            }
            for item in preview.page(*number)? {
                use crate::core::db::folders::ChangeKind::*;
                let selectable = item.kind.selectable();
                let label = match item.kind {
                    Added => "新增",
                    Changed => "变更",
                    Missing => "缺失",
                    Failed => "读取失败",
                    Refresh | Unchanged => continue,
                };
                let mark = if item.selected {
                    "[✓] "
                } else if selectable {
                    "[ ] "
                } else {
                    ""
                };
                page.rows.push(ToolRow {
                    label: format!("{mark}{label} · {}", item.path),
                    command: selectable.then(|| {
                        Command::Folder(Action::Toggle(
                            preview.clone(),
                            *number,
                            item.path,
                            !item.selected,
                        ))
                    }),
                });
            }
        }
    }
    cancel.check()?;
    Ok(page)
}

pub(super) fn execute(
    state: &AppState,
    action: Action,
    cancel: &Cancellation,
) -> anyhow::Result<CommandOutcome> {
    let next = match action {
        Action::Toggle(preview, page, path, select) => {
            preview.select(&path, select)?;
            Request::Diff(preview, page)
        }
        Action::Forget(root) => {
            state.db.forget_folder(&root)?;
            Request::Manage
        }
        Action::Commit(preview) => {
            let count = preview.apply(&state.db, cancel)?;
            state.toast(format!("已记住目录，本地歌曲更新 {count} 首"));
            Request::Manage
        }
        Action::Migrate(mapping) => {
            let (changes, next) = mapping.apply_batch(&state.db, cancel)?;
            state.player.refresh_local_paths(&changes);
            state.toast(format!(
                "已迁移 {} 首，剩余可迁移 {} 首",
                changes.len(),
                next.eligible
            ));
            Request::Review(Arc::new(next))
        }
    };
    Ok(CommandOutcome::View(view(next)))
}
