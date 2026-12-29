//! 候选缓存快照、刷新防重入与排除规则过滤。

use super::*;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::info;
use zerolaunch_plugin_api::services::icon_request::IconRequest;
use zerolaunch_plugin_api::{
    CachedCandidateData, CandidateId, ExecutionTarget, PluginMode, ScoredCandidate, SearchCandidate,
};

use super::super::candidate_filter::filter_candidates;
use crate::core::config::exclusion_settings::{
    exclusion_settings_to_rules, ExclusionKind, ExclusionRuleEntry, ExclusionSettings,
    EXCLUSION_CONFIG_ID,
};
use crate::utils::{collapse_repeated_spaces, normalize_search_text};

/// 推导「按目录隐藏」的规则值：路径类候选取其所在目录，非路径类候选没有文件夹语义。
///
/// 仅限本模块内使用。所在目录为盘符根（如 `C:\`）时返回 None ——
/// 屏蔽整个盘符超出「隐藏这条结果所在文件夹」的意图，前端据此关闭该选项。
fn folder_exclude_target(target: &ExecutionTarget) -> Option<String> {
    match target {
        ExecutionTarget::File(_) | ExecutionTarget::Path(_) => {
            let dir = Path::new(target.payload()).parent()?;
            // 盘符根 / UNC 根没有上级目录
            dir.parent()?;
            Some(dir.to_string_lossy().into_owned())
        }
        _ => None,
    }
}

impl SessionDispatcher {
    // ==================== 候选缓存 ====================

    /// 注册候选快照发布通知。无界面的调度器无需注册。
    pub(crate) fn set_candidates_ready_emitter(&self, emitter: CandidatesReadyEmitter) {
        *self.candidates_ready_emitter.write() = Some(emitter);
    }

    /// 发布整批候选。世代分配与快照替换共用写锁，旧数据在锁外释放。
    pub fn set_cached_candidates(&self, mut candidates: CachedCandidateData) {
        let (generation, previous) = {
            let mut current = self.cached_candidates.write();
            candidates.advance_generation_from(&current);
            (
                candidates.generation(),
                std::mem::replace(&mut *current, Arc::new(candidates)),
            )
        };
        drop(previous);
        let emitter = self.candidates_ready_emitter.read().clone();
        if let Some(emit) = emitter {
            emit(generation);
        }
    }

    /// 一次获取候选及其世代，后续读取无需持锁或复制整张表。
    pub(crate) fn candidate_snapshot(&self) -> Arc<CachedCandidateData> {
        self.cached_candidates.read().clone()
    }

    /// 返回与请求匹配的快照。兼容不带世代的旧请求（0）。
    pub(super) fn checked_candidates(
        &self,
        generation: u64,
    ) -> Result<Arc<CachedCandidateData>, String> {
        let cached = self.candidate_snapshot();
        if generation != 0 && generation != cached.generation() {
            return Err(format!(
                "候选缓存已刷新（世代 {} != {}），请重试",
                cached.generation(),
                generation
            ));
        }
        Ok(cached)
    }

    /// 获取缓存的候选项数量。
    pub fn get_cached_candidates_count(&self) -> usize {
        self.cached_candidates.read().get_candidates().len()
    }

    /// 获取所有缓存的候选项克隆。
    pub fn get_cached_candidates(&self) -> Vec<SearchCandidate> {
        self.candidate_snapshot().get_candidates().to_vec()
    }

    /// 根据 ID 获取单个缓存的候选项。
    pub fn get_cached_candidate_by_id(&self, id: CandidateId) -> Option<SearchCandidate> {
        self.cached_candidates.read().get_candidate(id).cloned()
    }

    /// 当前候选缓存世代（查询响应下发，前端确认回传校验用）。
    pub fn get_candidates_generation(&self) -> u64 {
        self.cached_candidates.read().generation()
    }

