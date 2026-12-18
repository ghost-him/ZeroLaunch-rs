//! 确认分发、候选执行、唤醒优先与参数面板引导。

use super::*;
use crate::core::parameter::TemplateParser;
use crate::core::search_accuracy::QueryKeywordMatch;
use crate::utils::normalize_search_text;
use std::time::Instant;
use tracing::{error, info, warn};
use zerolaunch_plugin_api::{
    CandidateId, ExecutionContext, ExecutionError, ExecutionTarget, PluginContext,
};

use super::super::session_state::{ActiveSession, HostView, SessionOwner};
use crate::builtin_plugin::executor::{ACTION_ACTIVATE_WINDOW, ACTION_EXECUTE};

impl SessionDispatcher {
    /// 路由一次确认：校验会话代际 → 按活动会话归属分发（插件执行 / 默认搜索执行）。
    ///
    /// 请求为 `ConfirmRequest`（命令层构造，Candidate / PluginAction 两变体统一入口）；
    /// 归属校验（插件动作须属于活动会话插件）+ 代际校验在此完成。
    /// 返回确认结局 + 会话代际——进入输入收集面板会递增代际，随响应回传前端。
    #[tracing::instrument(skip(self, req), fields(trace_id = %trace_id))]
    pub async fn route_confirm(
        &self,
        trace_id: &str,
        req: ConfirmRequest,
    ) -> Result<RoutedConfirm, SessionDispatcherError> {
        let session = self.active_session_checked(req.generation())?;
        match &session.owner {
            SessionOwner::Plugin(identity) => {
                let plugin_id = &identity.plugin_id;
                // 宿主固定面板不经插件注册表：确认/执行走专用固定面板命令，此处显式拒绝。
                if pinned_panel::is_pinned_owner(plugin_id) {
                    return Err(SessionDispatcherError::InvalidState(
                        "固定面板请经 bridge_execute_pinned 执行".to_string(),
                    ));
                }
                // 插件面板内执行：面板动作/默认动作统一经 execute_action 转发。
                let plugin = self.plugin_registry.get(plugin_id).ok_or_else(|| {
                    SessionDispatcherError::InvalidState(format!("插件不存在: {}", plugin_id))
                })?;
                let mut plugin_ctx = PluginContext::new(trace_id);
                plugin_ctx.with_plugin_id(plugin_id.clone());
                plugin_ctx.locale = self.current_locale();
                // 两条确认路径的载荷契约（统一经 bridge_confirm 通道）：
                // - PluginAction：面板动作（面板按键契约 Custom / GotoPanel）的自由 JSON，原样透传插件；
                // - Candidate：宿主确认的历史形状 {candidate_id, query_text, user_args}——
                //   第三方插件按此契约解析，行为不得破坏。
                let (action_id, payload) = match req {
                    ConfirmRequest::PluginAction {
                        plugin_id: req_plugin_id,
                        action,
                        args,
                        ..
                    } => {
                        // 归属校验：动作声明的插件必须与活动会话一致（防跨插件动作/身份错乱）。
                        if req_plugin_id != *plugin_id {
                            return Err(SessionDispatcherError::InvalidState(format!(
                                "当前会话不属于插件 {}，无法执行面板动作",
                                req_plugin_id
                            )));
                        }
                        (action, args)
                    }
                    ConfirmRequest::Candidate {
                        candidate_id,
                        action_id,
                        query_text,
                        user_args,
                        ..
                    } => (
                        action_id,
                        serde_json::json!({
                            "candidate_id": candidate_id,
                            "query_text": query_text,
                            "user_args": user_args,
                        }),
                    ),
                };
                match plugin
                    .execute_action(&plugin_ctx, &action_id, payload)
                    .await
                {
                    Ok(()) => {
                        info!(
                            target = %plugin_id,
                            action = %action_id,
                            "插件动作执行成功"
                        );
                        Ok(RoutedConfirm {
                            outcome: ConfirmOutcome::Executed,
                            generation: session.generation,
                        })
                    }
                    Err(e) => {
                        // 插件动作失败必须带插件与动作：否则线上只剩一条无上下文的 IPC 错误。
                        error!(
                            target = %plugin_id,
                            action = %action_id,
                            error = %e,
                            "插件动作执行失败"
                        );
                        Err(SessionDispatcherError::PluginError(e.to_string()))
                    }
                }
            }
            SessionOwner::Host(_) => {
                // 默认搜索只处理宿主候选确认；插件面板动作在插件归属分支处理。
                let ConfirmRequest::Candidate {
                    candidate_id,
                    candidate_generation,
                    action_id,
                    query_text,
                    user_args,
                    first_candidate_id,
                    ..
                } = req
                else {
                    return Err(SessionDispatcherError::InvalidState(
                        "默认搜索不接受插件面板动作".to_string(),
                    ));
                };
                let state = self.search_state.read().clone();
                match state {
                    SearchSubState::InlineParam { candidate_id }
                    | SearchSubState::ParamPanel { candidate_id } => {
                        match self
                            .execute_candidate(
                                candidate_id,
                                candidate_generation,
                                &action_id,
                                &query_text,
                                &user_args,
                                first_candidate_id,
                            )
                            .await
                        {
                            Ok(()) => Ok(RoutedConfirm {
                                outcome: ConfirmOutcome::Executed,
                                generation: session.generation,
                            }),
                            Err(e) => Err(SessionDispatcherError::ExecutionError(e.0)),
                        }
                    }
                    SearchSubState::Search => {
                        // 参数缺失的裁决留在后端：候选项需要参数但用户未提供 → 引导进入参数面板。
                        let user_arg_count = {
                            let cc = self.cached_candidates.read();
                            cc.get_candidate(candidate_id)
                                .map(|c| TemplateParser::count_user_args(c.target.payload()))
                                .unwrap_or(0)
                        };
                        if user_arg_count > 0 && user_args.is_empty() {
                            // 参数面板是默认搜索的子形态：子状态自持写入，投影形态自声明。
                            *self.search_state.write() =
                                SearchSubState::ParamPanel { candidate_id };
                            self.enter_host_session(HostView::ParamPanel);
                            return Ok(RoutedConfirm {
                                outcome: ConfirmOutcome::EnterParamPanel {
                                    candidate_id,
                                    user_arg_count,
                                },
                                generation: self.current_generation(),
                            });
                        }
                        match self
                            .execute_candidate(
                                candidate_id,
                                candidate_generation,
                                &action_id,
                                &query_text,
                                &user_args,
                                first_candidate_id,
                            )
                            .await
                        {
                            Ok(()) => Ok(RoutedConfirm {
                                outcome: ConfirmOutcome::Executed,
                                generation: session.generation,
                            }),
                            Err(e) => Err(SessionDispatcherError::ExecutionError(e.0)),
                        }
                    }
                }
            }
        }
    }

