//! AI 助手 IPC：设置检索与问答的命令壳。
//!
//! 业务投影（检索、触发段、历史裁剪）在 `core::agent`；本层只做参数解包、
//! trace_id 生成与 `BridgeError` 映射。

use crate::commands::bridge_error::{BridgeError, WithTraceId};
use crate::core::agent::{
    ask_from_config, bound_history, collect_triggers, search_hits, AgentAnswer, AskRequest,
    HelpAskPayload, ManualHit,
};
use crate::state::app_state::AppState;
use crate::utils::trace_id::generate_trace_id;
use std::sync::Arc;

/// 检索设置字段。
///
/// 参数：state - 应用状态；query - 关键词。
/// 返回：按相关度降序排列的命中条目；空查询返回空列表。
#[tauri::command]
#[tracing::instrument(skip(state), fields(trace_id))]
pub fn help_search(
    state: tauri::State<'_, Arc<AppState>>,
    query: String,
) -> Result<Vec<ManualHit>, BridgeError> {
    let trace_id = generate_trace_id();
    tracing::Span::current().record("trace_id", trace_id.as_str());
    let hits = search_hits(
        &state.get_config_manager(),
        &state.get_i18n_manager(),
        &query,
    );
    Ok::<_, BridgeError>(hits).with_trace_id(&trace_id)
}

/// 向 AI 助手提问。
///
/// 参数：state - 应用状态；payload - 提问入参（问题、设置页路径、历史对话）。
/// 返回：答复文本与有效引用；未配置模型、模型不在清单或模型调用失败时返回错误。
#[tauri::command]
#[tracing::instrument(skip(state, payload), fields(trace_id))]
pub async fn help_ask(
    state: tauri::State<'_, Arc<AppState>>,
    payload: HelpAskPayload,
) -> Result<AgentAnswer, BridgeError> {
    let trace_id = generate_trace_id();
    tracing::Span::current().record("trace_id", trace_id.as_str());
    let navigation = payload.navigation.unwrap_or_default();
    let i18n = state.get_i18n_manager();
    let triggers = collect_triggers(
        &i18n,
        state
            .get_session_dispatcher()
            .plugin_registry()
            .get_all_with_metadata(),
    );
    ask_from_config(AskRequest {
        service: state.get_model_manager(),
        config: state.get_config_manager(),
        i18n,
        handle: state.get_core_handle(),
        question: &payload.question,
        navigation: &navigation,
        triggers: &triggers,
        history: bound_history(payload.history.unwrap_or_default()),
    })
    .await
    .with_trace_id(&trace_id)
}