    /// 获取候选项的快照（计数 + 数据），单次锁获取保证一致性。
    pub fn get_candidates_snapshot(&self) -> (usize, Vec<SearchCandidate>) {
        let cached = self.candidate_snapshot();
        let candidates = cached.get_candidates();
        (candidates.len(), candidates.to_vec())
    }

    /// 生成沉浸式插件候选项：启用的 Panel 形态插件 → 完整候选。
    /// keywords = 插件 trigger_keywords + 名称（Panel 形态下触发词语义为候选搜索
    /// 关键字，统一归一化为小写并折叠空格）；图标为插件元数据 data URL。
    pub(crate) fn build_plugin_candidates(&self) -> Vec<SearchCandidate> {
        let mut plugin_candidates = Vec::new();
        for meta in self.plugin_registry.get_all_metadata() {
            if meta.mode != PluginMode::Panel || !self.is_plugin_enabled(&meta.id) {
                continue;
            }
            let mut keywords = Vec::new();
            for keyword in meta.trigger.keywords() {
                let normalized = normalize_search_text(keyword);
                if !keywords.contains(&normalized) {
                    keywords.push(normalized);
                }
            }
            let normalized_name = normalize_search_text(&meta.name);
            if !keywords.contains(&normalized_name) {
                keywords.push(normalized_name);
            }
            plugin_candidates.push(SearchCandidate {
                id: 0,
                name: meta.name.clone(),
                icon: IconRequest::Data(meta.icon.clone().unwrap_or_default()),
                target: ExecutionTarget::Plugin(meta.id.clone()),
                keywords,
                bias: 0.0,
                trigger_keywords: Vec::new(),
            });
        }
        plugin_candidates
    }

    /// 首次候选项采集是否已完成（启动预热结束）。
    /// 供启动阶段的后台任务与定时刷新判断是否已有权威缓存。
    pub fn candidates_ready(&self) -> bool {
        self.refresh_gate.is_ready()
    }

    /// 等待首次候选项采集完成。
    /// 只读消费方（CLI 查询）使用：采集已移出启动串行链，预热期间查询不应返回空索引。
    /// 参数：timeout - 最长等待时长。返回：是否在超时前就绪（超时由调用方按当前缓存继续）。
    pub async fn wait_candidates_ready(&self, timeout: Duration) -> bool {
        self.refresh_gate.wait_ready(timeout).await
    }

    /// 刷新候选项缓存。
    /// 所有触发源（启动预热/定时/监控/手动/配置联动）共用本入口：
    /// 并发请求由刷新闸门合并为一轮，采集期间到达的请求在其结束后补一轮。
    pub async fn refresh_candidates(&self) {
        self.refresh_gate
            .run(|| async { self.collect_into_cache().await })
            .await;
    }

    /// 采集一次候选项并写入缓存：候选管道 → 并入插件候选 → 结果排除 → 世代递增。
    /// 仅在 `refresh_candidates` 经刷新闸门放行后执行。
    pub(super) async fn collect_into_cache(&self) {
        let candidates = self.candidate_pipeline.read().await.collect().await;
        let candidates = self.merge_plugin_candidates(candidates);
        // 结果排除：采集末端的统一过滤，覆盖全部数据源与插件候选
        self.set_cached_candidates(self.apply_exclusion(candidates));
        *self.last_refresh.lock() = Some(Instant::now());
    }

    /// 将插件候选并入数据源候选缓存（启动采集与运行时刷新共用单一入口）：
    /// 不经关键字管道，仅按 target 去重。
    pub(crate) fn merge_plugin_candidates(
        &self,
        mut candidates: CachedCandidateData,
    ) -> CachedCandidateData {
        for candidate in self.build_plugin_candidates() {
            candidates.add_plugin_candidate(candidate);
        }
        candidates
    }

