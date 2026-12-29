//! 查询求值、插件定位、查询入口路由与过期门控。

use super::*;
use crate::core::parameter::{Placeholder, TemplateParser};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;
use tracing::{debug, error, info, warn};
use zerolaunch_plugin_api::{
    keyword_trigger_match, ExecutionTarget, ListItem, Plugin, PluginContext, PluginMetadata,
    PluginMode, Query, QueryChannel, QueryResponse, QueryRevisionGate,
};

use super::super::session_state::InputMatch;
use crate::utils::collapse_repeated_spaces;

impl SessionDispatcher {
    // ==================== 会话路由 ====================

    /// 日志脱敏辅助：返回（字符长度, 截断预览），避免 INFO 日志暴露完整用户输入。
    pub(super) fn log_query_preview(raw: &str) -> (usize, String) {
        const PREVIEW_LEN: usize = 24;
        let len = raw.chars().count();
        let preview: String = raw.chars().take(PREVIEW_LEN).collect();
        if len > PREVIEW_LEN {
            (len, format!("{preview}…"))
        } else {
            (len, preview)
        }
    }

    /// 分配下一个查询版本号并构造门控 —— 仅会写会话的入口调用（UI 查询、热键唤醒）。
    /// 参数：无。返回：绑定当前版本号与共享计数器的门控（注入 PluginContext 供插件判断）。
    pub(super) fn next_gate(&self) -> QueryRevisionGate {
        let revision = self.query_revision.fetch_add(1, Ordering::Relaxed) + 1;
        QueryRevisionGate::new(revision, self.query_revision.clone())
    }

