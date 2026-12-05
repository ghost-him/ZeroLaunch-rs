use async_trait::async_trait;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

use zerolaunch_plugin_api::config::{
    ComponentCore, ComponentType, ConfigError, Configurable, SettingDefinition,
};

use crate::core::config::setting_builders::SchemaBuilder;
use crate::plugin_framework::builtin_registry::{ConfigEntry, InventoryContext};

/// 固定面板配置组件 ID —— 组件注册、设置页匹配与宿主读写共用的唯一来源。
pub const PINNED_PANEL_CONFIG_ID: &str = "pinned-panel-config";

/// 单个固定项（设置段 `items` 数组元素）。
///
/// 数据来源：`ConfigManager` 中组件 `pinned-panel-config` 的 settings 段；
/// 数组顺序即面板展示顺序（右键「固定到面板」追加到末尾）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PinnedPanelEntry {
    /// 显示名称（面板磁贴文案）。
    #[serde(rename = "name", default)]
    pub name: String,
    /// 目标类型：`TargetType::as_str` 词表（`Path`/`App`/`File`/`Url`/`Command`/`BuiltinCommand`/`Plugin`）。
    #[serde(rename = "target_type", default)]
    pub target_type: String,
    /// 目标值（`ExecutionTarget::payload`：路径 / 应用 id / 文件路径 / 网址 / 命令行 / 插件 id）。
    #[serde(rename = "target", default)]
    pub target: String,
    /// 图标 data URL（固定时解析写入；手填条目为空时渲染侧按需解析并以内存缓存复用）。
    #[serde(rename = "icon", default)]
    pub icon: String,
    /// 固定时捕获的默认动作 ID（与列表回车语义一致，执行时经 resolve 校验）。
    #[serde(rename = "action_id", default)]
    pub action_id: String,
}

/// 固定面板的持久化设置（`apply_settings` 时写入，宿主渲染/执行时读取）。
///
/// 数据来源：`ConfigManager` 中组件 `pinned-panel-config` 的 settings 段。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PinnedPanelSettings {
    /// 固定项列表（数组顺序即面板展示顺序）。
    #[serde(rename = "items", default)]
    pub items: Vec<PinnedPanelEntry>,
}

/// 固定面板配置组件（宿主内置功能的数据底座，非插件）。
///
/// 纯配置组件（`ConfigEntry`，仅实现 `Configurable`）：右键「固定到面板」经
/// `SessionDispatcher::pin_candidate` 落盘此处；空查询时宿主直接读此渲染面板，
/// 不经插件注册表（插件管理页无此条目，启用开关不影响展示）。
pub struct PinnedPanelConfig {
    /// 组件 ID、名称、类型等基础元数据。
    core: ComponentCore,
    /// 固定面板设置（内部可变性：`apply_settings` 时写入）。
    settings: RwLock<PinnedPanelSettings>,
}

impl PinnedPanelConfig {
    /// 创建固定面板配置组件（空固定项表）。
    pub fn new() -> Self {
        Self {
            core: ComponentCore::new(
                PINNED_PANEL_CONFIG_ID.to_string(),
                t_key!("pinned-panel-config", "name").to_string(),
                t_key!("pinned-panel-config", "description").to_string(),
                ComponentType::Core,
                46,
            ),
            settings: RwLock::new(PinnedPanelSettings::default()),
        }
    }
}

impl Default for PinnedPanelConfig {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Configurable for PinnedPanelConfig {
    fn core(&self) -> &ComponentCore {
        &self.core
    }

    fn setting_schema(&self) -> Vec<SettingDefinition> {
        vec![SchemaBuilder::array(
            "items",
            t_key!("pinned-panel-config", "fields.items.label"),
            t_key!("pinned-panel-config", "fields.items.desc"),
        )
        .note(t_key!("pinned-panel-config", "fields.items.note"))
        .group(t_key!("pinned-panel-config", "groups.items"))
        .order(1)
        .object_items(vec![
            SchemaBuilder::text(
                "name",
                t_key!("pinned-panel-config", "fields.name.label"),
                t_key!("pinned-panel-config", "fields.name.desc"),
            )
            .default("")
            .build_field(),
            SchemaBuilder::select(
                "target_type",
                t_key!("pinned-panel-config", "fields.target_type.label"),
                t_key!("pinned-panel-config", "fields.target_type.desc"),
            )
            .options_with_labels(&[
                (
                    "Path",
                    t_key!("pinned-panel-config", "options.target_type.path"),
                ),
                (
                    "App",
                    t_key!("pinned-panel-config", "options.target_type.app"),
                ),
                (
                    "File",
                    t_key!("pinned-panel-config", "options.target_type.file"),
                ),
                (
                    "Url",
                    t_key!("pinned-panel-config", "options.target_type.url"),
                ),
                (
                    "Command",
                    t_key!("pinned-panel-config", "options.target_type.command"),
                ),
                (
                    "BuiltinCommand",
                    t_key!("pinned-panel-config", "options.target_type.builtin_command"),
                ),
                (
                    "Plugin",
                    t_key!("pinned-panel-config", "options.target_type.plugin"),
                ),
            ])
            .default("Path")
            .build_field(),
            SchemaBuilder::text(
                "target",
                t_key!("pinned-panel-config", "fields.target.label"),
                t_key!("pinned-panel-config", "fields.target.desc"),
            )
            .note(t_key!("pinned-panel-config", "fields.target.note"))
            .default("")
            .build_field(),
            // 图标 data URL 不进表格 UI（base64 无可编辑性），靠 DynamicForm 全量合并保留。
            SchemaBuilder::text(
                "icon",
                t_key!("pinned-panel-config", "fields.icon.label"),
                t_key!("pinned-panel-config", "fields.icon.desc"),
            )
            .visible(false)
            .default("")
            .build_field(),
            // 固定时捕获的默认动作 ID 不进表格 UI（右键固定时写入，手填条目缺省回落平台默认）。
            SchemaBuilder::text(
                "action_id",
                t_key!("pinned-panel-config", "fields.action_id.label"),
                t_key!("pinned-panel-config", "fields.action_id.desc"),
            )
            .visible(false)
            .default("")
            .build_field(),
        ])
        .table_ui()
        .default(serde_json::json!([]))
        .build()]
    }

    fn get_settings(&self) -> serde_json::Value {
        serde_json::to_value(&*self.settings.read()).unwrap_or_default()
    }

    async fn apply_settings(&self, settings: serde_json::Value) -> Result<(), ConfigError> {
        // 解析失败拒绝保存：unwrap_or_default 会整体静默清空用户已固定的条目。
        let parsed = serde_json::from_value::<PinnedPanelSettings>(settings)
            .map_err(|e| ConfigError::ValidationFailed(format!("固定面板设置解析失败: {e}")))?;
        *self.settings.write() = parsed;
        Ok(())
    }

    fn get_default_settings(&self) -> serde_json::Value {
        serde_json::to_value(PinnedPanelSettings::default()).unwrap_or_default()
    }
}

fn build_pinned_panel_config(_ctx: &InventoryContext) -> std::sync::Arc<dyn Configurable> {
    std::sync::Arc::new(PinnedPanelConfig::new())
}

::inventory::submit! {
    ConfigEntry {
        component_id: PINNED_PANEL_CONFIG_ID,
        priority: 46,
        factory: build_pinned_panel_config,
    }
}