    /// 应用结果排除过滤：读取 `exclusion-config` 配置编译规则集并整表过滤候选。
    /// 配置缺失、反序列化失败或组件被禁用时不做任何过滤（原样返回）。
    /// 启动采集（bootstrap）与运行时刷新共用本入口，保证两处过滤口径一致。
    /// 参数：candidates - 已合并数据源与插件候选的缓存。
    /// 返回：过滤后的缓存。
    pub(crate) fn apply_exclusion(&self, candidates: CachedCandidateData) -> CachedCandidateData {
        let Some(cm) = self.config_manager() else {
            return candidates;
        };
        if !cm.is_enabled(EXCLUSION_CONFIG_ID) {
            return candidates;
        }
        let rules = cm
            .get_settings(EXCLUSION_CONFIG_ID)
            .and_then(|v| match serde_json::from_value::<ExclusionSettings>(v) {
                Ok(settings) => Some(settings),
                Err(e) => {
                    tracing::warn!(error = %e, "反序列化 exclusion-config 失败，本次不过滤");
                    None
                }
            })
            .map(|settings| exclusion_settings_to_rules(&settings))
            .unwrap_or_default();
        filter_candidates(candidates, &rules)
    }

    /// 隐藏候选项可用的方式取值（右键「不再显示」选择面板的数据来源）。
    /// 参数：candidate_id - 候选项 ID；candidate_generation - 调用方持有的候选缓存世代。
    /// 返回：精确/目录/关键字三项取值；目录项对非路径候选为 None。
    pub fn candidate_exclude_options(
        &self,
        candidate_id: CandidateId,
        candidate_generation: u64,
    ) -> Result<CandidateExcludeOptions, SessionDispatcherError> {
        let (target, name) = self.excludable_candidate(candidate_id, candidate_generation)?;
        Ok(CandidateExcludeOptions {
            exact: target.payload().to_string(),
            folder: folder_exclude_target(&target),
            keyword: name,
        })
    }

    /// 隐藏候选项：按指定方式追加一条排除规则（写入 `exclusion-config`）。
    ///
    /// 只写规则、不在此重建缓存：`apply_settings` 成功后由配置变更事件统一触发
    /// `refresh_candidates`（`ExclusionRule` 臂），使一次隐藏只产生一次重建与一次世代递增。
    /// 参数：candidate_id - 候选项 ID；candidate_generation - 调用方持有的候选缓存世代；
    ///       kind - 隐藏方式（精确 / 目录前缀 / 关键字包含）；keyword - 关键字包含的取值（其余方式忽略）。
    /// 返回：Ok(()) 表示规则已写入（同方式同取值的规则已存在时为空操作）。
    pub async fn exclude_candidate(
        &self,
        candidate_id: CandidateId,
        candidate_generation: u64,
        kind: ExclusionKind,
        keyword: &str,
    ) -> Result<(), SessionDispatcherError> {
        let (target, _name) = self.excludable_candidate(candidate_id, candidate_generation)?;
        // 规则取值一律由宿主从候选项推导（前端只传方式与关键字），避免两处算出不同目标。
        let rule_value = match kind {
            ExclusionKind::Exact => target.payload().to_string(),
            ExclusionKind::PathPrefix => folder_exclude_target(&target).ok_or_else(|| {
                SessionDispatcherError::InvalidPayload(
                    "该候选项没有所在文件夹，无法按目录隐藏".to_string(),
                )
            })?,
            ExclusionKind::Contains => {
                let trimmed = keyword.trim();
                if trimmed.is_empty() {
                    return Err(SessionDispatcherError::InvalidPayload(
                        "关键字不能为空".to_string(),
                    ));
                }
                trimmed.to_string()
            }
        };

        let Some(config_manager) = self.config_manager() else {
            return Err(SessionDispatcherError::NotInitialized(
                "ConfigManager 未注入".to_string(),
            ));
        };
        let mut settings: ExclusionSettings = config_manager
            .get_settings(EXCLUSION_CONFIG_ID)
            .and_then(|value| serde_json::from_value::<ExclusionSettings>(value).ok())
            .unwrap_or_default();
        // 幂等：同方式同取值的规则已存在时不再追加（重复条目只会增加匹配开销）。
        if settings
            .rules
            .iter()
            .any(|rule| rule.kind == kind && rule.target == rule_value)
        {
            info!("[结果排除] 规则已存在: {:?} {}", kind, rule_value);
            return Ok(());
        }
        settings.rules.push(ExclusionRuleEntry {
            kind,
            target: rule_value.clone(),
            note: String::new(),
        });
        let settings = serde_json::to_value(&settings)
            .map_err(|e| SessionDispatcherError::Internal(e.to_string()))?;
        config_manager
            .apply_settings(EXCLUSION_CONFIG_ID, settings)
            .await
            .map_err(|e| SessionDispatcherError::Internal(e.to_string()))?;
        info!("[结果排除] 已隐藏目标: {:?} {}", kind, rule_value);
        Ok(())
    }

