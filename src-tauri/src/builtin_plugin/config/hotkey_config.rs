use crate::core::config::setting_builders::SchemaBuilder;
use crate::sdk::HostApi;
use async_trait::async_trait;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tracing::{info, warn};
use zerolaunch_plugin_api::config::{
    ComponentCore, ComponentType, ConfigError, Configurable, DataActionBinding, SettingDefinition,
};
use zerolaunch_plugin_api::services::hotkey::types::{Hotkey, HotkeyConfig, HotkeyRegistration};
use zerolaunch_plugin_api::ExecutionTarget;

/// 快捷键设置的强类型配置结构（持久化于 `hotkey-config`，键名 snake_case）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HotkeySettings {
    /// 呼出/隐藏搜索栏的全局快捷键，空串表示不设置。
    #[serde(rename = "open_search_bar", default = "default_open_search_bar")]
    pub open_search_bar: String,
    /// 是否启用双击 Ctrl 呼出搜索栏。
    #[serde(rename = "double_click_ctrl", default)]
    pub double_click_ctrl: bool,
    /// 快捷启动绑定：每条把全局快捷键直接绑定到一个候选项。
    #[serde(rename = "quick_launch", default)]
    pub quick_launch: Vec<QuickLaunchEntry>,
}

/// 快捷启动条目 —— 一条「全局快捷键 → 候选项」绑定（持久化于 `hotkey-config.quick_launch`）。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct QuickLaunchEntry {
    /// 全局快捷键，格式同 `open_search_bar`（如 "Ctrl+L"），必须带修饰键。
    #[serde(rename = "hotkey", default)]
    pub hotkey: String,
    /// 选中的候选项快照。
    #[serde(rename = "candidate", default)]
    pub candidate: QuickLaunchCandidate,
}

/// 快捷启动选中的候选项快照 —— 保存展示名与执行目标 JSON，热键触发时无需再查候选索引。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct QuickLaunchCandidate {
    /// 候选项展示名（通知与日志用）。
    #[serde(rename = "name", default)]
    pub name: String,
    /// 执行目标的 JSON 序列化（由候选注册表下发，如 `{"path":"C:\\app.exe"}`）。
    #[serde(rename = "target_json", default)]
    pub target_json: String,
}

/// 已解析的快捷启动绑定 —— 快捷键 + 执行目标，仅进程内流转，不参与序列化。
pub(crate) struct QuickLaunchBinding {
    /// 触发按键。
    pub hotkey: Hotkey,
    /// 待执行的候选项目标。
    pub target: ExecutionTarget,
    /// 候选项展示名（日志与失败通知用）。
    pub name: String,
}

impl Default for HotkeySettings {
    fn default() -> Self {
        Self {
            open_search_bar: default_open_search_bar(),
            double_click_ctrl: false,
            quick_launch: Vec::new(),
        }
    }
}

fn default_open_search_bar() -> String {
    "Alt+Space".to_string()
}

/// 快捷键配置组件。
/// 管理全局快捷键（打开搜索栏）和双击 Ctrl 开关。
/// 配置变更时异步应用快捷键到 HostApi。
pub struct HotkeyConfigComponent {
    /// 组件身份核心
    core: ComponentCore,
    /// HostApi 引用，用于应用快捷键配置
    host_api: Arc<HostApi>,
    /// 当前配置状态
    settings: RwLock<HotkeySettings>,
}

impl HotkeyConfigComponent {
    /// 创建 HotkeyConfigComponent。
    /// 参数：host_api - HostApi 实例，用于应用快捷键配置。
    pub fn new(host_api: Arc<HostApi>) -> Self {
        Self {
            core: ComponentCore::new(
                "hotkey-config".to_string(),
                t_key!("hotkey-config", "name").to_string(),
                t_key!("hotkey-config", "description").to_string(),
                ComponentType::Core,
                40,
            ),
            host_api,
            settings: RwLock::new(HotkeySettings::default()),
        }
    }
}

/// 将快捷键字符串（如 "Alt+Space"）解析为 Hotkey 结构体。
/// 支持的修饰键：Ctrl、Alt、Shift、Meta，用 + 连接，最后一个为键名。
/// 参数：hotkey_str - 快捷键字符串。
/// 返回：解析成功的 Hotkey 实例，失败返回 None。
pub(crate) fn parse_hotkey_string(hotkey_str: &str) -> Option<Hotkey> {
    if hotkey_str.is_empty() {
        return None;
    }

    let parts: Vec<&str> = hotkey_str.split('+').map(|s| s.trim()).collect();
    if parts.is_empty() || parts.iter().any(|s| s.is_empty()) {
        return None;
    }

    let mut hotkey = Hotkey::new(parts.last()?.to_string());
    for part in &parts[..parts.len() - 1] {
        match part.to_lowercase().as_str() {
            "ctrl" | "control" => hotkey.ctrl = true,
            "alt" => hotkey.alt = true,
            "shift" => hotkey.shift = true,
            "meta" | "win" | "super" => hotkey.meta = true,
            _ => return None,
        }
    }
    Some(hotkey)
}

