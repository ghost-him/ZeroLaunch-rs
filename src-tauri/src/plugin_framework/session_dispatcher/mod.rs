//! SessionDispatcher —— 会话调度器（取代 SessionRouter）。
//!
//! 直接内嵌默认搜索与触发式插件的查询/确认逻辑（SessionRouter 式，无流程抽象层）：
//! 触发词路由、默认搜索（行内参数检测、ListItem 构造、参数面板引导）、候选项执行
//! （含 ActivationFailed fallback）、插件 execute_action 转发。
//! 会话系统层保留：代际、session-state 事件、面板动作通道、管道重建。
//!
//! 查询入口按能力拆分：`evaluate_query` 为无副作用的求值，仅 `route_query_ui`
//! 具备会话写入能力；CLI（`route_query_cli`）与插件面板（`route_query_panel`）为
//! 只读辅助路径，结构上不具备改写活动会话、推送事件的能力。

mod cache;
mod execution;
// 宿主固定面板（空查询固定入口的宿主内置实现，见文件内文档）。
mod pinned_panel;
mod routing;
mod session;

use dashmap::DashSet;
use parking_lot::{Mutex, RwLock};
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::{debug, error, info, warn};
use zerolaunch_plugin_api::config::ComponentType;
use zerolaunch_plugin_api::services::ParameterSnapshot;
use zerolaunch_plugin_api::{
    ActionExecutor, CachedCandidateData, CandidateId, Plugin, PluginContext, PluginKind,
    PluginMetadata, QueryResponse,
};

use super::candidate_pipeline::CandidatePipeline;
use super::component_registry::PluginComponentRegistry;
use super::executor_registry::ExecutorRegistry;
use super::registry::PluginRegistry;
use super::search_pipeline::SearchPipeline;
use super::session_state::{
    ActiveSession, HostView, InputMatch, SessionOwner, SessionStateEmitter,
};
use crate::builtin_plugin::config::window_behavior_config::{
    WindowBehaviorSettings, WINDOW_BEHAVIOR_CONFIG_ID,
};
use crate::core::config::bias_settings::{bias_settings_to_rules, BiasSettings};
use crate::core::config::{ConfigEvent, ConfigManager};
use crate::core::i18n::I18nManager;
use crate::core::search_accuracy::{SearchAccuracyEmitter, SearchAccuracyStats};
use crate::sdk::HostApi;
use crate::utils::coalescing_refresh::CoalescingRefresh;

/// 候选快照发布通知，参数是新缓存的世代。
type CandidatesReadyEmitter = Arc<dyn Fn(u64) + Send + Sync>;

/// 调度器内部错误类型。
/// 仅在 plugin_framework 层内部使用，不暴露到 IPC 边界；
/// 在 commands/ 层通过 From 转换为 BridgeError。
#[derive(Debug)]
pub enum SessionDispatcherError {
    /// 服务未初始化
    NotInitialized(String),
    /// 候选项未找到
    CandidateNotFound(u64),
    /// 请求负载无效
    InvalidPayload(String),
    /// 会话状态无效（含会话代际过期）
    InvalidState(String),
    /// 插件服务执行错误
    PluginError(String),
    /// 执行器错误
    ExecutionError(String),
    /// 常规内部错误
    Internal(String),
}

impl fmt::Display for SessionDispatcherError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SessionDispatcherError::NotInitialized(msg) => {
                write!(f, "SessionDispatcher 未初始化: {}", msg)
            }
            SessionDispatcherError::CandidateNotFound(id) => {
                write!(f, "候选项未找到: id={}", id)
            }
            SessionDispatcherError::InvalidPayload(msg) => {
                write!(f, "请求负载无效: {}", msg)
            }
            SessionDispatcherError::InvalidState(msg) => {
                write!(f, "会话状态无效: {}", msg)
            }
            SessionDispatcherError::PluginError(msg) => {
                write!(f, "插件执行错误: {}", msg)
            }
            SessionDispatcherError::ExecutionError(msg) => {
                write!(f, "执行器错误: {}", msg)
            }
            SessionDispatcherError::Internal(msg) => write!(f, "内部错误: {}", msg),
        }
    }
}

impl std::error::Error for SessionDispatcherError {}

