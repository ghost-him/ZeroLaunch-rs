//! PluginInstaller — 插件安装/验证。
//!
//! 从 PluginManager 中提取的安装职责域，负责 zip 安装、目录安装与
//! 安装目录安全性验证。安装目录枚举由 plugin-host 提供（安装事实的唯一权威）。

use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use tracing::debug;
use walkdir::WalkDir;
use zerolaunch_plugin_api::host::path::join_within;
use zerolaunch_plugin_protocol::manifest::PLUGIN_ID_RE;
use zerolaunch_plugin_protocol::Manifest;

use super::plugin_info::InstallError;

/// 插件安装器，封装 zip/目录安装和目录扫描逻辑。
pub(crate) struct PluginInstaller {
    plugins_dir: PathBuf,
}

impl PluginInstaller {
    /// 创建安装器，指定插件根目录。
    pub(crate) fn new(plugins_dir: PathBuf) -> Self {
        Self { plugins_dir }
    }

    /// 从 .zip 文件安装插件到 `plugins_dir/<plugin_id>/`。
    pub(crate) fn install_from_zip(&self, zip_path: &Path) -> Result<PathBuf, InstallError> {
        let file = std::fs::File::open(zip_path)?;
        let mut archive = zip::ZipArchive::new(file)?;

        let (manifest, names) = read_zip_manifest(zip_path, &mut archive)?;

        let plugin_id = &manifest.plugin.id;
        // 先用反向域名正则校验 ID 再拼装目标目录：恶意 ID（如含 `/`/`..`）会让
        // join/create_dir_all 逃出 plugins_dir；完整 manifest 校验在 load 阶段
        // 才执行，届时目录已落盘、回滚还会删除目录外的路径。
        validate_plugin_id(plugin_id)?;
        let target_dir = self.plugins_dir.join(plugin_id);

        if target_dir.exists() {
            return Err(InstallError::AlreadyInstalled(plugin_id.clone()));
        }

        std::fs::create_dir_all(&target_dir)?;

        let common_prefix = find_common_prefix(&names);

        // 第二遍：解压所有文件
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)?;
            let name = entry.name()?.into_owned();

            let relative = if let Some(rest) = name.strip_prefix(&common_prefix) {
                let trimmed = rest.trim_start_matches('/');
                if trimmed.is_empty() {
                    continue;
                }
                trimmed
            } else {
                &name
            };

            if relative.is_empty() {
                continue;
            }

            let out_path = match join_within(&target_dir, relative) {
                Some(path) => path,
                None if Path::new(relative)
                    .components()
                    .all(|c| matches!(c, Component::CurDir)) =>
                {
                    // `./` 之类的纯当前目录条目：无实际内容，跳过而非中断安装
                    continue;
                }
                None => {
                    return Err(InstallError::Manifest(format!(
                        "unsafe path in zip: {relative}"
                    )));
                }
            };
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)?;
            }

            if entry.is_dir() {
                std::fs::create_dir_all(&out_path)?;
            } else {
                let mut out_file = std::fs::File::create(&out_path)?;
                std::io::copy(&mut entry, &mut out_file)?;
            }
        }

        verify_install_dir(&target_dir)?;

        Ok(target_dir)
    }

    /// 返回前校验 id 格式：调用方（覆盖安装预清理）会在完整 manifest 校验
    /// 之前用该 id 拼装目录并删除旧目录，必须在此处先拦截非法 id。
    pub(crate) fn plugin_id_of(&self, source_path: &Path) -> Result<String, InstallError> {
        let plugin_id = self.read_package_manifest(source_path)?.plugin.id;
        validate_plugin_id(&plugin_id)?;
        Ok(plugin_id)
    }

    /// 读取插件包的 manifest（zip 或插件目录），不执行安装、不校验安装目录。
    /// 供安装确认页预检展示：目录直接读 manifest.toml，zip 复用 read_zip_manifest 查找根 manifest.toml。
    pub(crate) fn read_package_manifest(
        &self,
        source_path: &Path,
    ) -> Result<Manifest, InstallError> {
        let manifest = if source_path.is_dir() {
            let manifest_path = source_path.join("manifest.toml");
            if !manifest_path.exists() {
                return Err(InstallError::Manifest(
                    "manifest.toml not found in source directory".into(),
                ));
            }
            let content = std::fs::read_to_string(&manifest_path)?;
            toml::from_str(&content)
                .map_err(|e| InstallError::Manifest(format!("invalid manifest: {}", e)))?
        } else {
            let file = std::fs::File::open(source_path)?;
            let mut archive = zip::ZipArchive::new(file)?;
            read_zip_manifest(source_path, &mut archive)?.0
        };
        Ok(manifest)
    }

    /// 从目录复制安装插件到 `plugins_dir/<plugin_id>/`。
    pub(crate) fn install_from_dir(&self, source_dir: &Path) -> Result<PathBuf, InstallError> {
        let manifest_path = source_dir.join("manifest.toml");
        if !manifest_path.exists() {
            return Err(InstallError::Manifest(
                "manifest.toml not found in source directory".into(),
            ));
        }

        let manifest_content = std::fs::read_to_string(&manifest_path)?;
        let manifest: Manifest = toml::from_str(&manifest_content)
            .map_err(|e| InstallError::Manifest(format!("invalid manifest: {}", e)))?;

        let plugin_id = &manifest.plugin.id;
        // 先用反向域名正则校验 ID 再拼装目标目录：恶意 ID（如含 `/`/`..`）会让
        // join/create_dir_all 逃出 plugins_dir；完整 manifest 校验在 load 阶段
        // 才执行，届时目录已落盘、回滚还会删除目录外的路径。
        validate_plugin_id(plugin_id)?;
        let target_dir = self.plugins_dir.join(plugin_id);

        if target_dir.exists() {
            return Err(InstallError::AlreadyInstalled(plugin_id.clone()));
        }

        copy_dir_recursive(source_dir, &target_dir)?;
        verify_install_dir(&target_dir)?;

        Ok(target_dir)
    }
}

