//! 搜索准确率统计 IPC 命令。
//!
//! 只读消费 bootstrap 注入的 `SearchAccuracyStats`；首位命中率由前端按
//! success / total 计算，直接子串匹配率按首位命中记录内的 substringMatches /
//! substringEligible 计算。
//! 导出路径由前端保存对话框选定后传入，本命令只写该文件。

use crate::commands::bridge_error::{BridgeError, WithTraceId};
use crate::core::search_accuracy::SearchAccuracySnapshot;
use crate::state::app_state::AppState;
use crate::utils::trace_id::generate_trace_id;
use std::path::Path;
use std::sync::Arc;
use tauri::State;
use tracing::Span;

/// 返回搜索准确率统计快照（总次数、首位命中次数、首位命中内的子串匹配计数、启动排行与非首位启动排行）。
/// 聚合随历史长度增长，交给异步运行时，避免占用窗口事件线程。
#[tauri::command(async)]
pub fn stats_get_search_accuracy(state: State<'_, Arc<AppState>>) -> SearchAccuracySnapshot {
    state.get_search_accuracy().snapshot()
}

/// 将当前搜索准确率统计导出为 JSON 文件。
///
/// 参数：`state` —— 应用状态（读取唯一统计实例）；`dest_path` —— 目标文件绝对路径
///       （前端保存对话框返回值，父目录不存在时自动创建，已存在时覆盖）。
/// 返回：成功时 `Ok(())`；序列化或写入失败时返回带 trace_id 的 `BridgeError`。
#[tauri::command]
#[tracing::instrument(skip(state), fields(trace_id))]
pub async fn stats_export_search_accuracy(
    state: State<'_, Arc<AppState>>,
    dest_path: String,
) -> Result<(), BridgeError> {
    let trace_id = generate_trace_id();
    Span::current().record("trace_id", trace_id.as_str());

    state
        .get_search_accuracy()
        .export(Path::new(&dest_path))
        .with_trace_id(&trace_id)?;
    Ok(())
}