/// 路由查询结果 —— 响应 + 会话代际。
///
/// `generation` 随响应下发（双通道代际同步，见设计 §5.4），供前端更新
/// `currentGeneration` 并在后续确认时回传校验。
#[derive(Debug)]
pub struct RoutedQuery {
    /// 展示响应。
    pub response: QueryResponse,
    /// 生成候选 ID 的缓存世代，随列表或行内参数一起返回。
    pub candidate_generation: u64,
    /// 路由完成后的会话代际。
    pub generation: u64,
}

/// 查询求值结果（无会话副作用）——由 `evaluate_query` 产出，供三个查询入口消费。
#[derive(Debug)]
struct EvaluatedQuery {
    /// 展示响应（`current == false` 时恒为空响应）。
    response: QueryResponse,
    /// 仅默认搜索使用候选缓存，其他响应不携带宿主候选 ID。
    candidate_generation: Option<u64>,
    /// 实际处理本次查询的会话归属（None = 宿主默认搜索）。
    owner: Option<String>,
    /// 本次求值是否为「最新且有效」的结果。false 的两个来源语义一致（均不写会话投影）：
    /// ① 已被同通道更新的查询取代（过期丢弃）；② 求值前置条件未就绪（搜索管道未初始化）。
    current: bool,
    /// 命中的插件路由来源（None = 默认搜索或面板直调）：
    /// 决定会话事件下发给前端的输入匹配模型。
    match_model: Option<InputMatch>,
}

/// 确认结局 —— Dispatcher 层语义，核心程序专属（无流程抽象）。
///
/// 仅由 `route_confirm` 返回并经命令层映射为 IPC 响应
/// （`BridgeConfirmResponse` 承担序列化契约，本类型不跨 IPC）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmOutcome {
    /// 动作已执行完成。
    Executed,
    /// 进入参数面板（输入收集形态）：携带参数面板专属载荷
    /// （候选 ID + 参数个数），前端据此构造输入字段，无需依赖列表项。
    EnterParamPanel {
        /// 目标候选项 ID（参数面板收集完成后确认时使用）。
        candidate_id: CandidateId,
        /// 解析目标和模板时使用的候选缓存世代。
        candidate_generation: u64,
        /// 模板参数个数（与后端 TemplateParser 计算同源）。
        user_arg_count: usize,
    },
}

/// 路由确认结果 —— 确认结局 + 会话代际。
///
/// 与 `RoutedQuery` 同模式：Dispatcher 对命令层的返回类型，承载「结局 + 会话元数据」，
/// 不含会话内部语义（子状态由 Dispatcher 自持，IPC 序列化由命令层完成）。
/// 供 `bridge_confirm` 构造 `BridgeConfirmResponse`。
#[derive(Debug)]
pub struct RoutedConfirm {
    /// 确认结局。
    pub outcome: ConfirmOutcome,
    /// 路由完成后的会话代际（进入输入收集面板会递增代际，随响应回传前端单调更新）。
    pub generation: u64,
}

/// 执行错误（确认/执行链路的错误载荷）。
#[derive(Debug, thiserror::Error)]
#[error("执行失败: {0}")]
pub struct ConfirmError(pub String);

/// 右键「不再显示」可用的隐藏方式取值 —— 宿主从候选项推导，供前端选择面板展示。
///
/// 仅在 `SessionDispatcher::candidate_exclude_options` 与命令层之间流转：
/// 三项取值的解释权在宿主（前端不自行推导路径/目录，避免两处算出不同目标）。
#[derive(Debug, Clone)]
pub struct CandidateExcludeOptions {
    /// 精确匹配目标：候选执行目标原文（文件候选即完整路径）。
    pub exact: String,
    /// 目录前缀目标：路径类候选取其所在目录；非路径候选为 None（无文件夹语义）。
    pub folder: Option<String>,
    /// 关键字包含的默认取值：候选显示名。
    pub keyword: String,
}

