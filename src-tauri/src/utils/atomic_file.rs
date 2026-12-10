use std::io::Write;
use std::path::Path;

/// 原子写入文本文件：先写同目录下的 `.tmp` 再 rename 覆盖目标。
///
/// 参数：path - 目标路径（父目录不存在时自动创建）；content - 完整文件内容。
/// 返回：创建目录、写入或重命名失败时的 IO 错误。
/// 说明：写入中断或崩溃只会留下 `.tmp`，目标文件保持上一次的完整内容。
pub fn write_atomic(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // 先写临时文件：在写入句柄上 sync_all 才会把数据真正刷入磁盘
    // （只读句柄上的 sync_all 在 Windows 上不生效）。
    let tmp_path = path.with_extension("tmp");
    {
        let mut file = std::fs::File::create(&tmp_path)?;
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
    }
    // 在 Windows 上，rename 在同一卷内是原子操作
    std::fs::rename(&tmp_path, path)
}