// ── 私有辅助函数 ─────────────────────────────────────────────────

/// 校验插件 ID 符合反向域名正则（与 plugin-host validate_manifest 同源）。
///
/// 必须在 `plugins_dir.join(plugin_id)` 之前调用：install 路径在 load 阶段
/// 之前不会校验 manifest，含 `/`/`..` 的恶意 ID 会让 join/create_dir_all
/// 逃出 plugins_dir，且回滚 `remove_dir_all` 会删除逃逸目录。
pub(crate) fn validate_plugin_id(id: &str) -> Result<(), InstallError> {
    static COMPILED_PLUGIN_ID_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(PLUGIN_ID_RE).expect("PLUGIN_ID_RE 常量必须是合法正则"));
    if !COMPILED_PLUGIN_ID_RE.is_match(id) {
        return Err(InstallError::Manifest(format!("插件 ID 格式非法: {id}")));
    }
    Ok(())
}

/// 读取 zip 内 manifest.toml 与全部条目名（公共前缀计算所需）。
/// 提取为独立函数：覆盖安装时需在解压前解析出 plugin_id 判断目标目录，
/// 与 install_from_zip 复用同一「找 manifest + 收集条目」逻辑。
fn read_zip_manifest(
    zip_path: &Path,
    archive: &mut zip::ZipArchive<std::fs::File>,
) -> Result<(Manifest, Vec<String>), InstallError> {
    let mut manifest_content = String::new();
    let mut find_manifest = false;
    let mut names = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let name = entry.name()?.into_owned();
        if name == "manifest.toml" {
            entry.read_to_string(&mut manifest_content)?;
            find_manifest = true;
        }
        names.push(name);
    }

    if !find_manifest {
        return Err(InstallError::Manifest(format!(
            "manifest.toml not found in zip: {}",
            zip_path.to_string_lossy()
        )));
    }

    let manifest: Manifest = toml::from_str(&manifest_content)
        .map_err(|e| InstallError::Manifest(format!("invalid manifest: {}", e)))?;
    Ok((manifest, names))
}

/// 校验安装目录内无符号链接和路径遍历（使用 walkdir 递归遍历）。
fn verify_install_dir(target_dir: &Path) -> Result<(), InstallError> {
    let canonical_target = target_dir
        .canonicalize()
        .map_err(|e| InstallError::Manifest(format!("cannot canonicalize target dir: {}", e)))?;

    for entry in WalkDir::new(target_dir).follow_links(false) {
        let entry = entry.map_err(|e| InstallError::Manifest(format!("walk error: {}", e)))?;
        let path = entry.path();

        if entry.file_type().is_symlink() {
            return Err(InstallError::Manifest(format!(
                "symlinks not allowed: {}",
                path.display()
            )));
        }

        let canonical = path.canonicalize().map_err(|e| {
            InstallError::Manifest(format!("cannot canonicalize {}: {}", path.display(), e))
        })?;
        if !canonical.starts_with(&canonical_target) {
            return Err(InstallError::Manifest(format!(
                "path traversal detected: {}",
                path.display()
            )));
        }
    }
    Ok(())
}

