//! 会话投影状态机、会话事件推送与插件唤醒。

use super::*;
use std::sync::Arc;
use tracing::{debug, error, info, warn};
use zerolaunch_plugin_api::services::ParameterSnapshot;
use zerolaunch_plugin_api::{PanelInteraction, PluginContext, PluginMode, Query, QueryResponse};

use super::super::session_state::{
    ActiveSession, HostView, InputMatch, PluginIdentity, PluginPanelContent, PluginView,
    ResultActionDto, SessionOwner, SessionStateEvent,
};
use crate::sdk::HostApi;

impl SessionDispatcher {
    pub(super) fn apply_session_projection(&self, evaluated: &EvaluatedQuery) {
        if let Some(plugin_id) = &evaluated.owner {
            // 展示形态：keep_search_bar 决定行内/全页面；非面板响应按行内形态进入。
            let view = match &evaluated.response {
                QueryResponse::CustomPanel {
                    keep_search_bar, ..
                } => {
                    if *keep_search_bar {
                        PluginView::Panel
                    } else {
                        PluginView::Immersive
                    }
                }
                _ => PluginView::Panel,
            };
            // 插件面板命中即进入插件会话投影：投递语义（无条件推送，语义见 deliver_plugin_session）。
            self.deliver_plugin_session(
                PluginIdentity {
                    plugin_id: plugin_id.clone(),
                    view,
                    input_match: evaluated.match_model.clone(),
                },
                None,
            );
            return;
        }
        match &evaluated.response {
            QueryResponse::InlineParam { candidate_id, .. } => {
                *self.search_state.write() = SearchSubState::InlineParam {
                    candidate_id: *candidate_id,
                };
                self.enter_host_session(HostView::InlineParam);
            }
            _ => {
                *self.search_state.write() = SearchSubState::Search;
                self.enter_host_session(HostView::Search);
            }
        }
    }
    // ==================== 会话维护 ====================

    /// 进入宿主会话投影（变更通知语义）：形态变化时递增代际并更新活动会话；
    /// 投影未变则不推送。
    ///
    /// 适用：载荷随 `bridge_query` 响应下发的宿主形态（默认搜索 / 行内参数 / 参数面板）——
    /// 前端渲染这些形态不依赖事件投递。
    pub(super) fn enter_host_session(&self, view: HostView) {
        self.enter_session_inner(SessionOwner::Host(view), None, false);
    }

    /// 投递插件会话投影（投递语义）：无条件推送，不按投影变化裁剪。
    ///
    /// 不变式：插件的归属/交互契约/输入匹配模型**只能**经事件送达前端（查询响应不含这些字段），
    /// 而前端可在不发任何 IPC 的情况下本地退出面板（后端无从观测），故"投影未变"
    /// 不能作为"前端已持有交互契约"的依据——命中路径必须每次投递，否则同面板重入会
    /// 丢失交互契约（Escape 等按键失效）。此处不得按投影变化"优化"为变更通知。
    ///
    /// 调用方：① UI 查询命中插件（`content` 为 None，载荷随查询响应下发）；
    /// ② 热键唤醒（`content` 是唤醒路径唯一的载荷通道）。
    pub(super) fn deliver_plugin_session(
        &self,
        identity: PluginIdentity,
        content: Option<PluginPanelContent>,
    ) {
        self.enter_session_inner(SessionOwner::Plugin(identity), content, true);
    }

    /// 会话投影写入内部实现：`content` 为唤醒路径的面板渲染载荷，`deliver` 为投递语义
    /// （无条件推送，语义见 `deliver_plugin_session`）。
    pub(super) fn enter_session_inner(
        &self,
        owner: SessionOwner,
        content: Option<PluginPanelContent>,
        deliver: bool,
    ) {
        debug_assert!(
            content.is_none() || matches!(owner, SessionOwner::Plugin(_)),
            "面板渲染载荷只属于插件会话"
        );
        let mut session = self.active_session.write();
        let changed = session.owner != owner;
        if !changed && !deliver {
            return;
        }
        // 代际随会话投影写入递增（单一数据源：ActiveSession.generation）。
        let generation = if changed {
            session.generation + 1
        } else {
            session.generation
        };
        if changed {
            *session = ActiveSession {
                generation,
                owner: owner.clone(),
            };
        }
        drop(session);
        self.push_session_state(generation, &owner, content);
    }

