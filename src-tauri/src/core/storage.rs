//! 宿主本地文件服务。
//!
//! 宿主功能模块（搜索统计、市场缓存、embedding 缓存）与插件本地存储实现
//! （`StorageService`）共用的唯一文件读写机制：按作用域解析根目录、拒绝越界
//! 相对路径、统一原子写。插件作用域仍由 PluginHandle 决定命名空间与调用契约。

use crate::utils::atomic_file::write_atomic;
use async_trait::async_trait;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;
use tracing::debug;
use zerolaunch_plugin_api::services::storage::{StorageError, StorageService};

/// 宿主文件作用域 —— 决定相对路径挂在哪个根目录下。
///
/// 仅限宿主代码使用：Config 存长期配置与统计，Data 存宿主数据，
/// Cache 存可丢弃缓存（`<AppDataDir>/cache`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageArea {
    /// 配置目录（AppConfigDir）：配置、运行态、统计等长期数据。
    Config,
    /// 数据目录（AppDataDir）：插件资源、安装内容等。
    Data,
    /// 缓存目录（`<AppDataDir>/cache`）：宿主可丢弃缓存。
    Cache,
}

/// 宿主本地文件服务 —— 由 bootstrap 注入路径根，供宿主功能模块读写文件。
///
/// 写入口唯一：所有写入都经原子写（先 `.tmp` 再 rename）；
/// 外部输入（仓库名、附件名）进入路径前必须经 `resolve` 校验。
/// 同时实现 plugin-api 的 `StorageService` 契约（固定 Data 作用域），
/// 供 HostApi 的资源读写使用。
#[derive(Clone)]
pub struct HostStorage {
    /// 配置根目录。
    config_dir: PathBuf,
    /// 数据根目录。
    data_dir: PathBuf,
    /// 缓存根目录。
    cache_dir: PathBuf,
}

impl HostStorage {
    /// 创建宿主文件服务。
    /// 参数：config_dir - 配置根；data_dir - 数据根；cache_dir - 缓存根。
    pub fn new(config_dir: PathBuf, data_dir: PathBuf, cache_dir: PathBuf) -> Self {
        Self {
            config_dir,
            data_dir,
            cache_dir,
        }
    }

    /// 读取作用域根目录（宿主内部固定路径可直接 join）。
    /// 参数：area - 作用域。
    /// 返回：该作用域的根路径。
    pub fn root(&self, area: StorageArea) -> &Path {
        match area {
            StorageArea::Config => &self.config_dir,
            StorageArea::Data => &self.data_dir,
            StorageArea::Cache => &self.cache_dir,
        }
    }

    /// 解析作用域内的相对路径。
    /// 参数：area - 作用域；rel - 相对路径（可含子目录）。
    /// 返回：绝对路径；空路径、绝对路径、盘符或 `..` 越界时返回 InvalidInput 错误。
    pub fn resolve(&self, area: StorageArea, rel: &str) -> io::Result<PathBuf> {
        if rel.is_empty() {
            return Err(invalid_path(rel));
        }
        let mut path = self.root(area).to_path_buf();
        for component in Path::new(rel).components() {
            match component {
                Component::Normal(part) => path.push(part),
                // `.` 无意义，直接忽略
                Component::CurDir => {}
                _ => return Err(invalid_path(rel)),
            }
        }
        Ok(path)
    }

