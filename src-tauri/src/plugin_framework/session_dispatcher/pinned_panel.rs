//! 宿主固定面板 —— 空查询固定入口的宿主内置实现。
//!
//! 数据（`pinned-panel-config`）、渲染（`route_pinned_panel`）、固定/取消固定/排序
//! （`pin/unpin/move_candidate`）、执行（`execute_pinned`）全部收拢在本文件；
//! 与候选确认共用 `SessionDispatcher::execute_with_context` 公共尾段。
//! 前端契约见 `PinnedPanel.vue`（面板类型 `pinned`，保留字归属 `host:pinned-panel`）。

use std::time::Instant;

use tracing::{info, warn};
use zerolaunch_plugin_api::common::ImageUtils;
use zerolaunch_plugin_api::host::{CacheLevel, PluginHost};
use zerolaunch_plugin_api::services::icon_request::IconRequest;
use zerolaunch_plugin_api::services::parameter::template_parser::TemplateParser;
use zerolaunch_plugin_api::{
    CandidateId, ExecutionContext, ExecutionTarget, QueryResponse, QueryRevisionGate,
};

use super::{EvaluatedQuery, RoutedQuery, SessionDispatcher, SessionDispatcherError};
use crate::builtin_plugin::config::pinned_panel_config::{
    PinnedPanelEntry, PinnedPanelSettings, PINNED_PANEL_CONFIG_ID,
};
use crate::builtin_plugin::executor::ACTION_EXECUTE;

/// 宿主固定面板的会话归属 id（保留字，不进入插件注册表）。
///
/// 使用范围：固定面板的会话投影与 `route_confirm` 归属校验；固定面板是宿主内置功能
/// （数据见 `pinned-panel-config`，渲染复用插件面板通道），确认/执行走专用固定面板命令。
pub const PINNED_PANEL_OWNER: &str = "host:pinned-panel";

/// 判断会话归属是否为宿主固定面板（保留字，不进入插件注册表）。
///
/// 使用范围：会话调度器对归属的注册表查询（面板类型规范化、交互契约解析、
/// 确认归属守卫）统一经此判定，避免在多个调用点重复比较保留字。
pub(crate) fn is_pinned_owner(plugin_id: &str) -> bool {
    plugin_id == PINNED_PANEL_OWNER
}

/// 宿主固定面板的面板类型（前端按此匹配 PinnedPanel.vue 渲染）。
///
/// 使用范围：仅 `route_pinned_panel` 构造 `CustomPanel` 响应时使用。
const PINNED_PANEL_TYPE: &str = "pinned";

/// 固定面板单个磁贴（`CustomPanel.data.items` 数组元素的强类型形状，前端 PinnedPanel.vue 消费）。
///
/// 投影自 `PinnedPanelEntry`（存储权威）：裁剪为渲染所需形状并加 camelCase 键名；
/// 唯一构造入口为 `route_pinned_panel`，不另设投影构造。
#[derive(Debug, Clone, serde::Serialize)]
struct PinnedPanelItemDto {
    /// items 数组下标（执行命令 `bridge_execute_pinned` 的参数）。
    #[serde(rename = "index")]
    index: usize,
    /// 显示名称。
    #[serde(rename = "name")]
    name: String,
    /// 目标值（悬停提示展示）。
    #[serde(rename = "subtitle")]
    subtitle: String,
    /// 图标 data URL（空串时前端渲染占位）。
    #[serde(rename = "icon")]
    icon: String,
    /// 目标类型（仅展示用，启动语义由宿主裁决）。
    #[serde(rename = "targetType")]
    target_type: String,
}

/// 固定面板渲染载荷（`CustomPanel.data` 的强类型形状，前端 PinnedPanel.vue 消费）。
///
/// 唯一构造入口为 `route_pinned_panel`。
#[derive(Debug, Clone, serde::Serialize)]
struct PinnedPanelDataDto {
    /// 磁贴列表。
    #[serde(rename = "items")]
    items: Vec<PinnedPanelItemDto>,
}

impl SessionDispatcher {
    pub(crate) fn pinned_panels(&self) -> Vec<PinnedPanelEntry> {
        self.config_manager()
            .and_then(|cm| cm.get_settings(PINNED_PANEL_CONFIG_ID))
            .and_then(|v| match serde_json::from_value::<PinnedPanelSettings>(v) {
                Ok(s) => Some(s.items),
                Err(e) => {
                    warn!(error = %e, "反序列化 pinned-panel-config 失败按空面板处理");
                    None
                }
            })
            .unwrap_or_default()
    }

    /// 持久化固定面板条目（右键固定写入的唯一落盘点）。
    async fn save_pinned_panels(
        &self,
        items: Vec<PinnedPanelEntry>,
    ) -> Result<(), SessionDispatcherError> {
        let Some(cm) = self.config_manager() else {
            return Err(SessionDispatcherError::NotInitialized(
                "ConfigManager 未注入".to_string(),
            ));
        };
        let settings = serde_json::to_value(PinnedPanelSettings { items })
            .map_err(|e| SessionDispatcherError::Internal(e.to_string()))?;
        cm.apply_settings(PINNED_PANEL_CONFIG_ID, settings)
            .await
            .map_err(|e| SessionDispatcherError::Internal(e.to_string()))?;
        Ok(())
    }