/// 确认请求 —— 两条确认路径的显式建模（命令层构造，Dispatcher 消费，统一经 bridge_confirm 通道）：
/// - `Candidate`：宿主确认（默认搜索：列表/行内参数/参数面板执行；插件面板内执行默认动作），全程类型化；
/// - `PluginAction`：插件面板动作（面板按键契约 Custom / GotoPanel），载荷为插件自由 JSON
///   （`execute_action` 的 IPC 契约，宿主不做形状约束）。
#[derive(Debug)]
pub enum ConfirmRequest {
    /// 宿主候选确认：执行候选项（缺参数时引导参数面板）。
    Candidate {
        /// 目标候选项 ID。
        candidate_id: CandidateId,
        /// 动作 ID。
        action_id: String,
        /// 发起确认时的查询文本。
        query_text: String,
        /// 用户参数（行内参数/参数面板场景）。
        user_args: Vec<String>,
        /// 前端最后一次观测到的会话代际。
        generation: u64,
        /// 前端最后一次观测到的候选缓存世代（refresh_candidates 递增）。
        /// 后端校验与当前缓存一致，防止刷新后 id 漂移执行错误候选。
        candidate_generation: u64,
        /// 排序列表首位候选项 ID；None 表示不计入准确率统计
        /// （插件唤醒候选、行内参数等无排序列表语义的确认不携带）。
        first_candidate_id: Option<CandidateId>,
    },
    /// 插件面板动作：自定义能力调用（面板按键契约 Custom / GotoPanel 回插件）。
    PluginAction {
        /// 声明发起动作的插件（Dispatcher 路由时校验归属，须与活动会话一致）。
        plugin_id: String,
        /// 插件动作 ID（插件 `execute_action` 的分支名）。
        action: String,
        /// 插件自定义载荷（自由 JSON）。
        args: serde_json::Value,
        /// 当前会话代际（Dispatcher 路由面板动作时填充）。
        generation: u64,
    },
}

impl ConfirmRequest {
    /// 请求携带的会话代际（两条路径共用，供调度器校验会话归属）。
    pub fn generation(&self) -> u64 {
        match self {
            ConfirmRequest::Candidate { generation, .. }
            | ConfirmRequest::PluginAction { generation, .. } => *generation,
        }
    }
}

/// 默认搜索子状态（InlineParam/ParamPanel 属默认搜索的会话状态）。
/// 行内参数的 trigger_keyword 仅存在于响应契约（QueryResponse::InlineParam），
/// 确认路由只依赖 candidate_id，无需保存触发词。
#[derive(Debug, Clone)]
enum SearchSubState {
    /// 常规搜索。
    Search,
    /// 行内参数输入中（候选已锁定）。
    InlineParam { candidate_id: CandidateId },
    /// 参数面板收集输入中（候选已锁定）。
    ParamPanel { candidate_id: CandidateId },
}

/// 路由裁决结果：接管的插件与其派生查询词。
///
/// 使用范围：仅 `SessionDispatcher` 路由内部——`locate_plugin` 产出、`evaluate_query` 消费；
/// 不参与序列化，不进入插件协议。
struct LocatedPlugin {
    /// 命中的插件 id（注册表键）。
    plugin_id: String,
    /// 传给插件的查询词：框架默认关键词判定为剥离触发词后的原文；插件自定义匹配为原始输入。
    search_term: String,
    /// 命中来源（下发前端作为输入匹配模型）；面板直调等无路由裁决的场景为 None。
    match_model: Option<InputMatch>,
}

/// 路由阶段询问全部自定义匹配插件的整体截止时间。
///
/// 使用范围：仅 `SessionDispatcher::locate_plugin`。单次远程匹配另有 100ms RPC 超时；
/// 此处是"全部插件收齐"的总兜底——超时后未返回的插件按不接管处理并告警，绝不阻塞输入。
const ROUTE_DEADLINE: Duration = Duration::from_millis(150);

/// CLI 查询等待首次候选项采集完成的上限。
///
/// 使用范围：仅 `SessionDispatcher::route_query_cli`。候选项采集已移出启动串行链，
/// CLI 是只读消费方，预热期间等待索引而非返回空结果集；超时后按当前缓存继续。
const CLI_CANDIDATES_WAIT: Duration = Duration::from_secs(60);

pub struct SessionDispatcher {
    /// 插件注册中心（插件 init 在 bootstrap 完成）。
    plugin_registry: Arc<PluginRegistry>,
    /// 插件级启用状态集合（注册/启停时同步；路由与 wake_plugin 启用校验的权威依据——
    /// 禁用插件即使前端热键表残留也不得被唤醒）。DashSet 并发安全，免去外部锁。
    enabled_plugins: DashSet<String>,
    /// 活动会话（权威投影，代际随其写入递增）。
    active_session: RwLock<ActiveSession>,