    /// 查询过期门控：查询执行期间若有更新的同域请求（UI 查询/热键唤醒）进入后端，
    /// 本查询已过期。判定单调不可逆（过期后不会再变回最新），丢弃本次结果返回空响应
    /// 优于返回过期数据（旧 SessionRouter 语义，仅记录日志，由调用方丢弃结果）。
    /// `gate` 为 None 表示只读入口（无版本域，结果永不作废）。
    pub(super) fn is_query_stale(&self, gate: Option<&QueryRevisionGate>) -> bool {
        let Some(gate) = gate else {
            return false;
        };
        if gate.is_current() {
            return false;
        }
        info!(
            query_revision = gate.revision(),
            latest_query_revision = self.query_revision.load(Ordering::Relaxed),
            site = "route",
            "查询过期，丢弃查询结果"
        );
        true
    }
    /// 查询路由裁决：返回接管的插件与派生查询词；无插件命中返回 `None`（走默认搜索）。
    ///
    /// 裁决规则（确定性，与注册表迭代顺序无关）：
    /// - 前置：**输入含空格才可能命中**（框架关键词规则与检测器的提交规则都要求空格），
    ///   无空格的输入直接跳过路由——省掉无谓的跨进程判定；
    /// - 参与资格：行内形态（Panel 形态仅经热键/候选项唤醒，不参与路由）且处于启用状态；
    /// - **统一入口**：并发调用每个候选插件的 `Plugin::match_query`（内置进程内、远端经
    ///   `plugin/match_query` RPC），整体受 `ROUTE_DEADLINE` 兜底（超时/失败按不命中处理）；
    /// - 命中者按 `priority` 小者优先、同优先级按 `plugin_id` 字典序选唯一赢家；
    /// - 查询词与输入匹配模型由赢家的触发词推导：同时满足框架关键词规则 → 取其后的剩余
    ///   （模型 `keywords`，前端可本地镜像）；否则用原始输入（模型 `custom`，前端粘性）。
    ///
    /// 并发只用于压缩耗时：裁决在结果收齐后按优先级进行，绝不按响应先后决定，避免路由不可复现。
    pub(super) async fn locate_plugin(&self, raw_query: &str) -> Option<LocatedPlugin> {
        if !raw_query.contains(' ') {
            return None;
        }

        let candidates: Vec<(u32, Arc<PluginMetadata>, Arc<dyn Plugin>)> = self
            .plugin_registry
            .get_all_with_metadata()
            .into_iter()
            .filter(|(_, metadata)| {
                metadata.mode == PluginMode::Inline
                    && self.enabled_plugins.contains(metadata.id.as_str())
            })
            .map(|(plugin, metadata)| (metadata.priority, metadata, plugin))
            .collect();

        if candidates.is_empty() {
            return None;
        }

        let pending = candidates.into_iter().map(|(priority, metadata, plugin)| {
            Box::pin(async move {
                let matched = plugin
                    .match_query(raw_query, metadata.trigger.keywords())
                    .await;
                (priority, metadata, matched)
            })
        });
        let results =
            match tokio::time::timeout(ROUTE_DEADLINE, futures_util::future::join_all(pending))
                .await
            {
                Ok(results) => results,
                Err(_) => {
                    warn!(
                        raw_query_len = raw_query.chars().count(),
                        deadline_ms = ROUTE_DEADLINE.as_millis() as u64,
                        "插件查询匹配未在截止时间内全部返回，未返回的插件按不命中处理"
                    );
                    return None;
                }
            };

        let mut hits: Vec<(u32, Arc<PluginMetadata>)> = results
            .into_iter()
            .filter(|(_, _, matched)| *matched)
            .map(|(priority, metadata, _)| (priority, metadata))
            .collect();
        hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.id.cmp(&b.1.id)));

        let (priority, metadata) = hits.into_iter().next()?;
        let (search_term, match_model) =
            match keyword_trigger_match(metadata.trigger.keywords(), raw_query) {
                Some(rest) => (
                    rest.to_string(),
                    InputMatch::Keywords {
                        trigger_keywords: metadata.trigger.keywords().to_vec(),
                    },
                ),
                None => (raw_query.to_string(), InputMatch::Custom),
            };
        debug!(
            plugin_id = metadata.id.as_str(),
            priority,
            ?match_model,
            "查询路由命中插件"
        );
        Some(LocatedPlugin {
            plugin_id: metadata.id.clone(),
            search_term,
            match_model: Some(match_model),
        })
    }

    /// 空查询认领查找：已启用行内插件中声明 `claims_empty_query` 者按 `(priority, plugin_id)` 取胜者。
    ///
    /// 调用点只认 trait（内置进程内直调、远端走适配器默认 `false`），不按 kind 分支；
    /// 形态过滤与 `locate_plugin` 同口径（仅 Inline 参与路由）。
    pub(super) fn find_empty_plugin(&self) -> Option<LocatedPlugin> {
        let mut hits: Vec<(u32, Arc<PluginMetadata>)> = self
            .plugin_registry
            .get_all_with_metadata()
            .into_iter()
            .filter(|(plugin, metadata)| {
                metadata.mode == PluginMode::Inline
                    && self.enabled_plugins.contains(metadata.id.as_str())
                    && plugin.claims_empty_query()
            })
            .map(|(_, metadata)| (metadata.priority, metadata))
            .collect();
        hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.id.cmp(&b.1.id)));
        hits.into_iter().next().map(|(_, metadata)| LocatedPlugin {
            plugin_id: metadata.id.clone(),
            search_term: String::new(),
            match_model: None,
        })
    }

    /// 空查询插件执行：认领插件的 `query` 直调（派生查询词恒为空串，不参与触发词路由）。
    ///
    /// 返回 `Ok(None)` 表示插件交回（响应 `Empty`，如固定面板无配置时），调用方回落传统空查询语义；
    /// 插件处理失败按路由命中失败处理（不静默回落默认搜索，沿 IPC 错误通道上报）。
    /// 参数：trace_id - 追踪标识；query - 原始查询；gate - 查询版本门控；located - 认领裁决产物。
    #[tracing::instrument(skip(self, query, gate, located), fields(trace_id = %trace_id))]
    pub(super) async fn route_empty_plugin(
        &self,
        trace_id: &str,
        query: &Query,
        gate: &QueryRevisionGate,
        located: LocatedPlugin,
    ) -> Result<Option<RoutedQuery>, SessionDispatcherError> {
        let plugin = self
            .plugin_registry
            .get(&located.plugin_id)
            .ok_or_else(|| {
                SessionDispatcherError::InvalidState(format!(
                    "空查询插件不存在: {}",
                    located.plugin_id
                ))
            })?;
        let mut ctx = PluginContext::new(trace_id);
        ctx.with_query(trace_id.to_string());
        ctx.set_query_revision_gate(gate.clone());
        ctx.query_channel = QueryChannel::Ui;
        ctx.locale = self.current_locale();
        let plugin_query = Query {
            id: query.id.clone(),
            raw_query: query.raw_query.clone(),
            search_term: String::new(),
            confirm: false,
        };
        let mut plugin_ctx = ctx.clone();
        plugin_ctx.with_plugin_id(located.plugin_id.clone());
        match plugin.query(&plugin_ctx, &plugin_query).await {
            Ok(QueryResponse::Empty) => Ok(None),
            Ok(response) => {
                if self.is_query_stale(Some(gate)) {
                    return Ok(Some(self.routed_from(EvaluatedQuery {
                        candidate_generation: None,
                        response: QueryResponse::Empty,
                        owner: Some(located.plugin_id),
                        current: false,
                        match_model: located.match_model,
                    })));
                }
                let evaluated = EvaluatedQuery {
                    candidate_generation: None,
                    response,
                    owner: Some(located.plugin_id),
                    current: true,
                    match_model: located.match_model,
                };
                self.apply_session_projection(&evaluated);
                Ok(Some(self.routed_from(evaluated)))
            }
            Err(e) => Err(SessionDispatcherError::PluginError(e.to_string())),
        }
    }

    /// 查询求值：显式插件直调（面板通道）→ 插件；触发词命中 → 插件；否则 → 默认搜索。
    ///
    /// `explicit_plugin_id` 为 Some 时跳过触发词路由，直接查询指定插件；为 None 时
    /// 走触发词路由/默认搜索。显式直调仅 `route_query_panel` 使用。
    /// `gate` 为查询版本门控：Some = 会写会话的入口（过期则丢弃结果），
    /// None = 只读入口（无版本域，结果不作废）。
    /// 返回 `Err(PluginError)` 表示插件匹配成功但处理失败（不落入默认搜索）。
    /// 本函数不产生会话副作用：投影写入由 `apply_session_projection`（仅 UI 入口调用）
    /// 承担，CLI/面板入口在结构上不具备改写会话的能力。
    #[tracing::instrument(skip(self, query), fields(trace_id = %trace_id, query_revision, owner))]
    pub(super) async fn evaluate_query(
        &self,
        trace_id: &str,
        query: &Query,
        channel: QueryChannel,
        explicit_plugin_id: Option<&str>,
        gate: Option<&QueryRevisionGate>,
    ) -> Result<EvaluatedQuery, SessionDispatcherError> {
        if let Some(gate) = gate {
            tracing::Span::current().record("query_revision", gate.revision());
        }
        let (query_len, query_preview) = Self::log_query_preview(&query.raw_query);
        info!(
            query_revision = gate.map(|g| g.revision()).unwrap_or(0),
            raw_query_len = query_len,
            raw_query_preview = %query_preview,
            confirm = query.confirm,
            "查询开始"
        );

        let mut ctx = PluginContext::new(trace_id);
        // query_id = 查询追踪标识。
        ctx.with_query(trace_id.to_string());
        if let Some(gate) = gate {
            ctx.set_query_revision_gate(gate.clone());
        }
        ctx.query_channel = channel;
        ctx.locale = self.current_locale();

        // 目标插件定位：显式直调或查询路由裁决，均未命中 → 默认搜索；
        // 面板直调 search_term 为输入小写化，路由命中为关键词剥离结果或原始输入。
        let located: Option<LocatedPlugin> = match explicit_plugin_id {
            Some(pid) => Some(LocatedPlugin {
                plugin_id: pid.to_string(),
                search_term: query.raw_query.to_lowercase(),
                // 面板直调查询不参与路由裁决，无输入匹配模型（只读路径不写会话投影）。
                match_model: None,
            }),
            None => self.locate_plugin(&query.raw_query).await,
        };

        if let Some(LocatedPlugin {
            plugin_id,
            search_term,
            match_model,
        }) = located
        {
            let plugin = self.plugin_registry.get(&plugin_id).ok_or_else(|| {
                SessionDispatcherError::InvalidState(format!(
                    "{}: 插件不存在: {}",
                    if explicit_plugin_id.is_some() {
                        "面板查询"
                    } else {
                        "查询路由指向"
                    },
                    plugin_id
                ))
            })?;

            // 构造插件查询：面板直调 confirm 固定 false，触发词路由透传调用方 confirm。
            let plugin_query = Query {
                id: query.id.clone(),
                raw_query: query.raw_query.clone(),
                search_term,
                confirm: if explicit_plugin_id.is_some() {
                    false
                } else {
                    query.confirm
                },
            };
            let mut plugin_ctx = ctx.clone();
            plugin_ctx.with_plugin_id(plugin_id.clone());
            tracing::Span::current().record("owner", plugin_id.as_str());

            match plugin.query(&plugin_ctx, &plugin_query).await {
                Ok(response) => {
                    // 提交门控：查询执行期间若有更新的同域请求进入后端，本查询已过期
                    // （判定单调，过期后不会再变回最新），直接丢弃本次结果返回空响应。
                    if self.is_query_stale(gate) {
                        return Ok(EvaluatedQuery {
                            candidate_generation: None,
                            response: QueryResponse::Empty,
                            owner: Some(plugin_id),
                            current: false,
                            match_model,
                        });
                    }
                    info!(
                        query_revision = gate.map(|g| g.revision()).unwrap_or(0),
                        target = %plugin_id,
                        "路由命中插件"
                    );
                    Ok(EvaluatedQuery {
                        candidate_generation: None,
                        response,
                        owner: Some(plugin_id),
                        current: true,
                        match_model,
                    })
                }
                Err(e) => {
                    // 插件匹配成功但处理失败：不静默切换默认搜索，沿 IPC 错误通道上报。
                    error!(
                        query_revision = gate.map(|g| g.revision()).unwrap_or(0),
                        target = %plugin_id,
                        error = %e,
                        "插件查询执行失败"
                    );
                    Err(SessionDispatcherError::PluginError(e.to_string()))
                }
            }
        } else {
            // 默认搜索：搜索管道 + 行内参数检测 + ListItem 映射。
            // 快照后释放锁再执行（远端引擎/增强器经 RPC 可能耗时，不跨 await 持锁）
            let cached = self.candidate_snapshot();
            let Some(pipeline) = self.search_pipeline.read().clone() else {
                warn!("SearchPipeline 未初始化，返回空结果");
                // 求值未就绪不构成有效交互：不产生会话投影（与既有行为一致）。
                return Ok(EvaluatedQuery {
                    candidate_generation: None,
                    response: QueryResponse::Empty,
                    owner: None,
                    current: false,
                    match_model: None,
                });
            };
            let normalized = collapse_repeated_spaces(&query.search_term);
            let search_started = Instant::now();
            let scored_candidates = pipeline.search(&cached, &normalized).await;
            // 每次默认搜索一行：候选总数 vs 结果数 + top1 分数，足以区分
            // 「候选没进缓存」「关键词没命中」「被 top_k/排除规则截断」三类问题。
            info!(
                query_len = normalized.chars().count(),
                candidate_total = cached.get_candidates().len(),
                result_count = scored_candidates.len(),
                top_score = scored_candidates.first().map(|c| c.score).unwrap_or(0.0),
                duration_us = search_started.elapsed().as_micros() as u64,
                "默认搜索完成"
            );

            // 提交门控（与插件分支一致）：搜索计算期间若有更新的同域请求进入后端，
            // 本查询已过期，丢弃结果——过期返回空结果优于返回过期数据（并发/排队
            // 场景），同时避免过期结果被入口写入投影。
            if self.is_query_stale(gate) {
                return Ok(EvaluatedQuery {
                    candidate_generation: None,
                    response: QueryResponse::Empty,
                    owner: None,
                    current: false,
                    match_model: None,
                });
            }

            // 行内参数入口检测：查询以空格结尾 + 去掉空格后精确匹配某候选项的触发关键词。
            // 在 ListItem 映射之前检查，避免匹配时废弃已映射的结果。
            if query.raw_query.ends_with(' ') {
                let trimmed = query.search_term.trim();
                for candidate in &scored_candidates {
                    let Some(sc) = cached.get_candidate(candidate.candidate_id) else {
                        warn!(
                            "Inline param check: candidate {} not found in cache, skipping",
                            candidate.candidate_id
                        );
                        continue;
                    };
                    let user_arg_count = TemplateParser::count_user_args(sc.target.payload());
                    if user_arg_count > 0
                        && sc
                            .trigger_keywords
                            .iter()
                            .any(|kw| kw.to_lowercase() == trimmed)
                    {
                        return Ok(EvaluatedQuery {
                            candidate_generation: Some(cached.generation()),
                            response: QueryResponse::InlineParam {
                                candidate_id: sc.id,
                                trigger_keyword: trimmed.to_string(),
                                user_arg_count,
                            },
                            owner: None,
                            current: true,
                            match_model: None,
                        });
                    }
                }
            }

            // ListItem 映射：动作列表、占位符统计、系统参数标记、触发关键词。
            let results: Vec<ListItem> = scored_candidates
                .into_iter()
                .filter_map(|candidate| {
                    let Some(search_candidate) = cached.get_candidate(candidate.candidate_id)
                    else {
                        warn!(
                            "List mapping: candidate {} not found in cache, skipping",
                            candidate.candidate_id
                        );
                        return None;
                    };
                    // 动作列表统一来自 ExecutorRegistry：插件候选由宿主内置
                    // PluginWakeExecutor 提供默认「打开」动作。
                    let actions = self
                        .executor_registry
                        .read()
                        .get_actions(search_candidate.target.target_type());
                    // 副标题：插件候选展示插件描述，描述缺失时兜底插件 id
                    let subtitle = match &search_candidate.target {
                        ExecutionTarget::Plugin(plugin_id) => self
                            .plugin_registry
                            .get_metadata(plugin_id)
                            .map(|m| m.description.clone())
                            .filter(|d| !d.is_empty())
                            .unwrap_or_else(|| format!("plugin id: {}", plugin_id)),
                        _ => search_candidate.target.payload().to_string(),
                    };
                    let template_str = search_candidate.target.payload();
                    let placeholders = TemplateParser::parse(template_str);
                    let user_arg_count = placeholders
                        .iter()
                        .filter(|p| matches!(p, Placeholder::UserArg))
                        .count();
                    let has_system_params = placeholders
                        .iter()
                        .any(|p| matches!(p, Placeholder::System(_)));
                    Some(ListItem {
                        id: search_candidate.id,
                        title: search_candidate.name.clone(),
                        subtitle,
                        icon: search_candidate.icon.clone(),
                        score: candidate.score,
                        actions,
                        target_type: search_candidate.target.target_type().as_str().to_string(),
                        user_arg_count,
                        has_system_params,
                        trigger_keywords: search_candidate.trigger_keywords.clone(),
                    })
                })
                .collect();

            Ok(EvaluatedQuery {
                candidate_generation: Some(cached.generation()),
                response: QueryResponse::List { results },
                owner: None,
                current: true,
                match_model: None,
            })
        }
    }
    /// 组装路由响应：`current == false`（过期/未就绪）时 `evaluate_query` 已给出空响应；
    /// 会话代际照常回填。
    pub(super) fn routed_from(&self, mut evaluated: EvaluatedQuery) -> RoutedQuery {
        // 面板 provider key 在路由源头统一规范化：UI/CLI/面板查询得到同一契约值。
        if let Some(owner) = &evaluated.owner {
            if let QueryResponse::CustomPanel { panel_type, .. } = &mut evaluated.response {
                *panel_type = self.normalize_panel_type(owner, panel_type);
            }
        }
        RoutedQuery {
            response: evaluated.response,
            candidate_generation: evaluated
                .candidate_generation
                .unwrap_or_else(|| self.get_candidates_generation()),
            generation: self.current_generation(),
        }
    }

    /// 按求值结果写入会话投影 —— 查询链路上唯一允许改写会话状态的函数。
    /// 调用方保证仅在 `evaluated.current == true` 时调用（过期/未就绪不写投影）。
    /// UI 查询入口（搜索栏输入）——唯一允许改写会话状态的查询入口。
    /// 四条路径：空查询且有固定项 → 宿主固定面板；空查询且有认领插件 → 插件面板
    /// （交回时回落传统语义）；空查询且关闭常驻结果框 → 结束会话；其余 → 求值后写入会话投影。
    /// 参数：trace_id - 追踪标识；query - 查询。
    /// 返回：路由响应（含会话代际）。
    pub async fn route_query_ui(
        &self,
        trace_id: &str,
        query: &Query,
    ) -> Result<RoutedQuery, SessionDispatcherError> {
        // 版本门控先分配：空查询同样取代在途查询（慢响应不得覆盖退出后的投影）。
        let gate = self.next_gate();
        if query.search_term.trim().is_empty() {
            // 宿主固定面板（内置功能）：用户编排优先于插件认领与传统主页。
            let pins = self.pinned_panels();
            if !pins.is_empty() {
                if let Some(routed) = self.route_pinned_panel(trace_id, &gate, pins).await? {
                    return Ok(routed);
                }
            }
            // 空查询认领（行内插件专属）：命中则由插件渲染；
            // 插件交回（返回 Empty）则回落传统语义，保持未配置时行为不变。
            if let Some(located) = self.find_empty_plugin() {
                if let Some(routed) = self
                    .route_empty_plugin(trace_id, query, &gate, located)
                    .await?
                {
                    return Ok(routed);
                }
            }
            // 空查询 = 前端的"无会话"请求：关闭常驻结果框时无可展示的会话内容，
            // 直接结束会话（含默认搜索子状态清理），不进入搜索管道。
            // 前端因此无需在退出/回退路径上显式声明会话结束。
            if !self.is_home_enabled() {
                self.reset_session(true);
                return Ok(RoutedQuery {
                    response: QueryResponse::Empty,
                    candidate_generation: self.get_candidates_generation(),
                    generation: self.current_generation(),
                });
            }
        }
        let evaluated = self
            .evaluate_query(trace_id, query, QueryChannel::Ui, None, Some(&gate))
            .await?;
        if evaluated.current {
            self.apply_session_projection(&evaluated);
        }
        Ok(self.routed_from(evaluated))
    }

    /// CLI 查询入口（/v1/query）——只读辅助路径，不改写会话状态、结果不作废。
    /// 参数：trace_id - 追踪标识；query - 查询。返回：路由响应。
    pub async fn route_query_cli(
        &self,
        trace_id: &str,
        query: &Query,
    ) -> Result<RoutedQuery, SessionDispatcherError> {
        // 启动预热期间索引尚未就绪：只读路径等待上限时长，避免 CLI 拿到空结果集。
        self.wait_candidates_ready(CLI_CANDIDATES_WAIT).await;
        let evaluated = self
            .evaluate_query(trace_id, query, QueryChannel::Cli, None, None)
            .await?;
        Ok(self.routed_from(evaluated))
    }

    /// 面板查询入口（面板内 bridge_query 显式指定插件）——只读辅助路径，
    /// 不改写会话状态、结果不作废。
    /// 参数：trace_id - 追踪标识；query - 查询；plugin_id - 目标插件。
    /// 返回：路由响应；插件不存在时返回 `InvalidState`。
    pub async fn route_query_panel(
        &self,
        trace_id: &str,
        query: &Query,
        plugin_id: &str,
    ) -> Result<RoutedQuery, SessionDispatcherError> {
        let evaluated = self
            .evaluate_query(trace_id, query, QueryChannel::Panel, Some(plugin_id), None)
            .await?;
        Ok(self.routed_from(evaluated))
    }
}