    /// 推送会话状态事件（无 emitter 的 CLI 场景直接跳过）。
    ///
    /// 事件载荷按 `owner` 分派：宿主会话不带插件字段；插件会话在投递时解析交互契约
    /// （不入会话身份：配置变更需即时生效，且不参与代际比较）。
    pub(super) fn push_session_state(
        &self,
        generation: u64,
        owner: &SessionOwner,
        content: Option<PluginPanelContent>,
    ) {
        let Some(emitter) = self.session_emitter.read().clone() else {
            return;
        };
        let event = match owner {
            SessionOwner::Host(view) => SessionStateEvent::Host {
                generation,
                view: *view,
            },
            SessionOwner::Plugin(identity) => SessionStateEvent::Plugin {
                generation,
                identity: identity.clone(),
                interaction: self.resolve_interaction(identity),
                panel_content: content.map(Box::new),
            },
        };
        emitter(event);
    }

    /// 解析插件交互契约 —— 注册中心查不到时按宿主默认键降级并告警
    /// （宿主固定面板的归属不在注册表，其契约固定为宿主默认值，不告警）。
    ///
    /// 该状态可由用户操作稳定到达（卸载/禁用与在途查询并发：查询返回后写入投影时插件已注销），
    /// 故只降级不 panic。
    pub(super) fn resolve_interaction(&self, identity: &PluginIdentity) -> PanelInteraction {
        // 宿主固定面板的交互契约即宿主默认值（不经插件注册表，不告警）。
        if pinned_panel::is_pinned_owner(&identity.plugin_id) {
            return PanelInteraction::default();
        }
        match self.plugin_registry.get(&identity.plugin_id) {
            Some(plugin) => plugin.interaction_policy(),
            None => {
                warn!(
                    plugin_id = identity.plugin_id.as_str(),
                    "会话归属的插件不在注册中心，交互契约按宿主默认降级"
                );
                PanelInteraction::default()
            }
        }
    }

    /// 会话重置：参数面板/行内参数/搜索恒重置；插件模式仅当 `reset_plugins` 为 true 时重置
    /// （支持隐藏/显示间保持插件面板状态）。返回 true 表示实际执行了重置。
    pub fn reset_session(&self, reset_plugins: bool) -> bool {
        let mut session = self.active_session.write();
        let should_reset = match &session.owner {
            SessionOwner::Plugin(_) => reset_plugins,
            SessionOwner::Host(view) => *view != HostView::None,
        };
        if !should_reset {
            return false;
        }
        let changed = !session.owner.is_ended();
        let generation = if changed {
            session.generation + 1
        } else {
            session.generation
        };
        if changed {
            *session = ActiveSession {
                generation,
                owner: SessionOwner::Host(HostView::None),
            };
        }
        // 默认搜索子状态重置（InlineParam/ParamPanel 属本调度器内嵌状态；
        // 插件面板状态由插件自己管理，宿主不感知）。
        *self.search_state.write() = SearchSubState::Search;
        *self.parameter_snapshot.lock() = ParameterSnapshot::empty();
        drop(session);
        // 会话结束投影：唯一事件通道推送（原 session-reset 事件已删除）。
        if changed {
            self.push_session_state(generation, &SessionOwner::Host(HostView::None), None);
        }
        true
    }

    /// 当前活动会话（克隆）。
    pub fn current_session(&self) -> ActiveSession {
        self.active_session.read().clone()
    }