    // ---- 横切：默认搜索服务（Dispatcher 直接持有，管道重建对查询无感）----
    search_pipeline: Arc<RwLock<Option<SearchPipeline>>>,
    candidate_pipeline: Arc<tokio::sync::RwLock<CandidatePipeline>>,
    cached_candidates: Arc<RwLock<Arc<CachedCandidateData>>>,
    executor_registry: Arc<RwLock<ExecutorRegistry>>,
    config_manager: Arc<RwLock<Option<Arc<ConfigManager>>>>,
    host_api: RwLock<Option<Arc<HostApi>>>,
    /// 后端翻译服务（查询上下文填充当前语言用；CLI 场景不注入时为空串）。
    i18n: RwLock<Option<Arc<I18nManager>>>,
    /// 默认搜索子状态（行内参数/参数面板）。
    search_state: RwLock<SearchSubState>,
    /// 当前会话的系统参数快照（唤醒时捕获，执行动作时消费）。
    parameter_snapshot: Arc<Mutex<ParameterSnapshot>>,
    /// 固定面板图标兜底缓存（手填条目无落盘图标时按需解析复用，key 为 `target_type\0target`）。
    pinned_icon_cache: RwLock<HashMap<String, String>>,
    /// 插件运行时组件注册中心（管道重建工厂）。
    components: PluginComponentRegistry,
    /// 上次构建管道时的 top_k 值。
    last_top_k: RwLock<usize>,
    /// 最近一次候选项刷新的时间点（所有触发源共用：定时/监控/手动/配置联动）。
    /// None 表示从未刷新过（定时任务应视为超期立即刷新）；
    /// 每次 refresh_candidates 成功更新，供 auto-refresh 周期任务判断是否到达间隔。
    last_refresh: Mutex<Option<Instant>>,
    /// 候选项采集闸门：并发刷新请求合并为一轮，采集期间到达的请求结束后补一轮。
    refresh_gate: CoalescingRefresh,
    /// 预热、定时、手动和配置触发的刷新共用同一通知。
    candidates_ready_emitter: RwLock<Option<CandidatesReadyEmitter>>,

    /// 会话状态推送回调（bootstrap 注入；CLI 无窗口场景不注入）。
    session_emitter: RwLock<Option<SessionStateEmitter>>,
    /// 查询版本计数器 —— 单一版本域：仅会写会话的入口参与（UI 查询与热键唤醒），
    /// 只读入口（CLI/面板）不分配版本号、结果不作废。
    query_revision: Arc<AtomicU64>,
    /// 搜索准确率统计（bootstrap 注入；未注入时不记录启动统计）。
    search_accuracy: RwLock<Option<Arc<SearchAccuracyStats>>>,
    /// 搜索准确率更新推送回调（bootstrap 注入；未注入时不广播）。
    search_accuracy_emitter: RwLock<Option<SearchAccuracyEmitter>>,
}

impl SessionDispatcher {
    /// 创建调度器。
    /// 参数：plugin_registry - 插件注册中心（注册/注销/枚举）。
    pub fn new(plugin_registry: Arc<PluginRegistry>) -> Self {
        Self {
            plugin_registry,
            enabled_plugins: DashSet::new(),

            active_session: RwLock::new(ActiveSession {
                generation: 0,
                owner: SessionOwner::Host(HostView::None),
            }),
            search_pipeline: Arc::new(RwLock::new(None)),
            candidate_pipeline: Arc::new(tokio::sync::RwLock::new(CandidatePipeline::new())),
            cached_candidates: Arc::new(RwLock::new(Arc::new(CachedCandidateData::new()))),
            executor_registry: Arc::new(RwLock::new(ExecutorRegistry::new())),
            config_manager: Arc::new(RwLock::new(None)),
            host_api: RwLock::new(None),
            i18n: RwLock::new(None),
            search_state: RwLock::new(SearchSubState::Search),
            parameter_snapshot: Arc::new(Mutex::new(ParameterSnapshot::empty())),
            pinned_icon_cache: RwLock::new(HashMap::new()),
            components: PluginComponentRegistry::new(),
            last_top_k: RwLock::new(10),
            last_refresh: Mutex::new(None),
            refresh_gate: CoalescingRefresh::new(),
            session_emitter: RwLock::new(None),
            candidates_ready_emitter: RwLock::new(None),
            query_revision: Arc::new(AtomicU64::new(0)),
            search_accuracy: RwLock::new(None),
            search_accuracy_emitter: RwLock::new(None),
        }
    }

