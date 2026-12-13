//! 路径安全规则：单段名校验与安全相对路径拼接。
//!
//! 宿主缓存、插件资源、存储服务与安装解压共用这一套词法规则；
//! 只做纯内存路径解析，不访问文件系统（符号链接等由调用方另行 canonicalize）。

use std::path::{Component, Path, PathBuf};

/// 判断字符串是否为单个普通路径组件（普通文件名或目录名）。
/// 拒绝空串、`.`、`..`、含分隔符（含尾随分隔符）的路径与盘符/根前缀。
pub fn is_single_component(segment: &str) -> bool {
    Path::new(segment)
        .file_name()
        .is_some_and(|name| name == std::ffi::OsStr::new(segment))
}

/// 判断相对路径是否安全：非空，组件只允许普通名与 `.`，拒绝根、盘符与任何 `..`。
pub fn is_safe_relative_path(rel: &str) -> bool {
    push_relative(Path::new(""), rel).is_some()
}

/// 把安全相对路径拼到 `base` 下；相对路径为空或含不安全组件时返回 None。
pub fn join_within(base: &Path, rel: &str) -> Option<PathBuf> {
    push_relative(base, rel)
}

/// 按组件把相对路径追加到 `base`，同时完成安全裁决。
fn push_relative(base: &Path, rel: &str) -> Option<PathBuf> {
    if rel.is_empty() {
        return None;
    }
    let mut path = base.to_path_buf();
    let mut has_normal = false;
    for component in Path::new(rel).components() {
        match component {
            Component::Normal(part) => {
                has_normal = true;
                path.push(part);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    has_normal.then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_component_accepts_names() {
        for name in ["plugin.id", "model-embedding", "icon.png", "ui"] {
            assert!(is_single_component(name), "{name}");
        }
    }

    #[test]
    fn single_component_rejects_path_shapes() {
        for name in ["", ".", "..", "a/b", "/abs", "../other", "a/.."] {
            assert!(!is_single_component(name), "{name}");
        }
    }

    #[test]
    fn single_component_rejects_trailing_separator() {
        for name in ["a/", "a//", "a/.", "./a"] {
            assert!(!is_single_component(name), "{name}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn single_component_rejects_drive_prefix() {
        for name in ["C:\\evil", "D:", "C:evil"] {
            assert!(!is_single_component(name), "{name}");
        }
    }

    #[test]
    fn relative_path_accepts_nested_names() {
        for rel in ["a", "a/b.txt", "ui/panel.mjs", "a/./b"] {
            assert!(is_safe_relative_path(rel), "{rel}");
        }
    }

    #[test]
    fn relative_path_rejects_traversal() {
        for rel in ["", ".", "..", "../x", "a/../../b", "/abs", "a/.."] {
            assert!(!is_safe_relative_path(rel), "{rel}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn relative_path_rejects_drive_prefix() {
        for rel in ["C:\\abs", "C:evil", "D:/x"] {
            assert!(!is_safe_relative_path(rel), "{rel}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn relative_path_rejects_backslash_traversal() {
        for rel in ["a\\..\\b", "..\\x", "a\\b\\..\\..\\c"] {
            assert!(!is_safe_relative_path(rel), "{rel}");
        }
    }

    #[test]
    fn join_within_appends_safe_relative_path() {
        let joined = join_within(Path::new("C:/cache/plugin"), "ui/panel.mjs")
            .expect("安全相对路径应拼接成功");
        assert_eq!(joined, Path::new("C:/cache/plugin/ui/panel.mjs"));
    }

    #[test]
    fn join_within_rejects_unsafe_relative_path() {
        for rel in ["", "..", "../x", "a/../../b", "/abs"] {
            assert!(
                join_within(Path::new("C:/cache/plugin"), rel).is_none(),
                "{rel}"
            );
        }
    }
}