    /// 取出可用于结果排除的候选项（世代校验 + 插件候选拒绝），返回执行目标与显示名。
    /// 参数：candidate_id - 候选项 ID；candidate_generation - 调用方持有的候选缓存世代。
    /// 返回：执行目标与显示名的克隆（已脱离候选缓存锁）。
    pub(super) fn excludable_candidate(
        &self,
        candidate_id: CandidateId,
        candidate_generation: u64,
    ) -> Result<(ExecutionTarget, String), SessionDispatcherError> {
        let cached = self
            .checked_candidates(candidate_generation)
            .map_err(SessionDispatcherError::InvalidState)?;
        let candidate = cached
            .get_candidate(candidate_id)
            .ok_or(SessionDispatcherError::CandidateNotFound(candidate_id))?;
        // 插件候选项的可见性权威是插件启用开关，不参与结果排除。
        if matches!(candidate.target, ExecutionTarget::Plugin(_)) {
            return Err(SessionDispatcherError::InvalidPayload(
                "插件候选项不支持隐藏，请在插件管理中停用该插件".to_string(),
            ));
        }
        Ok((candidate.target.clone(), candidate.name.clone()))
    }

    /// 距最近一次刷新已过去的时长。
    /// 从未刷新过时返回 Duration::MAX（定时任务视为立即到期）。
    pub fn last_refresh_elapsed(&self) -> Duration {
        match *self.last_refresh.lock() {
            Some(t) => t.elapsed(),
            None => Duration::MAX,
        }
    }

    // ==================== 调试入口 ====================

    /// 调试用：按 top_k 截断搜索结果。
    pub async fn debug_search(&self, query: &str) -> Vec<ScoredCandidate> {
        self.debug_search_snapshot(query, false).await.1
    }

    /// 调试用：保留全量结果，供分数分解观察。
    pub async fn debug_search_all(&self, query: &str) -> Vec<ScoredCandidate> {
        self.debug_search_snapshot(query, true).await.1
    }

    /// 同时返回评分所用的候选快照，避免调试页用刷新后的 ID 查询旧结果。
    pub(crate) async fn debug_search_snapshot(
        &self,
        query: &str,
        all: bool,
    ) -> (Arc<CachedCandidateData>, Vec<ScoredCandidate>) {
        let cached = self.candidate_snapshot();
        let Some(pipeline) = self.search_pipeline.read().clone() else {
            return (cached, Vec::new());
        };
        let normalized = collapse_repeated_spaces(&query.to_lowercase());
        let scored = if all {
            pipeline.search_all(&cached, &normalized).await
        } else {
            pipeline.search(&cached, &normalized).await
        };
        (cached, scored)
    }

    /// 调试用：对给定名称生成关键字列表（采集管道 DataSource 能力）。
    pub async fn debug_generate_keywords(&self, name: &str) -> Vec<String> {
        self.candidate_pipeline
            .read()
            .await
            .generate_keywords_for_name(name)
            .await
    }

    /// 调试用：运行索引采集并返回（耗时ms, 候选总数）。
    pub async fn debug_index_with_timing(&self) -> (u64, usize) {
        let start = std::time::Instant::now();
        self.refresh_candidates().await;
        let ms = start.elapsed().as_millis() as u64;
        (ms, self.get_cached_candidates_count())
    }
}
