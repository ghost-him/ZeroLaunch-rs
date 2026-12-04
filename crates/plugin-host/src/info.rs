//! 插件展示条目 —— 插件管理页 / CLI 的插件级视图。
//!
//! 字段权威是 `PluginMetadata`（第三方取自清单，内置由代码声明）；本类型只追加
//! 运行态三件事：进程状态、启用态、已注册组件 id。构造必须经 `from_metadata`，
//! 不再允许各处自行拼装，避免同一行数据出现多份字段来源。

use serde::Serialize;
use zerolaunch_plugin_api::plugin::{PluginKind, PluginMetadata, PluginMode, PluginTrigger};

use crate::manager::PluginRuntimeState;

/// 插件列表 / 详情共用的插件级条目（跨 IPC 序列化，键名为 camelCase）。
#[derive(Debug, Clone, Serialize)]
pub struct PluginInfo {
    /// 插件 id。序列化键名 `pluginId`。
    #[serde(rename = "pluginId")]
    pub plugin_id: String,
    #[serde(rename = "name")]
    pub name: String,
    #[serde(rename = "version")]
    pub version: String,
    #[serde(rename = "description")]
    pub description: String,
    #[serde(rename = "author")]
    pub author: String,
    /// 运行状态：已加载取进程状态，未加载固定为 error。
    #[serde(rename = "state")]
    pub state: PluginRuntimeState,
    /// 是否启用：插件自身 Plugin 组件的启用态；未加载恒为 false。
    #[serde(rename = "enabled")]
    pub enabled: bool,
    /// 插件种类：内置或第三方。
    #[serde(rename = "kind", default)]
    pub kind: PluginKind,
    #[serde(rename = "priority")]
    pub priority: u32,
    /// 可卸载（仅磁盘安装的第三方插件）。
    #[serde(rename = "canUninstall")]
    pub can_uninstall: bool,
    /// 可重载（仅磁盘安装的第三方插件）。
    #[serde(rename = "canReload")]
    pub can_reload: bool,
    /// 可查看进程日志（仅第三方插件有子进程）。
    #[serde(rename = "canViewLogs")]
    pub can_view_logs: bool,
    /// 可切换启用态（未加载的第三方插件无组件可写）。
    #[serde(rename = "canToggle")]
    pub can_toggle: bool,
    /// 触发方式：关键词与动态说明互斥（结构上不可同时存在）。
    #[serde(rename = "trigger")]
    pub trigger: PluginTrigger,
    /// 完整输入示例（可空）：设置页插件条目展示的照抄示例。
    #[serde(rename = "triggerExample", default)]
    pub trigger_example: Option<String>,
    /// 全局唤醒快捷键（如 "Ctrl+E"），可空。
    #[serde(rename = "hotkey", default)]
    pub hotkey: Option<String>,
    /// 插件显示图标（data URL），可空表示无图标。
    #[serde(rename = "icon", default)]
    pub icon: Option<String>,
    /// 插件形态：inline = 行内插件；panel = 独立插件（唯一权威依据）。
    #[serde(rename = "mode", default)]
    pub mode: PluginMode,
}

impl PluginInfo {
    /// 由插件元数据投影为展示条目。
    /// 参数：meta - 插件级元数据（字段唯一来源）；state - 进程状态；
    /// enabled - 插件级启用态（Plugin 组件的启用态；其 id 恒等于插件 id）。
    /// 返回：IPC 展示条目；能力位由 kind/state 在此统一派生。
    pub fn from_metadata(meta: &PluginMetadata, state: PluginRuntimeState, enabled: bool) -> Self {
        let third_party = meta.kind == PluginKind::ThirdParty;
        let can_toggle = !(third_party && matches!(state, PluginRuntimeState::Error));
        Self {
            plugin_id: meta.id.clone(),
            name: meta.name.clone(),
            version: meta.version.clone(),
            description: meta.description.clone(),
            author: meta.author.clone(),
            state,
            enabled,
            kind: meta.kind,
            priority: meta.priority,
            can_uninstall: third_party,
            can_reload: third_party,
            can_view_logs: third_party,
            can_toggle,
            trigger: meta.trigger.clone(),
            trigger_example: display_example(meta),
            hotkey: meta.hotkey.clone(),
            icon: meta.icon.clone(),
            mode: meta.mode,
        }
    }
}