    // ==================== 注册与装配 ====================

    /// 注册一个执行器；注册冲突（目标类型/动作被占用）时拒绝并记录错误，不 panic。
    pub fn register_executor(&self, executor: Arc<dyn ActionExecutor>) {
        if let Err(e) = self.executor_registry.write().register(executor) {
            error!("执行器注册被拒绝（目标类型/动作冲突）: {}", e);
        }
    }

    /// 注销一个执行器（按 component_id）。
    pub fn unregister_executor(&self, component_id: &str) {
        self.executor_registry.write().unregister(component_id);
    }

    /// 注册一个插件（内置/第三方统一入口）。
    ///
    /// 不再建立触发词索引：路由在每次查询时按注册表元数据判定（权威来源即 `PluginMetadata`），
    /// 因此同名触发词可以并存——多个插件同时命中时按 `(priority, plugin_id)` 确定性裁决。
    /// `enabled` 为当前持久化启用状态：禁用插件仅登记不参与路由（启用恢复即改回该状态位）。
    pub fn register_plugin(
        &self,
        plugin: Arc<dyn Plugin>,
        metadata: Arc<PluginMetadata>,
        enabled: bool,
    ) {
        debug!(
            plugin_id = metadata.id.as_str(),
            mode = ?metadata.mode,
            enabled,
            "插件注册完成"
        );
        self.plugin_registry.register(plugin, metadata.clone());
        self.set_plugin_enabled_state(&metadata.id, enabled);
    }

    /// 规范化前端面板类型：第三方插件统一为 `third-party:<plugin_id>`
    /// （前端按插件 id 注册 provider）；内置插件与宿主固定面板保留自定义 panel_type。
    ///
    /// kind 在函数内部解析，调用点不接触 `PluginKind`；元数据缺失属宿主状态异常，
    /// 保留原值并告警（面板仍可渲染，仅 provider 匹配可能回落）。
    fn normalize_panel_type(&self, plugin_id: &str, panel_type: &str) -> String {
        // 宿主固定面板不进入插件注册表：panel_type 即前端 provider key，原样保留。
        if pinned_panel::is_pinned_owner(plugin_id) {
            return panel_type.to_string();
        }
        match self.plugin_registry.get_metadata(plugin_id).map(|m| m.kind) {
            Some(PluginKind::ThirdParty) => format!("third-party:{}", plugin_id),
            Some(PluginKind::Builtin) => panel_type.to_string(),
            None => {
                warn!(
                    plugin_id,
                    panel_type, "面板类型规范化时插件元数据缺失，保留原值"
                );
                panel_type.to_string()
            }
        }
    }

    /// 会话归属该插件时结束会话（注销与禁用共用：两者语义都是「该插件不再可路由」）。
    fn drop_owned_session(&self, plugin_id: &str) {
        let owned = {
            let session = self.active_session.read();
            matches!(&session.owner, SessionOwner::Plugin(identity) if identity.plugin_id == plugin_id)
        };
        if owned {
            self.reset_session(true);
        }
    }

    /// 注销一个插件：移除注册与启用状态；活动会话属于该插件时先执行会话重置。
    pub fn unregister_plugin(&self, plugin_id: &str) {
        self.plugin_registry.unregister(plugin_id);
        self.enabled_plugins.remove(plugin_id);

        self.drop_owned_session(plugin_id);
    }

    /// 写入插件级启用状态（路由与 wake_plugin 启用校验共用同一状态源）。
    fn set_plugin_enabled_state(&self, plugin_id: &str, enabled: bool) {
        if enabled {
            self.enabled_plugins.insert(plugin_id.to_string());
        } else {
            self.enabled_plugins.remove(plugin_id);
        }
    }

    /// 查询插件级启用状态（wake_plugin 启用校验；禁用插件不可被热键唤醒）。
    pub fn is_plugin_enabled(&self, plugin_id: &str) -> bool {
        self.enabled_plugins.contains(plugin_id)
    }

    /// 插件启用状态变更：禁用 → 该插件立即退出路由（搜索不再路由到它）并结束其会话；
    /// 启用 → 恢复路由资格。插件实例仍保留在 registry 中，不销毁。
    pub fn set_plugin_enabled(&self, plugin_id: &str, enabled: bool) {
        self.set_plugin_enabled_state(plugin_id, enabled);
        if !enabled {
            self.drop_owned_session(plugin_id);
        }
    }

