//! 宿主内置图标资源表（图标名 → 文件系统绝对路径）。

use std::collections::HashMap;
use std::path::PathBuf;

/// 宿主内置图标资源表 —— 组装期把内置图标文件名解析为绝对路径。
///
/// 仅在宿主侧使用：`bootstrap` 构造后交给 `HostApi` 的 `app_icon_paths`，
/// 单元测试用固定目录构造。不进入插件契约，插件经 `HostApi::get_app_icon_path` 读取。
pub struct AppResourceService {
    /// 图标名称到文件系统绝对路径的映射；键为内置图标名，构造后只读。
    icon_paths: HashMap<String, String>,
}

impl AppResourceService {
    /// 创建资源表并注册全部内置图标。
    ///
    /// 参数：
    /// - icons_dir: 图标目录的完整路径（由调用方按 exe 同级目录解析）。
    ///
    /// 返回：已填充图标路径映射的资源表。
    pub fn new(icons_dir: String) -> Self {
        let icons_dir_path = PathBuf::from(&icons_dir);

        let icons = [
            // 托盘图标使用高清源，供 Windows 缩放到 32x32 呈现
            ("tray_icon", "128x128@2x.png"),
            ("web_pages", "web_pages.png"),
            ("tips", "tips.png"),
            ("terminal", "terminal.png"),
            ("settings", "settings.png"),
            ("refresh", "refresh.png"),
            ("register", "register.png"),
            ("game", "game.png"),
            ("exit", "exit.png"),
        ];

        let icon_paths = icons
            .into_iter()
            .map(|(name, filename)| {
                let path = icons_dir_path.join(filename);
                (name.to_string(), path.to_string_lossy().to_string())
            })
            .collect();

        Self { icon_paths }
    }

    /// 根据图标名称获取对应的文件系统路径。
    ///
    /// 参数：
    /// - name: 图标名称（如 "tray_icon", "web_pages", "tips" 等）。
    ///
    /// 返回：已注册则返回路径，否则返回 None。
    pub fn get_icon_path(&self, name: &str) -> Option<String> {
        self.icon_paths.get(name).cloned()
    }

    /// 取出图标名到路径的映射（宿主装配 `HostApi` 时使用）。
    ///
    /// 返回：持有的键值对集合。
    pub fn into_paths(self) -> HashMap<String, String> {
        self.icon_paths
    }
}
