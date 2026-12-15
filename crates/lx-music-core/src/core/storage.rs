use anyhow::Context;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;

/// Configuration/index files must not allocate unbounded memory on load.
pub const MAX_JSON_BYTES: usize = 16 * 1024 * 1024;

fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

pub fn lock(path: &Path) -> anyhow::Result<File> {
    std::fs::create_dir_all(parent_dir(path))?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("lock"))?;
    file.try_lock()
        .map_err(|error| anyhow::anyhow!("文件正在被另一实例修改: {error}"))?;
    Ok(file)
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    atomic_write_with(path, |file| Ok(file.write_all(bytes)?))
}

pub(crate) fn atomic_write_with(
    path: &Path,
    write: impl FnOnce(&mut File) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    std::fs::create_dir_all(parent_dir(path))?;
    let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| -> anyhow::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        write(&mut file)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, path)?;
        #[cfg(unix)]
        File::open(parent_dir(path))?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result
}

pub fn save_json<T: serde::de::DeserializeOwned>(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let _lock = lock(path)?;
    save_json_locked::<T>(path, bytes)
}

/// Distinguish a missing file from an unreadable one before deciding to replace it.
pub fn read_optional(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(MAX_JSON_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_JSON_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "JSON 文件超过 16 MiB 限制",
        ));
    }
    Ok(Some(bytes))
}

pub fn save_json_locked<T: serde::de::DeserializeOwned>(
    path: &Path,
    bytes: &[u8],
) -> anyhow::Result<()> {
    anyhow::ensure!(bytes.len() <= MAX_JSON_BYTES, "JSON 文件超过 16 MiB 限制");
    let _: T = serde_json::from_slice(bytes)?;
    let backup = path.with_extension("json.bak");
    if let Some(previous) = read_optional(path)? {
        if serde_json::from_slice::<T>(&previous).is_ok() {
            atomic_write(&backup, &previous)?;
        } else {
            let raw = read_optional(&backup)?
                .with_context(|| format!("配置已损坏且备份不存在，拒绝覆盖: {}", path.display()))?;
            serde_json::from_slice::<T>(&raw).context("配置和备份均不可恢复，拒绝覆盖")?;
        }
    } else if let Some(raw) = read_optional(&backup)? {
        serde_json::from_slice::<T>(&raw).context("配置备份不可恢复，拒绝覆盖")?;
    }
    atomic_write(path, bytes)
}

pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> anyhow::Result<T> {
    let read = |path: &Path| -> anyhow::Result<T> {
        let bytes =
            read_optional(path)?.with_context(|| format!("文件不存在: {}", path.display()))?;
        Ok(serde_json::from_slice(&bytes)?)
    };
    read(path).or_else(|error| {
        read(&path.with_extension("json.bak")).with_context(|| {
            format!(
                "主文件 {} 读取失败: {error}；备份也无法恢复",
                path.display()
            )
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(std::path::PathBuf);

    impl Fixture {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("lx-storage-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> std::path::PathBuf {
            self.0.join("config.json")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn refuses_to_overwrite_unrecoverable_files() {
        let fixture = Fixture::new();
        let path = fixture.path();
        std::fs::write(&path, b"broken").unwrap();
        // Valid JSON is not necessarily a usable backup of the required type.
        std::fs::write(path.with_extension("json.bak"), b"{}").unwrap();
        assert!(save_json::<Vec<String>>(&path, br#"["new"]"#).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"broken");
        assert_eq!(
            std::fs::read(path.with_extension("json.bak")).unwrap(),
            b"{}"
        );
    }

    #[test]
    fn recovery_preserves_the_last_usable_backup() {
        let fixture = Fixture::new();
        let path = fixture.path();
        std::fs::write(&path, b"broken").unwrap();
        std::fs::write(path.with_extension("json.bak"), br#"["old"]"#).unwrap();
        assert_eq!(read_json::<Vec<String>>(&path).unwrap(), vec!["old"]);
        save_json::<Vec<String>>(&path, br#"["new"]"#).unwrap();
        assert_eq!(read_json::<Vec<String>>(&path).unwrap(), vec!["new"]);
        assert_eq!(
            std::fs::read(path.with_extension("json.bak")).unwrap(),
            br#"["old"]"#
        );
    }

    #[test]
    fn bounded_read_distinguishes_missing_unreadable_and_oversized_files() {
        let fixture = Fixture::new();
        let path = fixture.path();
        assert!(read_optional(&path).unwrap().is_none());
        assert!(read_optional(&fixture.0).is_err());
        File::create(&path)
            .unwrap()
            .set_len(MAX_JSON_BYTES as u64 + 1)
            .unwrap();
        assert!(read_optional(&path).is_err());
        assert!(save_json::<Vec<String>>(&path, b"[]").is_err());
        assert_eq!(
            std::fs::metadata(path).unwrap().len(),
            MAX_JSON_BYTES as u64 + 1
        );
    }

    #[test]
    fn failed_atomic_replace_preserves_target_and_cleans_temporary_file() {
        let fixture = Fixture::new();
        let target = fixture.0.join("directory");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("keep"), b"old").unwrap();
        assert!(atomic_write(&target, b"new").is_err());
        assert_eq!(std::fs::read(target.join("keep")).unwrap(), b"old");
        assert_eq!(std::fs::read_dir(&fixture.0).unwrap().count(), 1);
        assert_eq!(parent_dir(Path::new("config.json")), Path::new("."));
    }

    #[test]
    fn exclusive_lock_is_released_on_drop() {
        let fixture = Fixture::new();
        let first = lock(&fixture.path()).unwrap();
        assert!(lock(&fixture.path()).is_err());
        drop(first);
        assert!(lock(&fixture.path()).is_ok());
    }
}