    /// 由固定三元组重建执行目标；未知类型视为数据损坏。
    fn pinned_target(target_type: &str, target: &str) -> Option<ExecutionTarget> {
        match target_type {
            "Path" => Some(ExecutionTarget::Path(target.to_string())),
            "App" => Some(ExecutionTarget::App(target.to_string())),
            "File" => Some(ExecutionTarget::File(target.to_string())),
            "Url" => Some(ExecutionTarget::Url(target.to_string())),
            "Command" => Some(ExecutionTarget::Command(target.to_string())),
            "BuiltinCommand" => Some(ExecutionTarget::BuiltinCommand(target.to_string())),
            "Plugin" => Some(ExecutionTarget::Plugin(target.to_string())),
            _ => None,
        }
    }

    /// 固定面板图标兜底：手填条目无落盘图标时按需解析（内存缓存复用，同条目单次提取）。
    async fn pinned_icon_fallback(&self, target_type: &str, target: &str) -> String {
        let key = format!("{}\0{}", target_type, target);
        if let Some(cached) = self.pinned_icon_cache.read().get(&key).cloned() {
            return cached;
        }
        // 一次加锁取出句柄：await 期间不持锁。
        let host_api = { self.host_api.read().clone() };
        let request = match (target_type, &host_api) {
            ("Path" | "File", _) => IconRequest::Path(target.to_string()),
            ("Url", _) => IconRequest::Url(target.to_string()),
            ("App", Some(api)) => {
                let mut icon = IconRequest::Path(String::new());
                for app in api.enumerate_apps().await {
                    if app.app_id == target {
                        icon = app.icon;
                        break;
                    }
                }
                icon
            }
            _ => IconRequest::Path(String::new()),
        };
        let data = match host_api {
            Some(api) => {
                ImageUtils::to_data_url(&api.get_icon_or_default(&request, CacheLevel::Full).await)
            }
            None => String::new(),
        };
        self.pinned_icon_cache.write().insert(key, data.clone());
        data
    }

    /// 宿主固定面板渲染：有可展示条目时返回面板响应。
    ///
    /// 返回 `Ok(None)` 表示全部被过滤（非法/含参），调用方回落认领插件/传统语义。
    /// 参数：trace_id - 追踪标识；gate - 查询版本门控；pins - 固定条目。
    #[tracing::instrument(skip(self, gate, pins), fields(trace_id = %trace_id))]
    pub(crate) async fn route_pinned_panel(
        &self,
        trace_id: &str,
        gate: &QueryRevisionGate,
        pins: Vec<PinnedPanelEntry>,
    ) -> Result<Option<RoutedQuery>, SessionDispatcherError> {
        let mut items = Vec::with_capacity(pins.len());
        for (index, entry) in pins.iter().enumerate() {
            let name = entry.name.trim();
            let target = entry.target.trim();
            if name.is_empty() || target.is_empty() {
                continue;
            }
            let Some(exec_target) = Self::pinned_target(&entry.target_type, target) else {
                continue;
            };
            // 含用户参数占位符的条目无法在面板直接启动（无参数收集入口），渲染时跳过。
            if TemplateParser::count_user_args(exec_target.payload()) > 0 {
                continue;
            }
            let icon = if entry.icon.is_empty() {
                self.pinned_icon_fallback(&entry.target_type, target).await
            } else {
                entry.icon.clone()
            };
            items.push(PinnedPanelItemDto {
                index,
                name: name.to_string(),
                subtitle: target.to_string(),
                icon,
                target_type: entry.target_type.clone(),
            });
        }
        if items.is_empty() {
            return Ok(None);
        }
        if self.is_query_stale(Some(gate)) {
            return Ok(Some(self.routed_from(EvaluatedQuery {
                response: QueryResponse::Empty,
                owner: Some(PINNED_PANEL_OWNER.to_string()),
                current: false,
                match_model: None,
            })));
        }
        let data = serde_json::to_value(PinnedPanelDataDto { items })
            .map_err(|e| SessionDispatcherError::Internal(e.to_string()))?;
        let evaluated = EvaluatedQuery {
            response: QueryResponse::CustomPanel {
                panel_type: PINNED_PANEL_TYPE.to_string(),
                data,
                actions: vec![],
                keep_search_bar: true,
            },
            owner: Some(PINNED_PANEL_OWNER.to_string()),
            current: true,
            match_model: None,
        };
        self.apply_session_projection(&evaluated);
        Ok(Some(self.routed_from(evaluated)))
    }