    /// 设置 HostApi 引用。
    pub fn set_host_api(&self, host_api: Arc<HostApi>) {
        *self.host_api.write() = Some(host_api);
    }

    /// 设置候选管道。
    pub async fn set_candidate_pipeline(&self, pipeline: CandidatePipeline) {
        *self.candidate_pipeline.write().await = pipeline;
    }

    /// 设置搜索管道。
    pub fn set_search_pipeline(&self, pipeline: SearchPipeline) {
        *self.last_top_k.write() = pipeline.top_k();
        *self.search_pipeline.write() = Some(pipeline);
    }

    /// 设置配置管理器。
    pub fn set_config_manager(&self, config_manager: Arc<ConfigManager>) {
        *self.config_manager.write() = Some(config_manager);
    }

    /// 读取 ConfigManager 引用（未注入时为 None——CLI 场景不注入，相关逻辑直接降级）。
    fn config_manager(&self) -> Option<Arc<ConfigManager>> {
        self.config_manager.read().as_ref().cloned()
    }

    /// 注入后端翻译服务（bootstrap 注入；CLI 场景不注入，locale 降级为空串）。
    pub fn set_i18n_manager(&self, i18n: Arc<I18nManager>) {
        *self.i18n.write() = Some(i18n);
    }

    /// 当前界面语言；未注入翻译服务时返回空串（远端插件兼容空串）。
    fn current_locale(&self) -> String {
        self.i18n
            .read()
            .as_ref()
            .map(|i| i.current_language())
            .unwrap_or_default()
    }

    /// 常驻结果框（空查询主页）是否开启 —— 决定空查询是"加载主页"还是"无会话请求"。
    /// 组件未注册或配置不可读时按开启处理：配置不可读不改变查询语义。
    fn is_home_enabled(&self) -> bool {
        self.window_behavior_settings()
            .map(|s| s.is_show_home_on_empty_query)
            .unwrap_or(true)
    }

    /// 读取窗口行为配置（read-at-use）。
    /// 返回：组件未注册或配置无法解析时为 None，由调用方决定降级方向。
    fn window_behavior_settings(&self) -> Option<WindowBehaviorSettings> {
        self.config_manager()
            .and_then(|cm| cm.get_settings(WINDOW_BEHAVIOR_CONFIG_ID))
            .and_then(|v| match serde_json::from_value::<WindowBehaviorSettings>(v) {
                Ok(settings) => Some(settings),
                Err(e) => {
                    tracing::warn!(error = %e, "反序列化 window-behavior-config 失败，按缺失处理");
                    None
                }
            })
    }

    /// 注入搜索准确率统计（bootstrap 注入；未注入时不记录启动统计）。
    pub fn set_search_accuracy(&self, stats: Arc<SearchAccuracyStats>) {
        *self.search_accuracy.write() = Some(stats);
    }

    /// 注入搜索准确率更新推送回调（bootstrap 拿到 AppHandle 后调用；CLI 场景不注入）。
    pub fn set_search_accuracy_emitter(&self, emitter: SearchAccuracyEmitter) {
        *self.search_accuracy_emitter.write() = Some(emitter);
    }

    /// 注入会话状态推送回调（bootstrap 拿到 AppHandle 后调用；CLI 场景不注入）。
    pub fn set_session_emitter(&self, emitter: SessionStateEmitter) {
        *self.session_emitter.write() = Some(emitter);
    }

    /// 组件注册中心引用（管道重建）。
    pub fn components(&self) -> &PluginComponentRegistry {
        &self.components
    }

    /// 插件注册中心引用。
    pub fn plugin_registry(&self) -> &Arc<PluginRegistry> {
        &self.plugin_registry
    }

    // ==================== 管道与配置事件 ====================

    /// 重建候选管道：从 ConfigManager 构建 → 注入偏置规则 → 替换管道 → 刷新候选项。
    async fn rebuild_candidate_pipeline(&self) {
        let Some(cm) = self.config_manager() else {
            return;
        };
        let mut new_pipeline = self.components.build_candidate_pipeline(&cm);
        // 从 BiasConfig 注入固定偏移量规则
        let rules = cm
            .get_settings("bias-config")
            .and_then(|v| serde_json::from_value::<BiasSettings>(v).ok())
            .map(|settings| bias_settings_to_rules(&settings))
            .unwrap_or_default();
        new_pipeline.set_bias_rules(rules);
        *self.candidate_pipeline.write().await = new_pipeline;
        self.refresh_candidates().await;
    }