/// 解析快捷启动绑定：跳过快捷键或执行目标无效的条目并告警。
/// 参数：settings - 当前热键配置。
/// 返回：可用于事件匹配与执行的目标绑定列表。
pub(crate) fn quick_launch_bindings(settings: &HotkeySettings) -> Vec<QuickLaunchBinding> {
    settings
        .quick_launch
        .iter()
        .filter_map(|entry| {
            let hotkey = parse_hotkey_string(&entry.hotkey).or_else(|| {
                warn!("快捷启动快捷键解析失败: {}", entry.hotkey);
                None
            })?;
            if entry.candidate.target_json.is_empty() {
                return None;
            }
            let target: ExecutionTarget =
                serde_json::from_str(&entry.candidate.target_json).ok()?;
            Some(QuickLaunchBinding {
                hotkey,
                target,
                name: entry.candidate.name.clone(),
            })
        })
        .collect()
}

/// 将当前配置值转换为 HotkeyConfig。
/// 从语义化的配置项（打开搜索栏、快捷启动列表）映射到 SDK 的 HotkeyConfig。
/// 参数：settings - 当前热键配置。
/// 返回：HotkeyConfig 实例。
pub(crate) fn settings_to_hotkey_config(settings: &HotkeySettings) -> HotkeyConfig {
    let mut hotkeys = Vec::new();
    // 同一组合重复注册会让平台批量替换整体失败（连带搜索栏失效）；手改配置的重复条目在此丢弃。
    let mut registered: Vec<Hotkey> = Vec::new();

    if !settings.open_search_bar.is_empty() {
        match parse_hotkey_string(&settings.open_search_bar) {
            Some(hotkey) => {
                registered.push(hotkey.clone());
                hotkeys.push(HotkeyRegistration { hotkey });
            }
            None => warn!("快捷键配置解析失败: {}", settings.open_search_bar),
        }
    }

    // 快捷启动与搜索栏共用同一份 OS 热键注册表（apply 时整体替换，必须一次注册全集）。
    for binding in quick_launch_bindings(settings) {
        if registered.contains(&binding.hotkey) {
            warn!("快捷启动快捷键重复，跳过: {:?}", binding.hotkey);
            continue;
        }
        registered.push(binding.hotkey.clone());
        hotkeys.push(HotkeyRegistration {
            hotkey: binding.hotkey,
        });
    }

    HotkeyConfig {
        hotkeys,
        double_ctrl_enabled: settings.double_click_ctrl,
    }
}

#[async_trait]
impl Configurable for HotkeyConfigComponent {
    fn core(&self) -> &ComponentCore {
        &self.core
    }

    fn setting_schema(&self) -> Vec<SettingDefinition> {
        vec![
            SchemaBuilder::hotkey(
                "open_search_bar",
                t_key!("hotkey-config", "fields.open_search_bar.label"),
                t_key!("hotkey-config", "fields.open_search_bar.desc"),
            )
            .note(t_key!("hotkey-config", "fields.open_search_bar.note"))
            .group(t_key!("hotkey-config", "groups.globalHotkeys"))
            .order(0)
            .require_modifier()
            .default("Alt+Space")
            .build(),
            SchemaBuilder::array(
                "quick_launch",
                t_key!("hotkey-config", "fields.quick_launch.label"),
                t_key!("hotkey-config", "fields.quick_launch.desc"),
            )
            .note(t_key!("hotkey-config", "fields.quick_launch.note"))
            .group(t_key!("hotkey-config", "groups.globalHotkeys"))
            .order(1)
            .object_items(vec![
                SchemaBuilder::hotkey(
                    "hotkey",
                    t_key!("hotkey-config", "fields.quick_launch_hotkey.label"),
                    t_key!("hotkey-config", "fields.quick_launch_hotkey.desc"),
                )
                .require_modifier()
                .default("")
                .build(),
                SchemaBuilder::candidate(
                    "candidate",
                    t_key!("hotkey-config", "fields.quick_launch_candidate.label"),
                    t_key!("hotkey-config", "fields.quick_launch_candidate.desc"),
                )
                .data_action(DataActionBinding {
                    action: "search_candidates".into(),
                    component: Some("candidate-registry".into()),
                    label_field: "name".into(),
                    label_field_label: "common.name".into(),
                    value_field: "targetJson".into(),
                    merge_key: None,
                    field_mapping: Vec::new(),
                })
                .build(),
            ])
            .table_ui()
            .default(serde_json::Value::Array(Vec::new()))
            .build(),
            SchemaBuilder::boolean(
                "double_click_ctrl",
                t_key!("hotkey-config", "fields.double_click_ctrl.label"),
                t_key!("hotkey-config", "fields.double_click_ctrl.desc"),
            )
            .note(t_key!("hotkey-config", "fields.double_click_ctrl.note"))
            .group(t_key!("hotkey-config", "groups.globalHotkeys"))
            .order(2)
            .default(false)
            .build(),
        ]
    }