    /// 固定候选项：右键「固定到面板」的数据写入入口（去重：同目标返回既有下标）。
    ///
    /// 参数：candidate_id - 候选项 ID；candidate_generation - 调用方持有的候选缓存世代；
    ///       action_id - 该候选项的默认动作 ID（与列表回车语义一致，执行时经 resolve 校验）。
    /// 返回：固定项下标。
    pub async fn pin_candidate(
        &self,
        candidate_id: CandidateId,
        candidate_generation: u64,
        action_id: &str,
    ) -> Result<usize, SessionDispatcherError> {
        // 世代校验：缓存刷新后 id 重排，旧载荷可能指向别的候选项（与 execute_candidate 同口径）。
        let candidate = {
            let cached = self.cached_candidates.read();
            if candidate_generation != 0 && cached.generation() != candidate_generation {
                return Err(SessionDispatcherError::InvalidState(format!(
                    "候选缓存已刷新（世代 {} != {}），请重试",
                    cached.generation(),
                    candidate_generation
                )));
            }
            cached
                .get_candidate(candidate_id)
                .cloned()
                .ok_or(SessionDispatcherError::CandidateNotFound(candidate_id))?
        };
        let target_type = candidate.target.target_type().as_str().to_string();
        let target = candidate.target.payload().to_string();
        let mut items = self.pinned_panels();
        if let Some(pos) = items
            .iter()
            .position(|e| e.target_type == target_type && e.target == target)
        {
            return Ok(pos);
        }
        // 图标落盘为 data URL：面板渲染零 IO；失败回落空串（前端占位），不阻断固定。
        let host_api = { self.host_api.read().clone() };
        let icon = match host_api {
            Some(api) => ImageUtils::to_data_url(
                &api.get_icon_or_default(&candidate.icon, CacheLevel::Full)
                    .await,
            ),
            None => String::new(),
        };
        items.push(PinnedPanelEntry {
            name: candidate.name.clone(),
            target_type,
            target,
            icon,
            action_id: action_id.to_string(),
        });
        let index = items.len() - 1;
        self.save_pinned_panels(items).await?;
        info!(candidate = %candidate.name, index, "已固定到面板");
        Ok(index)
    }

    /// 执行固定项：重建执行上下文 → 公共执行尾段（与候选确认同路径，含唤醒改写与回退）。
    ///
    /// 参数：index - 固定项下标；name/target - 面板下发时的快照，变化时拒绝执行防点 A 启动 B。
    pub async fn execute_pinned(
        &self,
        index: usize,
        name: &str,
        target: &str,
    ) -> Result<(), SessionDispatcherError> {
        let entry = self.pinned_panels().into_iter().nth(index).ok_or_else(|| {
            SessionDispatcherError::InvalidState("固定项不存在（可能已被删除）".to_string())
        })?;
        if entry.name != name || entry.target != target {
            return Err(SessionDispatcherError::InvalidState(
                "固定项已变化，请重试".to_string(),
            ));
        }
        let exec_target =
            Self::pinned_target(&entry.target_type, entry.target.trim()).ok_or_else(|| {
                SessionDispatcherError::InvalidPayload(format!(
                    "固定项目标类型未知: {}",
                    entry.target_type
                ))
            })?;
        let exec_ctx = ExecutionContext {
            target: exec_target,
            display_name: entry.name.clone(),
            user_args: Vec::new(),
            parameter_snapshot: self.parameter_snapshot.lock().clone(),
            locale: self.current_locale(),
        };
        // 固定时捕获的默认动作（与列表回车同源）；手填条目缺省时按类型回落平台默认。
        let action_id = if entry.action_id.is_empty() {
            if matches!(exec_ctx.target, ExecutionTarget::Plugin(_)) {
                "open"
            } else {
                ACTION_EXECUTE
            }
        } else {
            entry.action_id.as_str()
        };
        let started = Instant::now();
        self.execute_with_context(&exec_ctx, action_id, started, &format!("pinned:{}", index))
            .await
            .map_err(|e| SessionDispatcherError::ExecutionError(e.0))
    }

    /// 取消固定：按下标移除条目并落盘（面板右键菜单的取消固定入口）。
    /// 参数：index - 固定项下标。返回：剩余条目数。
    pub async fn unpin_pinned(&self, index: usize) -> Result<usize, SessionDispatcherError> {
        let mut items = self.pinned_panels();
        if index >= items.len() {
            return Err(SessionDispatcherError::InvalidState(
                "固定项不存在（可能已被删除）".to_string(),
            ));
        }
        items.remove(index);
        let count = items.len();
        self.save_pinned_panels(items).await?;
        info!(index, "已取消固定");
        Ok(count)
    }

    /// 固定项排序：将 from 下标条目移动到 to 下标处并落盘（面板拖拽排序入口）。
    /// 参数：from - 源下标；to - 目标下标（夹取到合法范围）。返回：剩余条目数。
    pub async fn move_pinned(
        &self,
        from: usize,
        to: usize,
    ) -> Result<usize, SessionDispatcherError> {
        let mut items = self.pinned_panels();
        if from >= items.len() {
            return Err(SessionDispatcherError::InvalidState(
                "固定项不存在（可能已被删除）".to_string(),
            ));
        }
        let to = to.min(items.len() - 1);
        if from != to {
            let entry = items.remove(from);
            items.insert(to, entry);
            let count = items.len();
            self.save_pinned_panels(items).await?;
            return Ok(count);
        }
        Ok(items.len())
    }
}