    /// 根据当前注册的搜索引擎和分数增强器重建搜索管道。
    pub fn rebuild_search_pipeline(&self) {
        let Some(cm) = self.config_manager() else {
            return;
        };
        let top_k = *self.last_top_k.read();
        // build_search_pipeline 恒返回 Some：无引擎时返回透传管道（候选零分，仅增强器排序）。
        match self.components.build_search_pipeline(&cm, top_k) {
            Some(pipeline) => {
                info!("搜索管道已重建 (top_k: {})", pipeline.top_k());
                *self.search_pipeline.write() = Some(pipeline);
            }
            None => {
                // 防御分支：正常情况下不可达（build 恒 Some）。
                warn!("搜索管道重建返回 None，保留原管道");
            }
        }
    }

    /// 引擎互斥不变量：仅允许一个启用的搜索引擎。保持 keep_id 启用，禁用其他启用的引擎
    /// （经 set_enabled 持久化并发布事件，各入口统一生效；disable 事件不会再走互斥，无递归）。
    fn enforce_single_search_engine(&self, keep_id: &str) {
        let Some(cm) = self.config_manager() else {
            return;
        };
        let others: Vec<String> = self
            .components
            .search_engine_ids()
            .into_iter()
            .filter(|id| id != keep_id && cm.is_enabled(id))
            .collect();
        if !others.is_empty() {
            warn!(
                "SearchEngine 互斥：启用 {} 时自动禁用 {}",
                keep_id,
                others.join(", ")
            );
            for id in others {
                let _ = cm.set_enabled(&id, false);
            }
        }
    }

