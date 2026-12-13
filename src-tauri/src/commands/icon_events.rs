//! 列表类查询的图标回填事件（`bridge-icon-updated`）。
//!
//! 查询与图标总览页都只读图标缓存并立即返回，缺失项交给同一套后台补齐
//! （去重与限流在 `sdk::spawn_backfill`），补齐后经本模块逐条推送事件。

use crate::sdk::spawn_backfill;
use crate::utils::data_url::to_data_url;
use serde::Serialize;
use std::sync::Arc;
use tauri::{AppHandle, Emitter};
use zerolaunch_plugin_api::services::IconRequest;
use zerolaunch_plugin_api::{CandidateId, PluginHandle};

/// 查询结果图标异步回填事件载荷（`bridge-icon-updated`）。
///
/// 前端按候选 id 就地替换图标（过期世代直接丢弃）。列表查询与图标总览共用。
#[derive(Serialize, Clone, Debug)]
struct BridgeIconUpdate {
    /// 候选缓存世代：前端据此丢弃候选刷新后才到达的旧回填。
    #[serde(rename = "candidateGeneration")]
    candidate_generation: u64,
    /// 候选 id（与本次查询响应中的 `results[].id` 一致）。
    #[serde(rename = "id")]
    id: CandidateId,
    /// 图标 data URL；补齐失败时为默认图标（不会为空串）。
    #[serde(rename = "icon")]
    icon: String,
}

/// 调度图标后台补齐，每完成一项推送 `bridge-icon-updated`（失败回落默认图标）。
///
/// 参数：app - 事件推送句柄；core_handle - 图标提取执行体；
///       candidate_generation - 候选缓存世代；requests - 待补齐的 (候选 id, 图标请求)。
/// 说明：空请求直接返回；查询响应不等待本任务。
pub(crate) fn schedule_icon_backfill(
    app: Arc<AppHandle>,
    core_handle: Arc<PluginHandle>,
    candidate_generation: u64,
    requests: Vec<(CandidateId, IconRequest)>,
) {
    if requests.is_empty() {
        return;
    }
    spawn_backfill(
        core_handle,
        requests,
        Arc::new(move |id, data| {
            let _ = app.emit(
                "bridge-icon-updated",
                BridgeIconUpdate {
                    candidate_generation,
                    id,
                    icon: to_data_url(&data),
                },
            );
        }),
    );
}
