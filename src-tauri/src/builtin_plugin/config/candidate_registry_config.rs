use crate::plugin_framework::SessionDispatcher;
use crate::sdk::HostApi;
use crate::utils::data_url::to_data_url;
use async_trait::async_trait;
use serde::Serialize;
use std::sync::Arc;
use zerolaunch_plugin_api::config::{
    ComponentCore, ComponentType, ConfigActionDef, ConfigError, Configurable, SettingDefinition,
};
use zerolaunch_plugin_api::host::PluginHandle;
// ============================================================================
// CandidateSummary — 返回给前端的搜索结果结构
// ============================================================================

/// 快捷键选择框只读取名称和目标快照，搜索表格另外读取详情。
#[derive(Serialize)]
struct CandidateSummary<'a> {
    name: &'a str,
    /// 执行目标的 JSON 序列化（ExecutionTarget），供快捷启动等配置直接快照目标。
    #[serde(rename = "targetJson")]
    target_json: String,
    #[serde(flatten)]
    details: Option<CandidateDetails<'a>>,
}

/// 保持搜索表格原有的扁平字段。紧凑模式不提取图标，也不序列化图标请求。
#[derive(Serialize)]
struct CandidateDetails<'a> {
    target: &'a str,
    #[serde(rename = "targetType")]
    target_type: &'static str,
    /// 图标 base64 data URL（如 "data:image/webp;base64,..."，回退路径可能为 PNG）
    #[serde(rename = "icon")]
    icon: String,
    /// 原始 IconRequest 的 JSON 序列化（由 zerolaunch_plugin_api::services::IconRequest 序列化得来）
    /// 供其他组件（如 icon-override-config）重建缓存键/异步加载
    /// 注意：此为 JSON 字符串嵌套，前端收到后需 parse 才能获取结构化数据
    #[serde(rename = "iconRequestJson")]
    icon_request_json: String,
}

// ============================================================================
// CandidateRegistryConfig — Core Configurable 组件
// ============================================================================

/// 候选项注册表配置组件，提供 `search_candidates` ConfigAction。
///
/// 供设置页面的候选选择框和搜索表格查询已索引的程序。
/// 不出现在设置页的 Tab 列表中（由 settingsSidebar.ts 排除）。
pub struct CandidateRegistryConfig {
    /// 组件 ID、名称、类型等身份元数据。
    core: ComponentCore,
    /// 会话调度器，用于读取候选缓存并构造搜索结果。
    session_dispatcher: Arc<SessionDispatcher>,
    /// 该组件身份的插件句柄，用于异步提取候选项图标。
    plugin_handle: Arc<PluginHandle>,
}

impl CandidateRegistryConfig {
    /// 创建 CandidateRegistryConfig 实例。
    ///
    /// plugin_handle 通过 host_api.register("candidate-registry") 创建，
    /// 用于异步提取图标。
    pub fn new(session_dispatcher: Arc<SessionDispatcher>, host_api: Arc<HostApi>) -> Self {
        let plugin_handle = host_api.register("candidate-registry", Default::default());
        Self {
            core: ComponentCore::new(
                "candidate-registry".to_string(),
                t_key!("candidate-registry", "name").to_string(),
                t_key!("candidate-registry", "description").to_string(),
                ComponentType::Core,
                5,
            ),
            session_dispatcher,
            plugin_handle,
        }
    }
}

#[async_trait]
impl Configurable for CandidateRegistryConfig {
    fn core(&self) -> &ComponentCore {
        &self.core
    }

    /// 空 Schema — 无用户可配置项
    fn setting_schema(&self) -> Vec<SettingDefinition> {
        Vec::new()
    }

    fn get_settings(&self) -> serde_json::Value {
        serde_json::Value::Null
    }

    async fn validate_settings(&self, _settings: &serde_json::Value) -> Result<(), ConfigError> {
        // CandidateRegistryConfig 无用户可配置项，settings 始终为 Null，跳过校验
        Ok(())
    }

    async fn apply_settings(
        &self,
        _settings: serde_json::Value,
    ) -> Result<(), zerolaunch_plugin_api::config::ConfigError> {
        Ok(())
    }

    fn config_actions(&self) -> Vec<ConfigActionDef> {
        vec![ConfigActionDef {
            action: "search_candidates".to_string(),
            label: t_key!("candidate-registry", "actions.search_candidates.label").to_string(),
            description: t_key!(
                "candidate-registry",
                "actions.search_candidates.description"
            )
            .to_string(),
        }]
    }

    async fn execute_config_action(
        &self,
        action: &str,
        params: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        match action {
            "search_candidates" => {
                let query = params.get("query").and_then(|v| v.as_str()).unwrap_or("");
                let snapshot = self.session_dispatcher.candidate_snapshot();
                let query_lower = query.to_lowercase();
                let compact = params["compact"] == true;

                let mut results = Vec::new();
                for c in snapshot
                    .get_candidates()
                    .iter()
                    .filter(|c| {
                        if query.is_empty() {
                            true
                        } else {
                            c.name.to_lowercase().contains(&query_lower)
                                || c.target.payload().to_lowercase().contains(&query_lower)
                        }
                    })
                    .take(50)
                {
                    let details = if compact {
                        None
                    } else {
                        let data = self.plugin_handle.get_icon_or_default(c.icon.clone()).await;
                        Some(CandidateDetails {
                            target: c.target.payload(),
                            target_type: c.target.target_type().as_str(),
                            icon: to_data_url(&data),
                            icon_request_json: serde_json::to_string(&c.icon).unwrap_or_default(),
                        })
                    };
                    results.push(CandidateSummary {
                        name: &c.name,
                        target_json: serde_json::to_string(&c.target).unwrap_or_default(),
                        details,
                    });
                }
                serde_json::to_value(results).map_err(|e| e.to_string())
            }
            _ => Err(format!("未知动作: {}", action)),
        }
    }

    fn default_enabled(&self) -> bool {
        true
    }
}

// ============================================================================
// 注册到 inventory（作为 ConfigEntry）
// ============================================================================

use crate::plugin_framework::builtin_registry::{ConfigEntry, InventoryContext};

fn build_candidate_registry(ctx: &InventoryContext) -> Arc<dyn Configurable> {
    Arc::new(CandidateRegistryConfig::new(
        ctx.session_dispatcher().clone(),
        ctx.host_api().clone(),
    ))
}

inventory::submit! {
    ConfigEntry {
        component_id: "candidate-registry",
        priority: 5,
        factory: build_candidate_registry,
    }
}