    /// 共享骨架：读取并克隆活动会话，校验会话未结束与请求代际一致。
    /// 参数：request_generation - 请求携带的代际。
    /// 返回：校验通过的活动会话快照（确认入口共用）。
    pub(super) fn active_session_checked(
        &self,
        request_generation: u64,
    ) -> Result<ActiveSession, SessionDispatcherError> {
        let session = self.active_session.read().clone();
        if session.owner.is_ended() {
            return Err(SessionDispatcherError::InvalidState(
                "No active session".to_string(),
            ));
        }
        self.validate_generation(request_generation, session.generation)?;
        Ok(session)
    }

    /// 校验请求携带的代际与当前会话一致（会话归属切换后过期请求不得执行到新会话）。
    /// 参数：request_generation - 请求携带的代际；session_generation - 当前会话代际。
    /// 返回：Ok(()) 或 InvalidState 错误。
    pub(super) fn validate_generation(
        &self,
        request_generation: u64,
        session_generation: u64,
    ) -> Result<(), SessionDispatcherError> {
        if request_generation != session_generation {
            return Err(SessionDispatcherError::InvalidState(format!(
                "会话已过期（期望代际 {}，实际 {}），请重试",
                session_generation, request_generation
            )));
        }
        Ok(())
    }

    /// 判断本次确认是否应把默认动作改写为显式唤醒动作（「回车等同 Shift+Enter」）。
    /// 参数：action_id - 请求动作 ID；ctx - 执行上下文。
    /// 返回：请求的是默认动作、开关开启、且该目标类型已注册唤醒动作时为 true。
    pub(super) fn enter_wakes_first(&self, action_id: &str, ctx: &ExecutionContext) -> bool {
        if action_id != ACTION_EXECUTE {
            return false;
        }
        let enabled = self
            .window_behavior_settings()
            .map(|s| s.wake_existing_first)
            .unwrap_or(false);
        if !enabled {
            return false;
        }
        self.executor_registry
            .read()
            .resolve(ctx, ACTION_ACTIVATE_WINDOW)
            .is_ok()
    }