/// 展示用输入示例：按宿主路由规则补全提交信号，作者只写用户实际键入的内容。
///
/// 路由入口（`SessionDispatcher::locate_plugin`）要求输入含空格才会提交判定，而
/// 自定义判定插件（`PluginTrigger::is_custom_match`，即无触发词的形态检测器）的示例
/// 不含触发词、也就没有空格，故展示时补一个尾随空格。关键词插件的示例形如
/// 「触发词 + 空格 + 内容」自带提交信号；面板插件经热键/候选唤醒，不走路由入口。
///
/// 参数：meta - 插件级元数据（形态、触发方式、声明示例的唯一来源）。
/// 返回：可直接照抄的示例；未声明示例或去空白后为空时返回 `None`。
fn display_example(meta: &PluginMetadata) -> Option<String> {
    let example = meta.trigger_example.as_deref()?.trim_end();
    if example.is_empty() {
        return None;
    }
    let needs_commit_space = meta.mode == PluginMode::Inline && meta.trigger.is_custom_match();
    Some(if needs_commit_space {
        format!("{example} ")
    } else {
        example.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::display_example;
    use zerolaunch_plugin_api::plugin::{PluginKind, PluginMetadata, PluginMode, PluginTrigger};

    /// 构造测试元数据：只关心形态、触发方式与示例。
    fn meta(mode: PluginMode, trigger: PluginTrigger, example: Option<&str>) -> PluginMetadata {
        PluginMetadata {
            id: "test.plugin".into(),
            name: "测试".into(),
            version: "1.0.0".into(),
            description: String::new(),
            author: String::new(),
            trigger,
            trigger_example: example.map(str::to_string),
            supported_os: Vec::new(),
            priority: 0,
            kind: PluginKind::Builtin,
            hotkey: None,
            icon: None,
            mode,
        }
    }

    /// 宿主补提交信号：自定义判定的行内插件（无触发词）示例补尾随空格，作者无需自己写。
    #[test]
    fn appends_committed_space_for_detector_examples() {
        let description = PluginTrigger::Description {
            description: "输入形如本地路径时自动命中".into(),
        };
        assert_eq!(
            display_example(&meta(PluginMode::Inline, description, Some(r"C:\Windows"))),
            Some(r"C:\Windows ".to_string())
        );
        // 作者已带尾随空格时不重复补
        assert_eq!(
            display_example(&meta(PluginMode::Inline, PluginTrigger::None, Some("a "))),
            Some("a ".to_string())
        );
    }

    /// 关键词插件与面板插件不补空格：前者示例自带触发词空格，后者不走路由入口。
    #[test]
    fn keeps_examples_without_commit_signal() {
        let keywords = PluginTrigger::Keywords {
            keywords: vec!["=".into()],
        };
        assert_eq!(
            display_example(&meta(PluginMode::Inline, keywords.clone(), Some("= 1+1"))),
            Some("= 1+1".to_string())
        );
        assert_eq!(
            display_example(&meta(PluginMode::Panel, keywords, Some("Ctrl+E"))),
            Some("Ctrl+E".to_string())
        );
        // 面板形态即使自定义判定也不补：唤醒不走路由入口
        assert_eq!(
            display_example(&meta(
                PluginMode::Panel,
                PluginTrigger::Description {
                    description: "面板插件".into()
                },
                Some("panel-plugin"),
            )),
            Some("panel-plugin".to_string())
        );
        assert_eq!(
            display_example(&meta(PluginMode::Inline, PluginTrigger::None, None)),
            None
        );
        assert_eq!(
            display_example(&meta(PluginMode::Inline, PluginTrigger::None, Some("   "))),
            None
        );
    }
}
