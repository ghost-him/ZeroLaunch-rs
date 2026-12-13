//! 目录按修改时间淘汰的共享实现。
//!
//! 宿主缓存与插件作用域缓存都按「文件数上限 + 最旧优先」淘汰，
//! 遍历与删除逻辑只在此处维护一份。

use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// 递归删除目录内最旧文件，使文件总数不超过 max_entries。
///
/// 参数：dir - 目标目录；max_entries - 保留条数上限。
/// 返回：遍历失败返回 IO 错误；目录不存在视为已满足。
/// 说明：单个文件删除失败不中断清理，残留条目由下次清理继续处理。
pub fn prune_by_mtime(dir: &Path, max_entries: usize) -> io::Result<()> {
    let mut files = Vec::new();
    collect_files(dir, &mut files)?;
    if files.len() <= max_entries {
        return Ok(());
    }
    files.sort_by_key(|(modified, _)| *modified);
    let remove_count = files.len() - max_entries;
    for (_, path) in files.into_iter().take(remove_count) {
        let _ = std::fs::remove_file(path);
    }
    Ok(())
}

/// 递归收集目录内普通文件的修改时间；目录不存在时视为空目录。
fn collect_files(dir: &Path, out: &mut Vec<(SystemTime, PathBuf)>) -> io::Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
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