    /// 处理配置变更事件。
    pub async fn handle_config_event(&self, event: &ConfigEvent) {
        match event {
            ConfigEvent::SettingsChanged {
                component_type,
                component_id,
            } => {
                debug!("配置变更事件: {} ({:?})", component_id, component_type);
                match component_type {
                    ComponentType::DataSource
                    | ComponentType::KeywordOptimizer
                    | ComponentType::KeywordInjector => {
                        info!("数据源/关键词优化器配置变更，刷新候选项缓存");
                        self.refresh_candidates().await;
                    }
                    ComponentType::SearchEngine | ComponentType::ScoreBooster => {
                        info!("搜索引擎/分数增强器配置变更，重建搜索管道");
                        self.rebuild_search_pipeline();
                    }
                    ComponentType::Core => {
                        debug!("Core 组件({})配置变更，无需响应", component_id);
                    }
                    ComponentType::BiasRule => {
                        info!("偏置规则配置变更，重建候选管道");
                        self.rebuild_candidate_pipeline().await;
                    }
                    ComponentType::ExclusionRule => {
                        info!("结果排除规则配置变更，刷新候选项");
                        self.refresh_candidates().await;
                    }
                    _ => {
                        debug!("{:?} 配置变更，无需响应", component_type);
                    }
                }
            }
            ConfigEvent::EnabledChanged {
                component_type,
                component_id,
                enabled,
            } => {
                debug!(
                    "启用状态变更事件: {} ({:?}), enabled={}",
                    component_id, component_type, enabled
                );
                match component_type {
                    ComponentType::DataSource
                    | ComponentType::KeywordOptimizer
                    | ComponentType::KeywordInjector
                    | ComponentType::BiasRule => {
                        info!("组件或偏置规则启用状态变更，重建候选管道");
                        self.rebuild_candidate_pipeline().await;
                    }
                    ComponentType::SearchEngine => {
                        if *enabled {
                            // 引擎互斥（后端权威不变量）：启用新引擎时自动禁用其他启用的引擎，
                            // 任意入口（UI toggle / CLI / 配置导入）启用都经事件统一生效。
                            self.enforce_single_search_engine(component_id);
                        }
                        info!("搜索引擎启用状态变更，重建搜索管道");
                        self.rebuild_search_pipeline();
                    }
                    ComponentType::ScoreBooster => {
                        info!("分数增强器启用状态变更，重建搜索管道");
                        self.rebuild_search_pipeline();
                    }
                    ComponentType::ExclusionRule => {
                        // 组件禁用时过滤整体停用，故启用状态变更需重建候选缓存
                        info!("结果排除组件启用状态变更，刷新候选项");
                        self.refresh_candidates().await;
                    }
                    ComponentType::Plugin => {
                        // 锚点不变量：Plugin 组件 id == plugin id，直接作为启用键。
                        info!(
                            "插件启用状态变更，更新触发词索引: {} enabled={}",
                            component_id, enabled
                        );
                        self.set_plugin_enabled(component_id, *enabled);
                    }
                    ComponentType::ActionExecutor | ComponentType::Core => {
                        debug!("ActionExecutor/Core 启用状态变更，无需响应");
                    }
                }
            }
            ConfigEvent::Registered { .. } | ConfigEvent::Unregistered { .. } => {}
            ConfigEvent::PluginRegistered(adapters) => {
                info!("第三方插件运行时组件已注册: {}", adapters.plugin_id);
                for comp in &adapters.components {
                    if let Some(ds) = comp.clone().as_data_source() {
                        self.components.register_data_source(ds);
                    }
                    if let Some(ex) = comp.clone().as_action_executor() {
                        self.register_executor(ex);
                    }
                    if let Some(engine) = comp.clone().as_search_engine() {
                        self.components.register_search_engine(engine);
                    }
                    if let Some(booster) = comp.clone().as_score_booster() {
                        self.components.register_score_booster(booster);
                    }
                    if let Some(optimizer) = comp.clone().as_keyword_optimizer() {
                        self.components.register_keyword_optimizer(optimizer);
                    }
                    if let Some(injector) = comp.clone().as_keyword_injector() {
                        self.components.register_keyword_injector(injector);
                    }
                    if let Some(p) = comp.clone().as_plugin() {
                        // 按组件持久化启用状态决定是否建立触发词路由（禁用插件重启后不路由）
                        let enabled = self
                            .config_manager()
                            .map(|cm| cm.is_enabled(comp.core.component_id()))
                            .unwrap_or(true);
                        self.register_plugin(p.clone(), adapters.metadata.clone(), enabled);
                        // 远端插件 init（内置 init 在 bootstrap Phase B 统一执行）：
                        // 通知插件进程完成初始化（无宿主句柄，平台能力经 host RPC）。
                        // fire-and-forget：init 不阻塞配置事件循环（插件挂起时
                        // RPC 超时可能达 10s，串行循环内会拖累后续配置事件）；
                        // 失败仅记 error——注册已完成，进程存活时查询等仍可用。
                        let mut init_ctx = PluginContext::new("init");
                        init_ctx.locale = self.current_locale();
                        let plugin_id = adapters.plugin_id.clone();
                        let component_id = comp.core.component_id().to_string();
                        tauri::async_runtime::spawn(async move {
                            if let Err(e) = p.init(&init_ctx, None).await {
                                error!(
                                    "远端插件 {} 组件 {} init 失败: {}",
                                    plugin_id, component_id, e
                                );
                            }
                        });
                    }
                }
                // 重建候选管道以包含新组件
                self.rebuild_candidate_pipeline().await;
                // 重建搜索管道以包含新引擎/增强器
                self.rebuild_search_pipeline();
            }
            ConfigEvent::PluginUnregistered(adapters) => {
                info!("第三方插件运行时组件已解注册: {}", adapters.plugin_id);
                self.unregister_plugin(&adapters.plugin_id);
                for comp in &adapters.components {
                    if comp.is_data_source() {
                        self.components
                            .unregister_data_source(comp.core.component_id());
                    }
                    if comp.is_action_executor() {
                        self.unregister_executor(comp.core.component_id());
                    }
                    if comp.is_search_engine() {
                        self.components
                            .unregister_search_engine(comp.core.component_id());
                    }
                    if comp.is_score_booster() {
                        self.components
                            .unregister_score_booster(comp.core.component_id());
                    }
                    if comp.is_keyword_optimizer() {
                        self.components
                            .unregister_keyword_optimizer(comp.core.component_id());
                    }
                    if comp.is_keyword_injector() {
                        self.components
                            .unregister_keyword_injector(comp.core.component_id());
                    }
                }
                // 重建候选管道以移除已解注册的组件
                self.rebuild_candidate_pipeline().await;
                // 重建搜索管道以移除已解注册的引擎/增强器
                self.rebuild_search_pipeline();
            }
        }
    }
}

#[cfg(test)]
mod tests;