    /// 执行候选项：构造执行上下文 → 记录搜索行为 → 解析执行器 → 执行（含失败回退）。
    /// 参数：candidate_id - 候选项 ID；candidate_generation - 候选缓存世代；
    ///       action_id - 动作 ID；query_text - 发起确认时的查询文本；
    ///       user_args - 用户参数（行内参数/参数面板场景）；
    ///       first_candidate_id - 排序列表首位候选项 ID（None 表示不计入准确率统计）。
    /// 返回：Ok(()) 或执行错误。
    pub(super) async fn execute_candidate(
        &self,
        candidate_id: CandidateId,
        candidate_generation: u64,
        action_id: &str,
        query_text: &str,
        user_args: &[String],
        first_candidate_id: Option<CandidateId>,
    ) -> Result<(), ConfirmError> {
        // 候选世代校验：缓存刷新（60s 定时/安装监控/配置变更）后 id 重排，
        // 旧世代确认载荷可能指向错误候选，直接拒绝。
        {
            let cached = self.cached_candidates.read();
            if candidate_generation != 0 && cached.generation() != candidate_generation {
                return Err(ConfirmError(format!(
                    "候选缓存已刷新（世代 {} != {}），请重试",
                    cached.generation(),
                    candidate_generation
                )));
            }
        }
        // 执行耗时从确认入口开始计：用户感知的是「按回车到动作发生」的整体延迟。
        let started = Instant::now();
        let normalized_query = normalize_search_text(query_text);
        // 候选快照后释放锁（record 对远端增强器经 RPC，不跨 await 持锁）
        let (exec_ctx, candidate_snapshot, accuracy_keyword_match) = {
            let cached = self.cached_candidates.read();
            let candidate = cached
                .get_candidate(candidate_id)
                .ok_or_else(|| ConfirmError(format!("候选项未找到: id={}", candidate_id)))?;
            let snapshot = self.parameter_snapshot.lock().clone();
            let exec_ctx = ExecutionContext {
                target: candidate.target.clone(),
                display_name: candidate.name.clone(),
                user_args: user_args.to_vec(),
                parameter_snapshot: snapshot,
                locale: self.current_locale(),
            };
            let accuracy_keyword_match =
                QueryKeywordMatch::classify(&normalized_query, &candidate.keywords);
            (exec_ctx, cached.clone(), accuracy_keyword_match)
        };
        // 准确率上下文：None 表示不计入；Some(None) 表示首位命中；
        // Some(Some(name)) 表示非首位启动，并记录列表首位候选项显示名。
        let accuracy_first_candidate = match first_candidate_id {
            None => None,
            Some(first_id) if first_id == candidate_id => Some(None),
            Some(first_id) => match candidate_snapshot.get_candidate(first_id) {
                Some(first) => Some(Some(first.name.clone())),
                None => {
                    warn!(
                        candidate_id,
                        first_candidate_id = first_id,
                        "首位候选项不在候选快照中，跳过本次准确率统计"
                    );
                    None
                }
            },
        };
        // 记录搜索行为：通知式 fire-and-forget（远端增强器 record RPC 超时 2s×N，
        // 不阻塞执行器解析与执行；失败仅告警，见 RemoteComponent::record）。
        let pipeline = {
            let guard = self.search_pipeline.read();
            guard.clone()
        };
        if let Some(pipeline) = pipeline {
            let query_text = query_text.to_string();
            let config_manager = self.config_manager();
            tauri::async_runtime::spawn(async move {
                pipeline
                    .record(candidate_id, candidate_snapshot.as_ref(), &query_text)
                    .await;
                // 记录后立即落盘组件运行态（启动历史/查询亲和），与用户配置分离，
                // 避免重启后统计归零；未注入 ConfigManager（CLI 场景）时跳过。
                if let Some(config_manager) = config_manager {
                    config_manager.flush_runtime_state();
                }
            });
        }
        // 回车等同 Shift+Enter 的改写、执行器解析、唤醒失败回退均在公共尾段完成
        // （与固定面板执行共用，行为单点维护，见 execute_with_context）。
        let result = self
            .execute_with_context(
                &exec_ctx,
                action_id,
                started,
                &format!("candidate:{}", candidate_id),
            )
            .await;
        // 准确率统计只记成功启动：执行失败不构成「用户启动了该候选项」。
        if result.is_ok() {
            if let Some(first_candidate) = accuracy_first_candidate {
                // 锁在块内读取并立即释放，落盘不跨 await。
                let stats = self.search_accuracy.read().clone();
                if let Some(stats) = stats {
                    let snapshot = stats.record(
                        query_text,
                        &exec_ctx.display_name,
                        exec_ctx.target.payload(),
                        first_candidate.as_deref(),
                        accuracy_keyword_match,
                    );
                    // 记录后广播最新快照：设置窗口的统计页据此实时刷新。
                    let emitter = self.search_accuracy_emitter.read().clone();
                    if let Some(emitter) = emitter {
                        emitter(snapshot);
                    }
                }
            }
        }
        result
    }