    fn get_settings(&self) -> serde_json::Value {
        serde_json::to_value(self.settings.read().clone()).unwrap_or_default()
    }

    async fn apply_settings(&self, settings: serde_json::Value) -> Result<(), ConfigError> {
        let parsed: HotkeySettings = serde_json::from_value(settings).unwrap_or_else(|e| {
            warn!(
                "failed to parse settings for {}, using defaults: {e}",
                self.component_id()
            );
            Default::default()
        });
        *self.settings.write() = parsed;
        Ok(())
    }

    async fn validate_settings(&self, settings: &serde_json::Value) -> Result<(), ConfigError> {
        // 先按强类型解析：字段类型错误若被 apply 的默认值吞掉，会静默清空用户配置。
        let parsed: HotkeySettings = serde_json::from_value(settings.clone())
            .map_err(|e| ConfigError::ValidationFailed(format!("快捷键配置格式无效: {e}")))?;

        // 搜索栏与快捷启动共用同一份 OS 注册表：重复组合会让后注册者覆盖前者，直接拒绝。
        let mut registered: Vec<Hotkey> = Vec::new();
        if !parsed.open_search_bar.is_empty() {
            let hotkey = parse_hotkey_string(&parsed.open_search_bar).ok_or_else(|| {
                ConfigError::ValidationFailed(format!(
                    "快捷键格式无效: '{}'",
                    parsed.open_search_bar
                ))
            })?;
            self.host_api
                .validate_hotkey(&hotkey)
                .await
                .map_err(|e| ConfigError::ValidationFailed(format!("快捷键不可用: {e}")))?;
            registered.push(hotkey);
        }

        for (index, entry) in parsed.quick_launch.iter().enumerate() {
            let position = index + 1;
            if entry.hotkey.is_empty() {
                return Err(ConfigError::ValidationFailed(format!(
                    "快捷启动第 {position} 条未设置快捷键"
                )));
            }
            let hotkey = parse_hotkey_string(&entry.hotkey).ok_or_else(|| {
                ConfigError::ValidationFailed(format!(
                    "快捷启动第 {position} 条的快捷键格式无效: '{}'",
                    entry.hotkey
                ))
            })?;
            if registered.contains(&hotkey) {
                return Err(ConfigError::ValidationFailed(format!(
                    "快捷键重复: '{}'",
                    entry.hotkey
                )));
            }
            self.host_api
                .validate_hotkey(&hotkey)
                .await
                .map_err(|e| ConfigError::ValidationFailed(format!("快捷键不可用: {e}")))?;
            if entry.candidate.target_json.is_empty() {
                return Err(ConfigError::ValidationFailed(format!(
                    "快捷启动第 {position} 条未选择候选项"
                )));
            }
            serde_json::from_str::<ExecutionTarget>(&entry.candidate.target_json).map_err(|e| {
                ConfigError::ValidationFailed(format!("快捷启动第 {position} 条的候选项无效: {e}"))
            })?;
            registered.push(hotkey);
        }
        Ok(())
    }

    fn on_settings_changed(&self) {
        let hotkey_config = settings_to_hotkey_config(&self.settings.read());
        let double_ctrl = hotkey_config.double_ctrl_enabled;

        info!(
            "快捷键配置变更，应用新配置: {} 个快捷键, 双击Ctrl={}",
            hotkey_config.hotkeys.len(),
            double_ctrl
        );

        // 异步应用快捷键配置到 HostApi
        let host_api = self.host_api.clone();
        tauri::async_runtime::spawn(async move {
            if let Err(e) = host_api.apply_hotkey_config(&hotkey_config).await {
                warn!("应用快捷键配置失败: {}", e);
            } else {
                info!("快捷键配置已成功应用");

                // 首次应用时启动监听
                if !host_api.is_hotkey_listening() {
                    if let Err(e) = host_api.init_hotkey_listening().await {
                        warn!("启动快捷键监听失败: {}", e);
                    }
                }
            }
        });
    }