    /// 当前会话形态的 snake_case 词（CLI `/v1/session` 等只读场景）。
    pub fn current_view_str(&self) -> &'static str {
        // 形态词是 'static：单次加锁读数后守卫即释放，无非原子多次读取。
        let view = {
            let session = self.active_session.read();
            session.owner.view_str()
        };
        view
    }

    /// 当前会话代际。
    pub fn current_generation(&self) -> u64 {
        self.active_session.read().generation
    }

    /// 重新推送当前会话投影（配置变更后调用，面板内调整防抖等即时生效）。
    pub fn reemit_current_session(&self) {
        let session = self.active_session.read().clone();
        if session.owner.is_ended() {
            return;
        }
        self.push_session_state(session.generation, &session.owner, None);
    }

    /// 搜索栏唤醒：捕获系统参数快照。
    pub async fn on_search_bar_wake(&self) -> Result<(), SessionDispatcherError> {
        let host_api = self.host_api.read().clone().ok_or_else(|| {
            SessionDispatcherError::NotInitialized(
                "HostApi not initialized in SessionDispatcher".to_string(),
            )
        })?;
        let snapshot = host_api.capture_parameter_snapshot().await;
        *self.parameter_snapshot.lock() = snapshot;
        debug!("📸 搜索栏唤醒，系统参数快照已捕获");
        Ok(())
    }

    /// 热键唤醒插件（独立插件）：捕获参数快照 → 空查询 → 进入全页面接管会话。
    /// 响应必须为 CustomPanel 且 keep_search_bar=false（全页面接管契约；keep_search_bar=true
    /// 属违约：debug 构建 panic 暴露、release 构建按声明形态降级为 PluginPanel 正常唤醒）；
    /// 载荷经会话事件 panelContent 一并推送（窗口隐藏时前端无查询响应可依赖）。
    /// 非 CustomPanel 响应（List/Empty）属契约违约，返回错误（前端无载荷可渲染，
    /// 静默进入会导致前后端投影失步）。
    /// 唤醒与 UI 查询共用版本计数器：唤醒开始即递增使在途 UI 查询过期，查询返回后
    /// 再次校验——期间若有更新的查询/唤醒进入则本唤醒已过期，丢弃结果不进入会话
    /// （与 evaluate_query 提交流程同构），防止慢唤醒覆盖用户等待期间发起的新会话。
    pub async fn wake_plugin(&self, plugin_id: &str) -> Result<(), SessionDispatcherError> {
        // 启用校验：禁用插件不可被热键唤醒（前端热键表可能残留过期条目，
        // 后端为权威裁决，与触发词路由的「禁用即不路由」语义一致）。
        if !self.is_plugin_enabled(plugin_id) {
            return Err(SessionDispatcherError::InvalidState(format!(
                "热键唤醒的插件未启用: {}",
                plugin_id
            )));
        }
        // 形态校验：仅 panel 形态插件可热键唤醒（后端权威裁决，行内插件即使声明 hotkey 也被拒绝）
        let meta = self.plugin_registry.get_metadata(plugin_id);
        if let Some(ref meta) = meta {
            if meta.mode != PluginMode::Panel {
                return Err(SessionDispatcherError::InvalidState(format!(
                    "热键唤醒的插件 {} 为行内形态（mode=inline），仅 panel 形态插件可热键唤醒",
                    plugin_id
                )));
            }
        }
        // 版本门控：唤醒与会写会话的查询共用同一版本域——占用版本号使在途 UI 查询过期，
        // 查询返回后校验自身是否仍为最新，过期则丢弃（不写快照、不进入会话）。
        let gate = self.next_gate();

        let host_api: Arc<HostApi> = self.host_api.read().clone().ok_or_else(|| {
            SessionDispatcherError::NotInitialized(
                "HostApi not initialized in SessionDispatcher".to_string(),
            )
        })?;
        let snapshot = host_api.capture_parameter_snapshot().await;

        let plugin = self.plugin_registry.get(plugin_id).ok_or_else(|| {
            SessionDispatcherError::InvalidState(format!("热键唤醒的插件不存在: {}", plugin_id))
        })?;

        let trace_id = crate::utils::trace_id::generate_trace_id();
        let mut ctx = PluginContext::new(&trace_id);
        ctx.with_query(trace_id.clone());
        ctx.with_plugin_id(plugin_id.to_string());
        ctx.locale = self.current_locale();
        ctx.set_query_revision_gate(gate.clone());
        let query = Query {
            id: trace_id,
            raw_query: String::new(),
            search_term: String::new(),
            confirm: false,
        };

        let response = plugin.query(&ctx, &query).await.map_err(|e| {
            error!(
                target = plugin_id,
                error = %e,
                "热键唤醒插件查询失败"
            );
            SessionDispatcherError::PluginError(e.to_string())
        })?;

        // 提交门控：查询期间若有更新的同域请求进入后端，本唤醒已过期，
        // 丢弃结果返回成功（前端保持用户最新会话，不推送覆盖事件）。
        if self.is_query_stale(Some(&gate)) {
            return Ok(());
        }
        *self.parameter_snapshot.lock() = snapshot;

        // 展示形态与载荷：热键唤醒默认 = 独立插件 = 全页面接管（PluginImmersive）。
        // keep_search_bar=true（行内面板）与热键唤醒契约冲突：debug 构建用 debug_assert
        // 强制 panic 暴露（契约违约即宿主逻辑缺陷，快速定位）；release 构建正常运行——
        // 按插件声明形态降级为 PluginPanel（保留搜索栏），与 apply_session_projection 的
        // keep_search_bar → 展示形态映射保持一致，不因插件违约而中止唤醒。
        // 非 CustomPanel 响应（List/Empty）属契约违约，返回错误（前端无载荷可渲染，
        // 静默进入会导致前后端投影失步）。
        let (view, content) = match response {
            QueryResponse::CustomPanel {
                panel_type,
                data,
                actions,
                keep_search_bar,
            } => {
                debug_assert!(
                    !keep_search_bar,
                    "热键唤醒插件 {} 返回 keep_search_bar=true（行内面板）——热键唤醒仅支持全页面接管（PluginImmersive），插件契约违约",
                    plugin_id
                );
                let view = if keep_search_bar {
                    PluginView::Panel
                } else {
                    PluginView::Immersive
                };
                // 第三方插件 panel_type 统一为 third-party:<id>（前端 provider 匹配契约）
                let normalized = self.normalize_panel_type(plugin_id, &panel_type);
                (
                    view,
                    Some(PluginPanelContent {
                        panel_type: normalized,
                        data,
                        actions: actions.into_iter().map(ResultActionDto::from).collect(),
                    }),
                )
            }
            _ => {
                warn!(
                    target = plugin_id,
                    "热键唤醒插件未返回 CustomPanel 面板响应"
                );
                return Err(SessionDispatcherError::PluginError(format!(
                    "热键唤醒的插件 {} 未返回 CustomPanel 面板响应",
                    plugin_id
                )));
            }
        };
        info!(
            target = plugin_id,
            presentation = view.as_str(),
            "热键唤醒插件"
        );
        // 热键唤醒无路由裁决：按插件声明的触发词下发前端镜像谓词（声明为空则无谓词）。
        let trigger_keywords = meta
            .as_ref()
            .map(|m| m.trigger.keywords().to_vec())
            .unwrap_or_default();
        let input_match =
            (!trigger_keywords.is_empty()).then_some(InputMatch::Keywords { trigger_keywords });
        self.deliver_plugin_session(
            PluginIdentity {
                plugin_id: plugin_id.to_string(),
                view,
                input_match,
            },
            content,
        );
        // 成功唤醒后统一确保窗口可见（热键与候选项确认两条唤醒路径共用；
        // show_window 幂等，窗口已可见时无副作用）。
        host_api.show_window().await;
        Ok(())
    }
}