    /// 读取文本文件；文件不存在返回 Ok(None)。
    pub fn read_text(&self, area: StorageArea, rel: &str) -> io::Result<Option<String>> {
        let path = self.resolve(area, rel)?;
        match std::fs::read_to_string(&path) {
            Ok(content) => Ok(Some(content)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// 读取字节文件；文件不存在返回 Ok(None)。
    pub fn read_bytes(&self, area: StorageArea, rel: &str) -> io::Result<Option<Vec<u8>>> {
        let path = self.resolve(area, rel)?;
        match std::fs::read(&path) {
            Ok(content) => Ok(Some(content)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// 原子写入字节（父目录不存在时自动创建）。
    pub fn write_atomic(&self, area: StorageArea, rel: &str, bytes: &[u8]) -> io::Result<()> {
        let path = self.resolve(area, rel)?;
        write_atomic(&path, bytes)
    }

    /// 删除文件；文件不存在视为成功。
    pub fn remove(&self, area: StorageArea, rel: &str) -> io::Result<()> {
        let path = self.resolve(area, rel)?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// 列出目录下的普通文件名（不递归）。
    /// 参数：area - 作用域；rel_dir - 相对目录。
    /// 返回：文件名列表；目录不存在时返回空列表。
    pub fn list_files(&self, area: StorageArea, rel_dir: &str) -> io::Result<Vec<String>> {
        let dir = self.resolve(area, rel_dir)?;
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut names = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            if entry.file_type()?.is_file() {
                if let Some(name) = entry.file_name().to_str() {
                    names.push(name.to_string());
                }
            }
        }
        Ok(names)
    }

    /// 按修改时间淘汰目录内最旧文件，使文件数不超过 max_entries。
    /// 参数：area - 作用域；rel_dir - 相对目录；max_entries - 保留条数上限。
    /// 返回：Ok(())；目录不存在视为已满足，遍历或删除失败返回 IO 错误。
    pub fn prune_by_mtime(
        &self,
        area: StorageArea,
        rel_dir: &str,
        max_entries: usize,
    ) -> io::Result<()> {
        let dir = self.resolve(area, rel_dir)?;
        if !dir.exists() {
            return Ok(());
        }
        let mut files = Vec::new();
        collect_files(&dir, &mut files)?;
        if files.len() <= max_entries {
            return Ok(());
        }
        files.sort_by_key(|(modified, _)| *modified);
        let remove_count = files.len() - max_entries;
        for (_, path) in files.into_iter().take(remove_count) {
            std::fs::remove_file(path)?;
        }
        Ok(())
    }
}

/// 插件存储契约的宿主实现 —— 固定以 Data 作用域（AppDataDir）为存储根。
///
/// `StorageService` 是 plugin-api 的公开契约（测试桩、后端替换依赖它）；
/// 具体文件机制复用本类型，异步 trait 方法用阻塞线程池包装同步 IO。
#[async_trait]
impl StorageService for HostStorage {
    /// 写入文件（自动创建父目录，原子写）。
    async fn upload(&self, file_name: &str, data: &[u8]) -> Result<(), StorageError> {
        let storage = self.clone();
        let rel = file_name.to_string();
        let bytes = data.to_vec();
        let joined = tauri::async_runtime::spawn_blocking(move || {
            storage.write_atomic(StorageArea::Data, &rel, &bytes)
        })
        .await;
        match joined {
            Ok(Ok(())) => {
                debug!("本地上传完成: {}", file_name);
                Ok(())
            }
            Ok(Err(e)) => Err(StorageError::UploadFailed {
                file: file_name.to_string(),
                reason: format!("写入文件失败: {e}"),
            }),
            Err(e) => Err(StorageError::UploadFailed {
                file: file_name.to_string(),
                reason: format!("存储任务失败: {e}"),
            }),
        }
    }

    /// 读取文件；不存在返回 Ok(None)。
    async fn download(&self, file_name: &str) -> Result<Option<Vec<u8>>, StorageError> {
        let storage = self.clone();
        let rel = file_name.to_string();
        let joined = tauri::async_runtime::spawn_blocking(move || {
            storage.read_bytes(StorageArea::Data, &rel)
        })
        .await;
        match joined {
            Ok(Ok(content)) => Ok(content),
            Ok(Err(e)) => Err(StorageError::DownloadFailed {
                file: file_name.to_string(),
                reason: format!("读取文件失败: {e}"),
            }),
            Err(e) => Err(StorageError::DownloadFailed {
                file: file_name.to_string(),
                reason: format!("存储任务失败: {e}"),
            }),
        }
    }

    /// 返回存储根目录（Data 作用域）。
    fn target_dir_path(&self) -> String {
        self.root(StorageArea::Data).to_string_lossy().to_string()
    }

    /// 验证存储可用性：写入 → 读回比对 → 清理测试文件。
    async fn validate(&self) -> bool {
        const TEST_FILE: &str = "__zerolaunch_storage_test__.txt";
        const TEST_DATA: &[u8] = b"ZeroLaunch storage validation test";

        if self.upload(TEST_FILE, TEST_DATA).await.is_err() {
            return false;
        }
        let valid = matches!(self.download(TEST_FILE).await, Ok(Some(data)) if data == TEST_DATA);
        let _ = self.delete(TEST_FILE).await;
        valid
    }

    /// 删除文件；不存在视为成功。
    async fn delete(&self, file_name: &str) -> Result<(), StorageError> {
        let storage = self.clone();
        let rel = file_name.to_string();
        let joined =
            tauri::async_runtime::spawn_blocking(move || storage.remove(StorageArea::Data, &rel))
                .await;
        match joined {
            Ok(Ok(())) => {
                debug!("本地删除完成: {}", file_name);
                Ok(())
            }
            Ok(Err(e)) => Err(StorageError::DeleteFailed {
                file: file_name.to_string(),
                reason: format!("删除文件失败: {e}"),
            }),
            Err(e) => Err(StorageError::DeleteFailed {
                file: file_name.to_string(),
                reason: format!("存储任务失败: {e}"),
            }),
        }
    }

    /// 列出目录下指定前缀的普通文件名（不递归）。
    async fn list(&self, prefix: &str) -> Result<Vec<String>, StorageError> {
        let storage = self.clone();
        let rel = prefix.to_string();
        let joined = tauri::async_runtime::spawn_blocking(move || {
            storage.list_files(StorageArea::Data, &rel)
        })
        .await;
        match joined {
            Ok(Ok(files)) => Ok(files),
            Ok(Err(e)) => Err(StorageError::ListFailed {
                prefix: prefix.to_string(),
                reason: format!("读取目录失败: {e}"),
            }),
            Err(e) => Err(StorageError::ListFailed {
                prefix: prefix.to_string(),
                reason: format!("存储任务失败: {e}"),
            }),
        }
    }
}

/// 构造非法相对路径错误。
fn invalid_path(rel: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("非法存储相对路径: {rel}"),
    )
}

/// 递归收集目录下普通文件的修改时间（仅限本模块使用）。
fn collect_files(dir: &Path, out: &mut Vec<(SystemTime, PathBuf)>) -> io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let path = entry.path();
        if file_type.is_dir() {
            collect_files(&path, out)?;
        } else if file_type.is_file() {
            let modified = entry
                .metadata()?
                .modified()
                .unwrap_or(SystemTime::UNIX_EPOCH);
            out.push((modified, path));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造以临时目录三个子目录为根的宿主文件服务。
    fn temp_storage(dir: &Path) -> HostStorage {
        HostStorage::new(dir.join("config"), dir.join("data"), dir.join("cache"))
    }

    #[test]
    fn resolve_rejects_traversal_and_absolute_paths() {
        let dir = tempfile::tempdir().unwrap();
        let storage = temp_storage(dir.path());
        for bad in ["", "../x", "a/../../b", "/abs", "C:\\abs"] {
            assert!(storage.resolve(StorageArea::Cache, bad).is_err(), "{bad}");
        }
        let path = storage.resolve(StorageArea::Cache, "market/a.zip").unwrap();
        assert_eq!(path, dir.path().join("cache/market/a.zip"));
    }

    #[test]
    fn write_read_remove_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let storage = temp_storage(dir.path());
        storage
            .write_atomic(StorageArea::Cache, "market/meta/a.json", b"{}")
            .unwrap();
        assert_eq!(
            storage
                .read_text(StorageArea::Cache, "market/meta/a.json")
                .unwrap()
                .as_deref(),
            Some("{}")
        );
        storage
            .remove(StorageArea::Cache, "market/meta/a.json")
            .unwrap();
        assert!(storage
            .read_text(StorageArea::Cache, "market/meta/a.json")
            .unwrap()
            .is_none());
        storage
            .remove(StorageArea::Cache, "market/meta/a.json")
            .expect("删除不存在的文件应幂等成功");
    }

    #[test]
    fn prune_keeps_newest_entries_up_to_limit() {
        let dir = tempfile::tempdir().unwrap();
        let storage = temp_storage(dir.path());
        for name in ["a", "b", "c"] {
            storage
                .write_atomic(StorageArea::Cache, &format!("embed/{name}.bin"), b"x")
                .unwrap();
        }
        storage
            .prune_by_mtime(StorageArea::Cache, "embed", 2)
            .unwrap();
        let mut left: Vec<String> = std::fs::read_dir(dir.path().join("cache/embed"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        left.sort();
        assert_eq!(left.len(), 2);
    }

    #[tokio::test]
    async fn service_upload_download_delete_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let storage = temp_storage(dir.path());
        storage.upload("a.txt", b"hello").await.unwrap();
        assert!(dir.path().join("data/a.txt").exists());
        assert_eq!(
            storage.download("a.txt").await.unwrap().as_deref(),
            Some(b"hello".as_slice())
        );
        storage.delete("a.txt").await.unwrap();
        assert!(storage.download("a.txt").await.unwrap().is_none());
        storage
            .delete("a.txt")
            .await
            .expect("删除不存在的文件应幂等");
    }

    #[tokio::test]
    async fn service_upload_creates_nested_parent_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let storage = temp_storage(dir.path());
        storage.upload("a/b/c.txt", b"x").await.unwrap();
        assert_eq!(
            storage.download("a/b/c.txt").await.unwrap().as_deref(),
            Some(b"x".as_slice())
        );
    }

    #[tokio::test]
    async fn service_list_returns_file_names_only() {
        let dir = tempfile::tempdir().unwrap();
        let storage = temp_storage(dir.path());
        storage.upload("files/one.txt", b"1").await.unwrap();
        storage.upload("files/two.txt", b"2").await.unwrap();
        let mut files = storage.list("files").await.unwrap();
        files.sort();
        assert_eq!(files, vec!["one.txt", "two.txt"]);
        assert!(storage.list("missing").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn service_validate_checks_roundtrip_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let storage = temp_storage(dir.path());
        assert!(storage.validate().await);
        assert!(!dir
            .path()
            .join("data/__zerolaunch_storage_test__.txt")
            .exists());
    }
}
