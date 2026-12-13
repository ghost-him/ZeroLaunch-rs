//! 插件市场 IPC 命令壳：参数解包、trace_id 生成与错误映射。
//!
//! 缓存决策与安装/预检编排在 `plugin_market::service`。

use crate::commands::bridge_error::{BridgeError, WithTraceId};
use crate::plugin_market::{service, MarketCardMeta, MarketListResult, MarketPackagePreview};
use crate::state::app_state::AppState;
use crate::utils::trace_id::generate_trace_id;
use std::sync::Arc;
use tauri::State;
use zerolaunch_plugin_host::PluginInfo;

/// 拉取插件市场仓库列表（GitHub topic: zerolaunch-plugin，已排除主程序仓库）。
///
/// 参数：force - 手动刷新，跳过新鲜缓存；state - 应用状态。
/// 返回：仓库列表与新鲜度；无缓存且请求失败时返回市场错误。
#[tauri::command]
#[tracing::instrument(skip(state), fields(trace_id))]
pub async fn market_list(
    force: bool,
    state: State<'_, Arc<AppState>>,
) -> Result<MarketListResult, BridgeError> {
    let trace_id = generate_trace_id();
    tracing::Span::current().record("trace_id", trace_id.as_str());
    service::list_repos(&state.get_host_storage(), force)
        .await
        .with_trace_id(&trace_id)
}

/// 查询仓库最新发布的卡片元数据（tag + 清单 + 图标/兜底头像）。
///
/// 参数：full_name - 仓库全名；force - 手动刷新；state - 应用状态。
/// 返回：卡片元数据（元数据缺失以 None/原因字段表达，不算错误）。
#[tauri::command]
#[tracing::instrument(skip(state), fields(trace_id))]
pub async fn market_get_meta(
    full_name: String,
    force: bool,
    state: State<'_, Arc<AppState>>,
) -> Result<MarketCardMeta, BridgeError> {
    let trace_id = generate_trace_id();
    tracing::Span::current().record("trace_id", trace_id.as_str());
    service::card_meta(&state.get_host_storage(), &full_name, force)
        .await
        .with_trace_id(&trace_id)
}

/// 安装仓库最新发布中的插件包。
///
/// 参数：full_name - 仓库全名；overwrite - 同名已安装时是否覆盖；state - 应用状态。
/// 返回：安装后的插件信息；下载、暂存或安装失败时返回错误。
#[tauri::command]
#[tracing::instrument(skip(state), fields(trace_id))]
pub async fn market_install(
    full_name: String,
    overwrite: bool,
    state: State<'_, Arc<AppState>>,
) -> Result<PluginInfo, BridgeError> {
    let trace_id = generate_trace_id();
    tracing::Span::current().record("trace_id", trace_id.as_str());
    service::install_latest(
        state.get_host_storage(),
        state.get_plugin_manager(),
        state.get_config_manager(),
        state.get_main_handle(),
        &full_name,
        overwrite,
    )
    .await
    .with_trace_id(&trace_id)
}

/// 预检仓库最新发布的插件包：下载 → 暂存 → 返回包信息与清单。
///
/// 参数：full_name - 仓库全名；state - 应用状态。
/// 返回：包信息与清单；下载、暂存或解析失败时返回错误。
#[tauri::command]
#[tracing::instrument(skip(state), fields(trace_id))]
pub async fn market_preview_package(
    full_name: String,
    state: State<'_, Arc<AppState>>,
) -> Result<MarketPackagePreview, BridgeError> {
    let trace_id = generate_trace_id();
    tracing::Span::current().record("trace_id", trace_id.as_str());
    service::preview_latest(
        state.get_host_storage(),
        state.get_plugin_manager(),
        &full_name,
    )
    .await
    .with_trace_id(&trace_id)
}

/// 释放预检暂存的插件包（安装确认弹窗取消/关闭时调用，幂等）。
///
/// 参数：asset_name - 暂存文件名；state - 应用状态。
/// 返回：删除失败时返回错误。
#[tauri::command]
#[tracing::instrument(skip(state), fields(trace_id))]
pub async fn market_discard_preview(
    asset_name: String,
    state: State<'_, Arc<AppState>>,
) -> Result<(), BridgeError> {
    let trace_id = generate_trace_id();
    tracing::Span::current().record("trace_id", trace_id.as_str());
    service::discard_preview(&state.get_host_storage(), &asset_name)
        .await
        .with_trace_id(&trace_id)
}