    fn default_enabled(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_hotkey_string() {
        let hotkey = parse_hotkey_string("Alt+Space").unwrap();
        assert_eq!(hotkey.key, "Space");
        assert!(hotkey.alt);
        assert!(!hotkey.ctrl);

        let hotkey = parse_hotkey_string("Ctrl+E").unwrap();
        assert_eq!(hotkey.key, "E");
        assert!(hotkey.ctrl);
        assert!(!hotkey.alt);

        let hotkey = parse_hotkey_string("Ctrl+Shift+T").unwrap();
        assert_eq!(hotkey.key, "T");
        assert!(hotkey.ctrl);
        assert!(hotkey.shift);
    }

    #[test]
    fn test_parse_invalid() {
        assert!(parse_hotkey_string("").is_none());
        assert!(parse_hotkey_string("Invalid+Foo").is_none());
    }

    #[test]
    fn test_settings_to_hotkey_config() {
        let settings = HotkeySettings {
            open_search_bar: "Alt+Space".to_string(),
            double_click_ctrl: true,
            quick_launch: Vec::new(),
        };
        let config = settings_to_hotkey_config(&settings);
        assert_eq!(config.hotkeys.len(), 1);
        assert!(config.double_ctrl_enabled);
    }

    /// 快捷启动条目与搜索栏一起注册，并解析出可执行的目标。
    #[test]
    fn test_quick_launch_registered_and_parsed() {
        let settings = HotkeySettings {
            open_search_bar: "Alt+Space".to_string(),
            double_click_ctrl: false,
            quick_launch: vec![QuickLaunchEntry {
                hotkey: "Ctrl+L".to_string(),
                candidate: QuickLaunchCandidate {
                    name: "记事本".to_string(),
                    target_json: r#"{"path":"C:\\Windows\\notepad.exe"}"#.to_string(),
                },
            }],
        };

        let config = settings_to_hotkey_config(&settings);
        assert_eq!(config.hotkeys.len(), 2);

        let bindings = quick_launch_bindings(&settings);
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].name, "记事本");
        assert_eq!(
            bindings[0].target,
            ExecutionTarget::Path(r"C:\Windows\notepad.exe".to_string())
        );
    }

    /// 手改配置里的重复组合只注册一次，避免批量注册因重复而整体失败。
    #[test]
    fn test_settings_to_hotkey_config_dedupes() {
        let entry = |hotkey: &str| QuickLaunchEntry {
            hotkey: hotkey.to_string(),
            candidate: QuickLaunchCandidate {
                name: "目标".to_string(),
                target_json: r#"{"path":"C:\\Windows\\notepad.exe"}"#.to_string(),
            },
        };
        let settings = HotkeySettings {
            open_search_bar: "Alt+Space".to_string(),
            double_click_ctrl: false,
            quick_launch: vec![entry("Alt+Space"), entry("Ctrl+L"), entry("Ctrl+L")],
        };

        assert_eq!(settings_to_hotkey_config(&settings).hotkeys.len(), 2);
    }

    /// 执行目标无效的条目被跳过，不影响其余热键注册。
    #[test]
    fn test_quick_launch_skips_invalid_target() {
        let settings = HotkeySettings {
            open_search_bar: String::new(),
            double_click_ctrl: false,
            quick_launch: vec![QuickLaunchEntry {
                hotkey: "Ctrl+L".to_string(),
                candidate: QuickLaunchCandidate {
                    name: "坏目标".to_string(),
                    target_json: "not-json".to_string(),
                },
            }],
        };

        assert!(quick_launch_bindings(&settings).is_empty());
        assert!(settings_to_hotkey_config(&settings).hotkeys.is_empty());
    }
}

use crate::plugin_framework::builtin_registry::{ConfigEntry, InventoryContext};

fn build_hotkey_config(ctx: &InventoryContext) -> std::sync::Arc<dyn Configurable> {
    std::sync::Arc::new(HotkeyConfigComponent::new(ctx.host_api().clone()))
}

::inventory::submit! {
    ConfigEntry {
        component_id: "hotkey-config",
        priority: 10,
        factory: build_hotkey_config,
    }
}