/// 找到 zip 内所有条目的公共路径前缀。
///
/// 例如所有条目都以 `my-plugin/` 开头 → 返回 `"my-plugin"`，
/// 解压时会剥掉这层目录。如果条目没有公共前缀（比如所有文件都
/// 在 zip 根目录），返回空字符串，解压时不剥任何前缀。
fn find_common_prefix(names: &[String]) -> String {
    if names.is_empty() {
        return String::new();
    }

    let first = &names[0];
    let first_dir = match first.find('/') {
        Some(idx) => &first[..idx],
        None => {
            debug!("find_common_prefix: first entry has no '/', no prefix to strip ({first})");
            return String::new();
        }
    };

    let prefix_with_slash = format!("{}/", first_dir);
    for name in &names[1..] {
        if !name.starts_with(&prefix_with_slash) {
            debug!(
                "find_common_prefix: no common prefix (\"{name}\" does not start with \"{prefix_with_slash}\")"
            );
            return String::new();
        }
    }

    debug!("find_common_prefix: using prefix \"{first_dir}\"");
    first_dir.to_string()
}

/// 递归复制目录（使用 walkdir 避免手动递归）。
fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    for entry in WalkDir::new(src) {
        let entry = entry?;
        let relative = entry.path().strip_prefix(src).unwrap();
        let dst_path = dst.join(relative);
        if entry.file_type().is_dir() {
            std::fs::create_dir_all(&dst_path)?;
        } else {
            if let Some(parent) = dst_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(entry.path(), &dst_path)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::validate_plugin_id;
    use super::PluginInstaller;
    use std::fs::File;
    use std::io::Write as _;

    /// 测试用最小合法 manifest（[plugin] 必需字段；runtime/components/ui/icon 均走默认）。
    const SAMPLE_MANIFEST: &str = r#"
[plugin]
id = "com.example.sample"
name = "Sample Plugin"
version = "1.2.3"
description = "预检测试插件"
author = "tester"
mode = "inline"
triggerKeywords = []
supportedOs = ["windows"]
priority = 100

[components]
provides = ["data_source"]
"#;

    #[test]
    fn read_package_manifest_from_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("manifest.toml"), SAMPLE_MANIFEST).unwrap();
        let installer = PluginInstaller::new(dir.path().join("plugins"));

        let manifest = installer.read_package_manifest(dir.path()).unwrap();
        assert_eq!(manifest.plugin.id, "com.example.sample");
        assert_eq!(manifest.plugin.name, "Sample Plugin");
        assert_eq!(manifest.plugin.version, "1.2.3");
    }

    #[test]
    fn read_package_manifest_from_zip() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("sample.zip");
        let file = File::create(&zip_path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        writer
            .start_file("manifest.toml", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(SAMPLE_MANIFEST.as_bytes()).unwrap();
        writer.finish().unwrap();
        let installer = PluginInstaller::new(dir.path().join("plugins"));

        let manifest = installer.read_package_manifest(&zip_path).unwrap();
        assert_eq!(manifest.plugin.id, "com.example.sample");
        assert_eq!(manifest.plugin.version, "1.2.3");
    }

    #[test]
    fn read_package_manifest_reports_missing_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let installer = PluginInstaller::new(dir.path().join("plugins"));
        let err = installer.read_package_manifest(dir.path()).unwrap_err();
        assert!(
            err.to_string().contains("manifest.toml not found"),
            "unexpected error: {}",
            err
        );
    }

    #[test]
    fn install_from_zip_rejects_parent_dir_entry() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("evil.zip");
        let file = File::create(&zip_path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        writer
            .start_file("manifest.toml", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(SAMPLE_MANIFEST.as_bytes()).unwrap();
        writer
            .start_file("../evil.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"pwn").unwrap();
        writer.finish().unwrap();

        let installer = PluginInstaller::new(dir.path().join("plugins"));
        let err = installer.install_from_zip(&zip_path).unwrap_err();
        assert!(err.to_string().contains("unsafe path in zip"), "{err}");
    }

    #[test]
    fn install_from_zip_skips_cur_dir_entry() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("cur-dir.zip");
        let file = File::create(&zip_path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        writer
            .start_file("manifest.toml", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(SAMPLE_MANIFEST.as_bytes()).unwrap();
        writer
            .add_directory("./", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.finish().unwrap();

        let installer = PluginInstaller::new(dir.path().join("plugins"));
        let target = installer.install_from_zip(&zip_path).unwrap();
        assert!(target.join("manifest.toml").exists());
    }

    #[test]
    fn validate_plugin_id_accepts_reverse_domain() {
        assert!(validate_plugin_id("com.example.plugin").is_ok());
        assert!(validate_plugin_id("io.github.user.my-plugin").is_ok());
        assert!(validate_plugin_id("a.b").is_ok());
    }

    #[test]
    fn validate_plugin_id_rejects_path_traversal() {
        // 含 `/` 与 `..` 的 ID 会逃出 plugins_dir，必须在 join 前被拒绝
        assert!(validate_plugin_id("a.b/../../../evil").is_err());
        assert!(validate_plugin_id("a.b/..").is_err());
        assert!(validate_plugin_id("..").is_err());
        assert!(validate_plugin_id("no-dots").is_err());
        assert!(validate_plugin_id("Uppercase.plugin").is_err());
    }
}