    /// 全局快捷启动入口 —— 直接执行一个执行目标，不依赖活动会话与候选缓存。
    ///
    /// 供 hotkey-config 的快捷启动绑定使用：候选项目标在配置保存时已快照为
    /// `ExecutionTarget`，触发时直接复用公共执行尾段（唤醒改写、执行器解析、失败回退）。
    /// 参数：target - 待执行目标；display_name - 日志与通知用展示名。
    /// 返回：Ok(()) 或执行错误文本。
    pub async fn execute_quick_launch(
        &self,
        target: ExecutionTarget,
        display_name: &str,
    ) -> Result<(), String> {
        let exec_ctx = ExecutionContext {
            target,
            display_name: display_name.to_string(),
            user_args: Vec::new(),
            parameter_snapshot: self.parameter_snapshot.lock().clone(),
            locale: self.current_locale(),
        };
        self.execute_with_context(&exec_ctx, ACTION_EXECUTE, Instant::now(), "quick-launch")
            .await
            .map_err(|error| error.0)
    }

    /// 执行器直调公共尾段：唤醒改写 → 解析执行 → 唤醒失败回退。
    ///
    /// 候选确认与固定项执行的唯一公共路径；路由裁决一律经 `resolve`/`resolve_fallback`
    /// 查找接口完成，`get_actions` 仅用于展示永不参与路由。
    /// 参数：exec_ctx - 执行上下文；action_id - 动作 ID；started - 确认入口计时起点；
    ///       scope - 日志作用域（候选项 `candidate:{id}` / 固定项 `pinned:{index}`）。
    /// 返回：Ok(()) 或执行错误。
    pub(super) async fn execute_with_context(
        &self,
        exec_ctx: &ExecutionContext,
        action_id: &str,
        started: Instant,
        scope: &str,
    ) -> Result<(), ConfirmError> {
        // 回车等同 Shift+Enter：开启后默认动作改走显式唤醒动作，失败回退与
        // Shift+Enter 完全一致（launch_new_on_failure 决定是否启动新实例）。
        // 目标类型未注册唤醒动作时保持原动作（网址、命令、插件候选等）。
        let action_id = if self.enter_wakes_first(action_id, exec_ctx) {
            ACTION_ACTIVATE_WINDOW
        } else {
            action_id
        };

        // 锁在 await 前已全部释放；插件候选（ExecutionTarget::Plugin）由宿主内置
        // PluginWakeExecutor 处理，统一经本管道。
        let executor = {
            let registry = self.executor_registry.read();
            registry.resolve(exec_ctx, action_id).map_err(|e| {
                // 解析失败意味着「这个目标没有该动作」或注册冲突，用户侧表现为「回车没反应」。
                error!(
                    scope = scope,
                    candidate = %exec_ctx.display_name,
                    action = %action_id,
                    error = %e,
                    "执行器解析失败"
                );
                ConfirmError(e.to_string())
            })?
        };

        match executor.execute(exec_ctx, action_id).await {
            Ok(()) => {
                info!(
                    "[执行成功] {} '{}', action='{}', duration_ms={}",
                    scope,
                    exec_ctx.display_name,
                    action_id,
                    started.elapsed().as_millis() as u64
                );
                Ok(())
            }
            Err(ExecutionError::ActivationFailed { fallback_action }) => {
                // 窗口唤醒失败：按配置决定是否回退执行。
                let launch_new = self
                    .window_behavior_settings()
                    .map(|s| s.launch_new_on_failure)
                    .unwrap_or(true);
                if launch_new {
                    let fallback_executor = {
                        let registry = self.executor_registry.read();
                        registry
                            .resolve_fallback(exec_ctx, &fallback_action)
                            .map_err(|e| {
                                error!(
                                    scope = scope,
                                    candidate = %exec_ctx.display_name,
                                    action = %fallback_action,
                                    error = %e,
                                    "回退执行器解析失败"
                                );
                                ConfirmError(e.to_string())
                            })?
                    };
                    fallback_executor
                        .execute(exec_ctx, &fallback_action)
                        .await
                        .map_err(|e| {
                            error!(
                                scope = scope,
                                candidate = %exec_ctx.display_name,
                                action = %fallback_action,
                                error = %e,
                                duration_ms = started.elapsed().as_millis() as u64,
                                "回退执行失败"
                            );
                            ConfirmError(e.to_string())
                        })?;
                    info!(
                        "[执行成功] {} '{}', action='{}' (fallback from '{}'), duration_ms={}",
                        scope,
                        exec_ctx.display_name,
                        fallback_action,
                        action_id,
                        started.elapsed().as_millis() as u64
                    );
                } else {
                    info!(
                        "[执行忽略] {} '{}', activation failed for '{}', fallback disabled",
                        scope, exec_ctx.display_name, action_id
                    );
                }
                Ok(())
            }
            Err(e) => {
                // 失败必须带候选与动作：否则线上只有 IPC 错误串，无法知道「哪个条目、哪个动作」挂了。
                error!(
                    scope = scope,
                    candidate = %exec_ctx.display_name,
                    action = %action_id,
                    error = %e,
                    duration_ms = started.elapsed().as_millis() as u64,
                    "执行失败"
                );
                Err(ConfirmError(e.to_string()))
            }
        }
    }
}
