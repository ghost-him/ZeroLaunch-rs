use super::super::session_state::{PluginPanelContent, SessionStateEvent};
use super::*;
use crate::builtin_plugin::executor::{ACTION_ACTIVATE_WINDOW, ACTION_EXECUTE};
use crate::core::config::setting_builders::SchemaBuilder;
use crate::core::resource::AppResourceService;
use crate::core::storage::HostStorage;
use crate::core::timer::TokioTimerManager;
use crate::test_support::*;
use async_trait::async_trait;
use tempfile::tempdir;
use zerolaunch_plugin_api::config::{
    ComponentCore, ComponentType, ConfigError, Configurable, SettingDefinition,
};
use zerolaunch_plugin_api::plugin::{
    PanelInteraction, PanelKeyAction, PanelKeyBinding, PluginTrigger,
};
use zerolaunch_plugin_api::services::icon_request::IconRequest;
use zerolaunch_plugin_api::services::storage::storage_service::StorageService;
use zerolaunch_plugin_api::services::theme::{Theme, ThemeProvider};
use zerolaunch_plugin_api::{
    keyword_trigger_match, ExecutionContext, ExecutionError, ExecutionTarget, Query, QueryChannel,
    SearchCandidate,
};
use zerolaunch_plugin_api::{ActionExecutor, ResultAction, TargetType};
use zerolaunch_plugin_api::{
    HostApiError, PluginError, PluginHandle, PluginKind, PluginMetadata, PluginMode,
};

/// 测试主题提供器，固定返回浅色主题。
struct StubThemeProvider;

impl ThemeProvider for StubThemeProvider {
    /// 返回固定浅色主题供测试 HostApi 构造。
    fn current_system_theme(&self) -> Result<Theme, HostApiError> {
        Ok(Theme::Light)
    }
}

/// 构建仅含桩组件的 HostApi（测试专用，不触达真实平台能力）。
/// 平台端口用 mock_platform_services() 全桩构造（主题提供器替换为本地固定浅色桩）。
fn test_host_api() -> Arc<HostApi> {
    let storage: Arc<dyn StorageService> = Arc::new(StubStorageService);
    let mut platform = mock_platform_services();
    platform.theme_provider = Arc::new(StubThemeProvider);
    let api = HostApi::builder("mock_icons".to_string())
        .platform(platform)
        .parameter_resolver(Arc::new(StubParameterResolver))
        .timer_manager(Arc::new(TokioTimerManager::new()))
        .storage_service(storage)
        .app_icon_paths(AppResourceService::new("mock_icons".to_string()).into_paths())
        .model_service(Arc::new(StubModelService))
        .notify_callback(|_, _| {})
        .hide_window_callback(|| {})
        .show_window_callback(|| {})
        .is_window_visible_callback(|| false)
        .set_window_position_callback(|_, _| {})
        .build()
        .expect("构建测试 HostApi 失败");
    Arc::new(api)
}

/// 触发词路由测试用最小插件桩 —— 仅填充元数据（触发词）与匹配裁决，其余方法空实现。
/// 只引用内置动作常量与配置类型（plugin_framework 仅允许依赖 builtin_plugin 的 config/executor 声明，见 P3 特例）。
struct TriggerStubPlugin {
    /// 插件级元数据：`trigger_keywords` 决定框架关键词判定的输入。
    metadata: PluginMetadata,
    /// 组件级身份。
    core: ComponentCore,
    /// 自定义匹配结果：None = 不覆盖（跑与生产默认实现同一份关键词判定）；Some = 覆盖返回值。
    custom_verdict: Option<bool>,
    /// 空查询认领响应：None = 不认领（默认）；Some = 认领且 `query` 返回该响应
    /// （`Empty` 表示交回、回落传统空查询语义；`CustomPanel` 表示接管渲染）。
    /// 仅限本文件测试模块内使用，供空查询认领路由测试构造认领桩。
    empty_claim_response: Option<QueryResponse>,
}

impl TriggerStubPlugin {
    /// 该桩的插件级元数据副本（注册中心条目数据源）。
    fn metadata_arc(&self) -> Arc<PluginMetadata> {
        Arc::new(self.metadata.clone())
    }

    fn with_trigger(trigger: &str) -> Self {
        Self::with_trigger_and_id(trigger, &format!("test.{}", trigger))
    }

    /// 以 panel 形态（独立插件）构造：query 返回 Empty（非 CustomPanel），
    /// 供热键唤醒契约违约路径测试（mode 校验通过后仍会因响应非 CustomPanel 被拒）。
    fn with_panel_trigger(trigger: &str) -> Self {
        let mut plugin = Self::with_trigger(trigger);
        plugin.metadata.mode = PluginMode::Panel;
        plugin
    }

    /// 以 inline 形态 + 声明热键构造：热键唤醒应被 mode 校验拒绝（行内插件不可热键唤醒）。
    fn with_inline_hotkey_trigger(trigger: &str) -> Self {
        let mut plugin = Self::with_trigger(trigger);
        plugin.metadata.hotkey = Some("Ctrl+E".to_string());
        plugin
    }

    /// 指定插件 id 的构造器：允许两个插件声明相同触发词（用于并存与优先级裁决测试）。
    fn with_trigger_and_id(trigger: &str, id: &str) -> Self {
        Self {
            metadata: PluginMetadata {
                id: id.to_string(),
                name: format!("stub-{}", trigger),
                version: "0.1.0".to_string(),
                description: "测试桩".to_string(),
                author: "test".to_string(),
                trigger: PluginTrigger::Keywords {
                    keywords: vec![trigger.to_string()],
                },
                trigger_example: None,
                supported_os: Vec::new(),
                priority: 0,
                kind: PluginKind::Builtin,
                hotkey: None,
                icon: None,
                mode: PluginMode::Inline,
            },
            core: ComponentCore::new(
                id.to_string(),
                "测试桩".to_string(),
                "触发词路由测试".to_string(),
                ComponentType::Plugin,
                0,
            ),
            custom_verdict: None,
            empty_claim_response: None,
        }
    }

    /// 自定义匹配桩：`match_query` 恒返回指定结果（触发词仍声明，用于验证
    /// "覆盖后由插件自行判定，不再走框架关键词规则"）。
    fn with_custom_matcher(trigger: &str, matched: bool) -> Self {
        let mut plugin = Self::with_trigger(trigger);
        plugin.custom_verdict = Some(matched);
        plugin
    }

    /// 空查询认领桩（接管渲染）：`query` 返回行内面板，`claims_empty_query` 为 true。
    /// 仅限本文件测试模块内使用，供空查询认领路由测试构造认领桩。
    fn with_empty_claim_panel(id: &str) -> Self {
        let mut plugin = Self::with_trigger_and_id("zz-empty-stub", id);
        plugin.empty_claim_response = Some(QueryResponse::CustomPanel {
            panel_type: "test-empty".to_string(),
            data: serde_json::json!({}),
            actions: Vec::new(),
            keep_search_bar: true,
        });
        plugin
    }

    /// 空查询认领桩（交回）：`query` 返回 `Empty`，`claims_empty_query` 为 true。
    /// 仅限本文件测试模块内使用，供认领后交回传统语义的回落测试。
    fn with_empty_claim_empty(id: &str) -> Self {
        let mut plugin = Self::with_trigger_and_id("zz-empty-stub", id);
        plugin.empty_claim_response = Some(QueryResponse::Empty);
        plugin
    }
}

impl Configurable for TriggerStubPlugin {
    fn core(&self) -> &ComponentCore {
        &self.core
    }

    fn setting_schema(&self) -> Vec<SettingDefinition> {
        Vec::new()
    }
}

#[async_trait]
impl Plugin for TriggerStubPlugin {
    async fn init(
        &self,
        _ctx: &PluginContext,
        _handle: Option<Arc<PluginHandle>>,
    ) -> Result<(), PluginError> {
        Ok(())
    }

    async fn query(
        &self,
        _ctx: &PluginContext,
        _query: &Query,
    ) -> Result<QueryResponse, PluginError> {
        Ok(self
            .empty_claim_response
            .clone()
            .unwrap_or(QueryResponse::Empty))
    }

    /// 空查询认领：构造时给定认领响应即认领否则不认领。
    fn claims_empty_query(&self) -> bool {
        self.empty_claim_response.is_some()
    }

    /// 查询匹配：未指定自定义结果时，按生产默认实现同一份共享关键词判定作答。
    async fn match_query(&self, raw_query: &str, keywords: &[String]) -> bool {
        self.custom_verdict
            .unwrap_or_else(|| keyword_trigger_match(keywords, raw_query).is_some())
    }

    async fn execute_action(
        &self,
        _ctx: &PluginContext,
        _action_id: &str,
        _payload: serde_json::Value,
    ) -> Result<(), PluginError> {
        Ok(())
    }
}

/// 关键词模型插件注册后参与路由：触发词 + 空格命中并切出查询词；无空格不命中。
/// 回归：此前 bootstrap 只调 plugin_registry().register（不参与路由），
/// 导致内置触发式插件（translator/calculator）路由恒 miss、静默落入默认搜索。
#[tokio::test]
async fn keyword_model_plugin_routes_on_trigger_with_space() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    let plugin = Arc::new(TriggerStubPlugin::with_trigger("="));
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), true);

    let hit = dispatcher
        .locate_plugin("= 1+1")
        .await
        .expect("触发词 + 空格应命中");
    assert_eq!(hit.plugin_id, "test.=");
    assert_eq!(hit.search_term, "1+1");

    // 无空格分隔 → 不命中（与前端关键词镜像判定一致）
    assert!(dispatcher.locate_plugin("=1+1").await.is_none());
}

/// 禁用插件后不再参与路由；重新启用后恢复。对未注册插件启用无害。
/// 回归：config_set_enabled 对 Plugin 类型组件曾「无需响应」，禁用后插件仍可路由使用。
#[tokio::test]
async fn set_plugin_enabled_toggles_routing() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    let plugin = Arc::new(TriggerStubPlugin::with_trigger("="));
    let plugin_id = plugin.metadata.id.clone();
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), true);
    assert!(dispatcher.locate_plugin("= 1+1").await.is_some());

    dispatcher.set_plugin_enabled(&plugin_id, false);
    assert!(dispatcher.locate_plugin("= 1+1").await.is_none());

    dispatcher.set_plugin_enabled(&plugin_id, true);
    assert!(dispatcher.locate_plugin("= 1+1").await.is_some());

    // 对未注册插件启用：无害（无路由资格可恢复）
    dispatcher.set_plugin_enabled("not-registered", true);
    assert!(dispatcher.locate_plugin("= 1+1").await.is_some());
}

/// 持久化为禁用的插件注册时不参与路由（重启后保持禁用语义）。
#[tokio::test]
async fn register_disabled_plugin_does_not_route() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    let plugin = Arc::new(TriggerStubPlugin::with_trigger("="));
    let plugin_id = plugin.metadata.id.clone();
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), false);

    assert!(dispatcher.locate_plugin("= 1+1").await.is_none());

    dispatcher.set_plugin_enabled(&plugin_id, true);
    assert!(dispatcher.locate_plugin("= 1+1").await.is_some());
}

/// 同名触发词并存不再被拒绝：多个插件同时命中时按 (priority, plugin_id) 确定性裁决，
/// 胜者禁用后次优先者接管（不因并存而失效）。
#[tokio::test]
async fn same_keyword_coexists_and_priority_decides() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    let mut plugin_a = TriggerStubPlugin::with_trigger_and_id("=", "plugin-a");
    plugin_a.metadata.priority = 10;
    let plugin_a = Arc::new(plugin_a);
    let mut plugin_b = TriggerStubPlugin::with_trigger_and_id("=", "plugin-b");
    plugin_b.metadata.priority = 20;
    let plugin_b = Arc::new(plugin_b);

    dispatcher.register_plugin(plugin_a.clone(), plugin_a.metadata_arc(), true);
    dispatcher.register_plugin(plugin_b.clone(), plugin_b.metadata_arc(), true);

    // priority 小者胜（与注册顺序、迭代顺序无关）
    assert_eq!(
        dispatcher
            .locate_plugin("= 1+1")
            .await
            .expect("两个插件都应命中")
            .plugin_id,
        "plugin-a"
    );

    dispatcher.set_plugin_enabled("plugin-a", false);
    assert_eq!(
        dispatcher
            .locate_plugin("= 1+1")
            .await
            .expect("次优先者接管")
            .plugin_id,
        "plugin-b"
    );

    dispatcher.set_plugin_enabled("plugin-b", false);
    assert!(dispatcher.locate_plugin("= 1+1").await.is_none());
}

/// 自定义匹配模型：声明 Custom 的插件由 `match_query` 裁决，不参与宿主关键词兜底；
/// 命中时查询词为原始输入（不剥离触发词）；与关键词插件同时命中时同样按优先级裁决。
#[tokio::test]
async fn custom_matcher_decides_and_competes_by_priority() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));

    // 覆盖判定返回 false：即使声明了触发词也不命中（覆盖后框架关键词规则不再参与）
    let custom_miss = Arc::new(TriggerStubPlugin::with_custom_matcher("path", false));
    dispatcher.register_plugin(custom_miss.clone(), custom_miss.metadata_arc(), true);
    assert!(dispatcher.locate_plugin("path C:\\Users").await.is_none());
    dispatcher.set_plugin_enabled("test.path", false);

    // 覆盖判定命中 + 仍声明触发词：查询词按框架规则剥离触发词（模型 keywords）
    let mut custom_hit = TriggerStubPlugin::with_custom_matcher("path", true);
    custom_hit.metadata.id = "custom-path".to_string();
    custom_hit.metadata.priority = 50;
    let custom_hit = Arc::new(custom_hit);
    dispatcher.register_plugin(custom_hit.clone(), custom_hit.metadata_arc(), true);

    let hit = dispatcher
        .locate_plugin("path C:\\Users")
        .await
        .expect("自定义匹配应接管");
    assert_eq!(hit.plugin_id, "custom-path");
    assert_eq!(hit.search_term, "C:\\Users");
    assert_eq!(
        hit.match_model,
        Some(InputMatch::Keywords {
            trigger_keywords: vec!["path".to_string()]
        })
    );

    // 覆盖判定命中 + 无触发词（检测器形态）：查询词为原始输入（模型 custom）
    let mut detector_like = TriggerStubPlugin::with_custom_matcher("url", true);
    detector_like.metadata.id = "detector-like".to_string();
    detector_like.metadata.priority = 1;
    detector_like.metadata.trigger = PluginTrigger::None;
    let detector_like = Arc::new(detector_like);
    dispatcher.register_plugin(detector_like.clone(), detector_like.metadata_arc(), true);

    let hit = dispatcher
        .locate_plugin("github.com ")
        .await
        .expect("无触发词的自定义匹配应接管");
    assert_eq!(hit.plugin_id, "detector-like");
    assert_eq!(hit.search_term, "github.com ");
    assert_eq!(hit.match_model, Some(InputMatch::Custom));

    // 与关键词插件竞争同一输入：priority 小者（关键词插件，0）胜
    let keyword = Arc::new(TriggerStubPlugin::with_trigger_and_id("path", "kw-path"));
    dispatcher.register_plugin(keyword.clone(), keyword.metadata_arc(), true);
    assert_eq!(
        dispatcher
            .locate_plugin("path x")
            .await
            .expect("应命中")
            .plugin_id,
        "kw-path"
    );
}

/// 沉浸式（Panel）形态插件不参与查询路由——面板形态仅经热键/候选项唤醒。
#[tokio::test]
async fn panel_mode_plugin_does_not_route() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    let plugin = Arc::new(TriggerStubPlugin::with_panel_trigger("paneltrig"));
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), true);

    assert!(dispatcher.locate_plugin("paneltrig x").await.is_none());
}

/// 热键唤醒测试用面板桩 —— query 返回 CustomPanel（形态由构造参数决定）。
struct PanelStubPlugin {
    metadata: PluginMetadata,
    core: ComponentCore,
    keep_search_bar: bool,
}

impl PanelStubPlugin {
    /// 该桩的插件级元数据副本（注册中心条目数据源）。
    fn metadata_arc(&self) -> Arc<PluginMetadata> {
        Arc::new(self.metadata.clone())
    }

    fn new() -> Self {
        Self::with_keep_search_bar(false)
    }

    /// 覆盖插件种类（验证 provider key 规范化按 kind 分支）。
    fn with_kind(mut self, kind: PluginKind) -> Self {
        self.metadata.kind = kind;
        self
    }

    /// 指定 keep_search_bar 的构造器：false = 全页面接管（合法）；true = 行内面板（契约违约路径测试）。
    fn with_keep_search_bar(keep_search_bar: bool) -> Self {
        Self {
            metadata: PluginMetadata {
                id: "test.panel".to_string(),
                name: "面板桩".to_string(),
                version: "0.1.0".to_string(),
                description: "热键唤醒测试".to_string(),
                author: "test".to_string(),
                trigger: PluginTrigger::Keywords {
                    keywords: vec!["test.panel".to_string()],
                },
                trigger_example: None,
                supported_os: Vec::new(),
                priority: 0,
                kind: PluginKind::Builtin,
                hotkey: Some("Ctrl+E".to_string()),
                icon: None,
                mode: PluginMode::Panel,
            },
            core: ComponentCore::new(
                "test.panel".to_string(),
                "面板桩".to_string(),
                "热键唤醒测试".to_string(),
                ComponentType::Plugin,
                0,
            ),
            keep_search_bar,
        }
    }
}

impl Configurable for PanelStubPlugin {
    fn core(&self) -> &ComponentCore {
        &self.core
    }

    fn setting_schema(&self) -> Vec<SettingDefinition> {
        Vec::new()
    }
}

#[async_trait]
impl Plugin for PanelStubPlugin {
    async fn init(
        &self,
        _ctx: &PluginContext,
        _handle: Option<Arc<PluginHandle>>,
    ) -> Result<(), PluginError> {
        Ok(())
    }

    async fn query(
        &self,
        _ctx: &PluginContext,
        _query: &Query,
    ) -> Result<QueryResponse, PluginError> {
        Ok(QueryResponse::CustomPanel {
            panel_type: "test-panel".to_string(),
            data: serde_json::json!({ "hello": "world" }),
            actions: Vec::new(),
            keep_search_bar: self.keep_search_bar,
        })
    }

    async fn execute_action(
        &self,
        _ctx: &PluginContext,
        _action_id: &str,
        _payload: serde_json::Value,
    ) -> Result<(), PluginError> {
        Ok(())
    }
}

/// 热键唤醒：空查询 → 插件 CustomPanel → 进入全页面会话并推送含载荷的会话事件。
#[tokio::test]
async fn wake_plugin_enters_immersive_session_with_content() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    dispatcher.set_host_api(test_host_api());
    let plugin = Arc::new(PanelStubPlugin::new());
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), true);

    // 捕获会话事件（后端权威投影推送的唯一通道）
    let events = Arc::new(Mutex::new(Vec::new()));
    let capture = events.clone();
    dispatcher.set_session_emitter(Arc::new(move |event| {
        capture.lock().push(event);
    }));

    dispatcher
        .wake_plugin("test.panel")
        .await
        .expect("热键唤醒应成功");

    assert_eq!(active_plugin_id(&dispatcher).as_deref(), Some("test.panel"));
    assert_eq!(dispatcher.current_view_str(), "plugin_immersive");

    let events = events.lock();
    let event = events.last().expect("应推送会话事件");
    assert_eq!(event_plugin_id(event), Some("test.panel"));
    let interaction = event_interaction(event).expect("插件事件应携带交互契约");
    let _ = &interaction.bindings;
    let content = event_panel_content(event).expect("唤醒推送应携带面板载荷");
    assert_eq!(content.panel_type, "test-panel");
    assert_eq!(content.data, serde_json::json!({ "hello": "world" }));
}

/// 禁用插件不可被热键唤醒（后端权威校验，前端热键表残留过期条目时兜底）。
#[tokio::test]
async fn wake_plugin_rejects_disabled_plugin() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    dispatcher.set_host_api(test_host_api());
    let plugin = Arc::new(PanelStubPlugin::new());
    // 禁用状态注册（enabled=false）→ 不在启用集合
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), false);

    let err = dispatcher.wake_plugin("test.panel").await.unwrap_err();
    assert!(
        err.to_string().contains("未启用"),
        "应拒绝唤醒禁用插件: {}",
        err
    );
}

/// 热键唤醒要求 CustomPanel 契约：List/Empty 响应属违约，报错避免前后端投影失步。
#[tokio::test]
async fn wake_plugin_rejects_non_custom_panel_response() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    dispatcher.set_host_api(test_host_api());
    // TriggerStubPlugin 的 query 返回 Empty（非 CustomPanel）；panel 形态才能通过 mode 校验
    let plugin = Arc::new(TriggerStubPlugin::with_panel_trigger("="));
    let plugin_id = plugin.metadata.id.clone();
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), true);

    let err = dispatcher.wake_plugin(&plugin_id).await.unwrap_err();
    assert!(
        err.to_string().contains("CustomPanel"),
        "应拒绝非 CustomPanel 响应: {}",
        err
    );
}

/// 热键唤醒仅支持 panel 形态：行内插件即使声明热键也被 mode 校验拒绝。
#[tokio::test]
async fn wake_plugin_rejects_inline_mode() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    dispatcher.set_host_api(test_host_api());
    // inline 形态 + 声明热键 → mode 校验拒绝（不进入查询）
    let plugin = Arc::new(TriggerStubPlugin::with_inline_hotkey_trigger("="));
    let plugin_id = plugin.metadata.id.clone();
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), true);

    let err = dispatcher.wake_plugin(&plugin_id).await.unwrap_err();
    assert!(
        err.to_string().contains("行内形态"),
        "应拒绝 inline 形态热键唤醒: {}",
        err
    );
}

/// 候选项唤醒走统一 executor 管道：插件候选选中（action "open"）经
/// PluginWakeExecutor 解析并执行，最终唤醒面板会话。
#[tokio::test]
async fn plugin_candidate_confirm_wakes_via_executor_pipeline() {
    let dispatcher = Arc::new(SessionDispatcher::new(Arc::new(PluginRegistry::new())));
    dispatcher.set_host_api(test_host_api());
    dispatcher.register_executor(Arc::new(
        super::super::plugin_wake_executor::PluginWakeExecutor::new(Arc::downgrade(&dispatcher)),
    ));

    let plugin = Arc::new(PanelStubPlugin::new());
    let plugin_id = plugin.metadata.id.clone();
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), true);

    // 构造插件候选并刷新进缓存
    {
        let candidates = dispatcher.build_plugin_candidates();
        assert_eq!(candidates.len(), 1, "应生成 1 个插件候选项");
        assert_eq!(
            candidates[0].target,
            ExecutionTarget::Plugin(plugin_id.clone())
        );
        assert!(
            candidates[0].keywords.contains(&plugin_id),
            "候选关键字应包含触发词"
        );
        assert!(
            candidates[0].keywords.iter().any(|k| k.contains("面板桩")),
            "候选关键字应包含插件名称"
        );
        assert!(
            matches!(candidates[0].icon, IconRequest::Data(_)),
            "候选图标应为 Data 直通（插件元数据 data URL）"
        );
    }
    dispatcher.refresh_candidates().await;

    // 查找插件候选 id（缓存重新分配）
    let candidate_id = dispatcher
        .cached_candidates
        .read()
        .get_candidates()
        .iter()
        .find(|c| matches!(c.target, ExecutionTarget::Plugin(_)))
        .expect("缓存中应存在插件候选")
        .id;

    // 统一确认路径：resolve → execute → wake_plugin
    dispatcher
        .execute_candidate(
            candidate_id,
            dispatcher.candidate_snapshot(),
            "open",
            "",
            &[],
            None,
        )
        .await
        .expect("插件候选确认应成功");

    assert_eq!(active_plugin_id(&dispatcher).as_deref(), Some("test.panel"));
    assert_eq!(dispatcher.current_view_str(), "plugin_immersive");
}

/// 热键唤醒 = 全页面接管：keep_search_bar=true（行内面板）属契约违约，
/// debug 构建用 debug_assert 强制 panic 暴露（测试构建即 debug_assertions 开启，
/// 故此处应 panic）；release 构建降级为 PluginPanel 正常唤醒（该分支在
/// debug_assertions 下不可达，release 路径不在此单测范围内）。
#[tokio::test]
#[should_panic(expected = "keep_search_bar=true")]
async fn wake_plugin_panics_on_keep_search_bar() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    dispatcher.set_host_api(test_host_api());
    let plugin = Arc::new(PanelStubPlugin::with_keep_search_bar(true));
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), true);

    // 应 panic（断言消息含 keep_search_bar=true），不返回
    let _ = dispatcher.wake_plugin("test.panel").await;
}

/// 路由测试桩 —— 记录每次 query 调用的（通道, search_term, raw_query, confirm），
/// 可选延迟配合提交门控验证。
/// 记录的查询调用：(通道, search_term, raw_query, confirm)。
type RecordedCall = (QueryChannel, String, String, bool);

struct RecordingStubPlugin {
    metadata: PluginMetadata,
    core: ComponentCore,
    calls: Arc<Mutex<Vec<RecordedCall>>>,
    delay: Option<std::time::Duration>,
}

impl RecordingStubPlugin {
    /// 该桩的插件级元数据副本（注册中心条目数据源）。
    fn metadata_arc(&self) -> Arc<PluginMetadata> {
        Arc::new(self.metadata.clone())
    }

    fn new(trigger: &str, calls: Arc<Mutex<Vec<RecordedCall>>>) -> Self {
        let id = format!("test.{}", trigger);
        Self {
            metadata: PluginMetadata {
                id: id.clone(),
                name: format!("recording-{}", trigger),
                version: "0.1.0".to_string(),
                description: "路由测试桩".to_string(),
                author: "test".to_string(),
                trigger: PluginTrigger::Keywords {
                    keywords: vec![trigger.to_string()],
                },
                trigger_example: None,
                supported_os: Vec::new(),
                priority: 0,
                kind: PluginKind::Builtin,
                hotkey: None,
                icon: None,
                mode: PluginMode::Inline,
            },
            core: ComponentCore::new(
                id,
                "路由测试桩".to_string(),
                "查询入口验证".to_string(),
                ComponentType::Plugin,
                0,
            ),
            calls,
            delay: None,
        }
    }

    /// 指定查询延迟：模拟慢查询，配合提交门控测试。
    fn with_delay(mut self, delay: std::time::Duration) -> Self {
        self.delay = Some(delay);
        self
    }
}

impl Configurable for RecordingStubPlugin {
    fn core(&self) -> &ComponentCore {
        &self.core
    }

    fn setting_schema(&self) -> Vec<SettingDefinition> {
        Vec::new()
    }
}

#[async_trait]
impl Plugin for RecordingStubPlugin {
    /// 面板按键契约：Escape → 返回。
    /// 会话投递断链时前端拿不到该声明（面板退出等按键全部失效），供投递不变式测试断言。
    fn interaction_policy(&self) -> PanelInteraction {
        PanelInteraction {
            bindings: vec![PanelKeyBinding {
                key: "Escape".to_string(),
                action: PanelKeyAction::GoBack,
            }],
            ..Default::default()
        }
    }

    async fn init(
        &self,
        _ctx: &PluginContext,
        _handle: Option<Arc<PluginHandle>>,
    ) -> Result<(), PluginError> {
        Ok(())
    }

    async fn query(
        &self,
        ctx: &PluginContext,
        query: &Query,
    ) -> Result<QueryResponse, PluginError> {
        if let Some(delay) = self.delay {
            tokio::time::sleep(delay).await;
        }
        self.calls.lock().push((
            ctx.query_channel,
            query.search_term.clone(),
            query.raw_query.clone(),
            query.confirm,
        ));
        Ok(QueryResponse::Empty)
    }

    async fn execute_action(
        &self,
        _ctx: &PluginContext,
        _action_id: &str,
        _payload: serde_json::Value,
    ) -> Result<(), PluginError> {
        Ok(())
    }
}

/// 面板直调（explicit_plugin_id + Panel 通道）：search_term 小写化、confirm 固定
/// false、不改写会话（只读辅助路径）。
#[tokio::test]
async fn route_query_panel_is_readonly_direct_call() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    let calls = Arc::new(Mutex::new(Vec::new()));
    let plugin = Arc::new(RecordingStubPlugin::new("=", calls.clone()));
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), true);

    // 调用方 confirm=true：面板直调必须强制为 false
    let query = Query {
        id: "trace".to_string(),
        raw_query: "HeLLo WoRLd".to_string(),
        search_term: String::new(),
        confirm: true,
    };
    dispatcher
        .route_query_panel("trace-1", &query, "test.=")
        .await
        .expect("面板直调应成功");

    let (channel, search_term, raw_query, confirm) = calls.lock()[0].clone();
    assert_eq!(channel, QueryChannel::Panel, "应透传 Panel 通道");
    assert_eq!(search_term, "hello world", "search_term 应为输入小写化");
    assert_eq!(raw_query, "HeLLo WoRLd", "raw_query 应保持原文");
    assert!(!confirm, "面板直调 confirm 必须固定 false");
    assert_eq!(
        dispatcher.current_view_str(),
        "none",
        "Panel 通道不改写会话"
    );
}

/// 面板 provider key 在路由源头按 kind 规范化：第三方加前缀，内置保留原值。
#[tokio::test]
async fn route_query_panel_normalizes_provider_key_by_kind() {
    let query = Query {
        id: "trace".to_string(),
        raw_query: String::new(),
        search_term: String::new(),
        confirm: false,
    };

    let third_party = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    let plugin = Arc::new(PanelStubPlugin::new().with_kind(PluginKind::ThirdParty));
    third_party.register_plugin(plugin.clone(), plugin.metadata_arc(), true);
    let routed = third_party
        .route_query_panel("trace", &query, "test.panel")
        .await
        .expect("面板查询应成功");
    match routed.response {
        QueryResponse::CustomPanel { panel_type, .. } => {
            assert_eq!(panel_type, "third-party:test.panel");
        }
        _ => panic!("期望 CustomPanel 响应"),
    }

    let builtin = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    let plugin = Arc::new(PanelStubPlugin::new().with_kind(PluginKind::Builtin));
    builtin.register_plugin(plugin.clone(), plugin.metadata_arc(), true);
    let routed = builtin
        .route_query_panel("trace", &query, "test.panel")
        .await
        .expect("面板查询应成功");
    match routed.response {
        QueryResponse::CustomPanel { panel_type, .. } => {
            assert_eq!(panel_type, "test-panel");
        }
        _ => panic!("期望 CustomPanel 响应"),
    }
}

/// 触发词路由（Ui 通道）：search_term 剥离触发词、透传 confirm、命中后写入会话投影。
#[tokio::test]
async fn route_query_ui_routes_trigger_and_enters_session() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    let calls = Arc::new(Mutex::new(Vec::new()));
    let plugin = Arc::new(RecordingStubPlugin::new("=", calls.clone()));
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), true);

    let query = Query {
        id: "trace".to_string(),
        raw_query: "= 1+1".to_string(),
        search_term: "= 1+1".to_string(),
        confirm: true,
    };
    dispatcher
        .route_query_ui("trace-1", &query)
        .await
        .expect("触发词路由应成功");

    let (channel, search_term, raw_query, confirm) = calls.lock()[0].clone();
    assert_eq!(channel, QueryChannel::Ui);
    assert_eq!(search_term, "1+1", "search_term 应为剥离触发词后的内容");
    assert_eq!(raw_query, "= 1+1", "raw_query 保持原文");
    assert!(confirm, "触发词路由应透传 confirm");
    assert_eq!(
        dispatcher.current_view_str(),
        "plugin_panel",
        "UI 通道插件命中应写入会话投影"
    );
}

/// 无触发词命中且未显式指定插件 → 默认搜索（管道未初始化返回空结果，不回填插件）。
#[tokio::test]
async fn route_query_ui_without_plugin_falls_back_to_search() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    let query = Query {
        id: "trace".to_string(),
        raw_query: "hello".to_string(),
        search_term: "hello".to_string(),
        confirm: false,
    };
    let routed = dispatcher
        .route_query_ui("trace-1", &query)
        .await
        .expect("默认搜索应成功");
    assert!(matches!(routed.response, QueryResponse::Empty));
}

/// UI 入口的行内参数投影：响应为 InlineParam 时写入行内参数子状态与展示形态
/// （`apply_session_projection` 从响应推导的唯一语义派生分支）。
#[tokio::test]
async fn route_query_ui_inline_param_writes_inline_projection() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    // 无引擎管道：候选零分透传，行内参数检测仍按缓存候选进行。
    dispatcher.set_search_pipeline(SearchPipeline::without_engine(Vec::new(), 10));
    let mut cache = CachedCandidateData::new();
    cache.add_candidate(SearchCandidate {
        id: 0,
        name: "回声".to_string(),
        icon: IconRequest::Path(String::new()),
        target: ExecutionTarget::Command("echo {}".to_string()),
        keywords: vec!["echo".to_string()],
        bias: 0.0,
        trigger_keywords: vec!["echo".to_string()],
    });
    dispatcher.set_cached_candidates(cache);

    let query = Query {
        id: "trace".to_string(),
        // 尾随空格 + 触发词精确匹配 → 行内参数入口
        raw_query: "echo ".to_string(),
        search_term: "echo ".to_string(),
        confirm: false,
    };
    let routed = dispatcher
        .route_query_ui("trace-1", &query)
        .await
        .expect("行内参数路由应成功");

    let (inline_candidate_id, trigger_keyword, user_arg_count) = match routed.response {
        QueryResponse::InlineParam {
            candidate_id,
            trigger_keyword,
            user_arg_count,
        } => (candidate_id, trigger_keyword, user_arg_count),
        other => panic!("响应应为 InlineParam: {:?}", other),
    };
    assert_eq!(trigger_keyword, "echo");
    assert_eq!(user_arg_count, 1);
    assert_eq!(
        routed.candidate_generation,
        dispatcher.get_candidates_generation()
    );
    assert_eq!(
        dispatcher.current_view_str(),
        "inline_param",
        "InlineParam 响应应写入行内参数展示形态"
    );
    assert!(
        matches!(
            *dispatcher.search_state.read(),
            SearchSubState::InlineParam { candidate_id } if candidate_id == inline_candidate_id
        ),
        "行内参数子状态应锁定响应中的候选项"
    );
}

/// 显式直调不存在的插件 → InvalidState（错误消息带入口上下文）。
#[tokio::test]
async fn route_query_panel_explicit_unknown_plugin_errors() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    let query = Query {
        id: "trace".to_string(),
        raw_query: "x".to_string(),
        search_term: "x".to_string(),
        confirm: false,
    };
    let err = dispatcher
        .route_query_panel("trace-1", &query, "ghost")
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("面板查询"),
        "错误消息应带入口上下文: {}",
        err
    );
}

/// 提交门控（仅 UI 入口有版本域）：慢查询执行期间更新的查询进入 → 旧查询过期丢弃
/// （空响应 + 仍回填归属），且**不得改写会话投影**（快查询的投影必须保留）。
/// 只读入口（CLI/面板）不分配版本号，其查询结果不作废。
#[tokio::test]
async fn route_query_ui_stale_query_discarded_without_overwriting_projection() {
    let dispatcher = Arc::new(SessionDispatcher::new(Arc::new(PluginRegistry::new())));
    dispatcher.set_search_pipeline(SearchPipeline::without_engine(Vec::new(), 10));
    let calls = Arc::new(Mutex::new(Vec::new()));
    let plugin = Arc::new(
        RecordingStubPlugin::new("=", calls.clone())
            .with_delay(std::time::Duration::from_millis(100)),
    );
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), true);

    // 慢查询：触发词命中 → 本应进入 test.= 插件面板会话
    let slow_query = Query {
        id: "trace".to_string(),
        raw_query: "= 1+1".to_string(),
        search_term: "= 1+1".to_string(),
        confirm: false,
    };
    let spawned = dispatcher.clone();
    let slow =
        tauri::async_runtime::spawn(
            async move { spawned.route_query_ui("trace-1", &slow_query).await },
        );
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;

    // 快查询：无触发词命中 → 默认搜索投影（搜索形态）
    let fast_query = Query {
        id: "trace".to_string(),
        raw_query: "hello".to_string(),
        search_term: "hello".to_string(),
        confirm: false,
    };
    let fast = dispatcher
        .route_query_ui("trace-2", &fast_query)
        .await
        .expect("新查询应成功");
    assert!(matches!(fast.response, QueryResponse::List { .. }));

    let slow = slow
        .await
        .expect("慢查询任务不应 panic")
        .expect("慢查询应返回路由结果");
    assert!(
        matches!(slow.response, QueryResponse::Empty),
        "慢查询已过期应丢弃结果"
    );
    assert_eq!(
        active_plugin_id(&dispatcher),
        None,
        "过期查询不得把会话投影改写为插件归属"
    );
    assert_eq!(
        dispatcher.current_view_str(),
        "search",
        "投影应保留快查询写入的搜索形态"
    );
}

// ==================== 会话投递不变式 ====================

/// 测试用窗口行为配置桩：承载会话层读取的窗口行为字段。
///
/// 仅限本测试模块使用（以桩替代内置配置组件，测试不引用 builtin_plugin 实现）。
struct WindowBehaviorStub {
    /// 组件身份元数据（component_id 必须为 "window-behavior-config"）。
    core: ComponentCore,
    /// 对外暴露的配置值（会话层反序列化为 WindowBehaviorSettings 读取）。
    settings: serde_json::Value,
}

impl WindowBehaviorStub {
    /// 构造常驻结果框开关为 `home_enabled` 的配置桩（唤醒开关取默认）。
    fn new(home_enabled: bool) -> Self {
        Self::with_settings(serde_json::json!({
            "is_show_home_on_empty_query": home_enabled,
            "wake_existing_first": false,
            "launch_new_on_failure": true,
        }))
    }

    /// 构造指定唤醒开关的配置桩（常驻结果框关闭）。
    fn with_wake(wake_existing_first: bool, launch_new_on_failure: bool) -> Self {
        Self::with_settings(serde_json::json!({
            "is_show_home_on_empty_query": false,
            "wake_existing_first": wake_existing_first,
            "launch_new_on_failure": launch_new_on_failure,
        }))
    }

    /// 以完整 settings 构造（component_id 固定为 window-behavior-config）。
    fn with_settings(settings: serde_json::Value) -> Self {
        Self {
            core: ComponentCore::new(
                "window-behavior-config".to_string(),
                "窗口行为配置桩".to_string(),
                String::new(),
                ComponentType::Core,
                0,
            ),
            settings,
        }
    }
}

impl Configurable for WindowBehaviorStub {
    fn core(&self) -> &ComponentCore {
        &self.core
    }

    /// 声明被读取的字段（注册时组件默认配置需通过 schema 校验）。
    fn setting_schema(&self) -> Vec<SettingDefinition> {
        vec![
            SchemaBuilder::boolean(
                "is_show_home_on_empty_query",
                "常驻结果框",
                "空查询显示常用候选项",
            )
            .build(),
            SchemaBuilder::boolean(
                "wake_existing_first",
                "回车等同 Shift+Enter",
                "默认动作先唤醒已运行实例",
            )
            .build(),
            SchemaBuilder::boolean(
                "launch_new_on_failure",
                "唤醒失败启动新实例",
                "唤醒失败时是否启动新实例",
            )
            .build(),
        ]
    }

    fn get_settings(&self) -> serde_json::Value {
        self.settings.clone()
    }
}

/// 注入承载常驻结果框开关的 ConfigManager（未注入时会话层按"开启"处理）。
async fn set_home_setting(dispatcher: &SessionDispatcher, home_enabled: bool) {
    let cm = Arc::new(ConfigManager::new(
        std::env::temp_dir().join("zl-home-setting-test"),
    ));
    cm.register(Arc::new(WindowBehaviorStub::new(home_enabled)))
        .await;
    dispatcher.set_config_manager(cm);
}

/// 注入承载唤醒开关的 ConfigManager（目录按开关取值区分，避免并行测试互相干扰）。
async fn set_wake_setting(
    dispatcher: &SessionDispatcher,
    wake_existing_first: bool,
    launch_new_on_failure: bool,
) {
    let cm = Arc::new(ConfigManager::new(std::env::temp_dir().join(format!(
        "zl-wake-setting-{wake_existing_first}-{launch_new_on_failure}"
    ))));
    cm.register(Arc::new(WindowBehaviorStub::with_wake(
        wake_existing_first,
        launch_new_on_failure,
    )))
    .await;
    dispatcher.set_config_manager(cm);
}

/// 固定面板配置桩：组件 id 为 `pinned-panel-config`，对外暴露给定条目 JSON。
/// 仅限本文件测试模块内使用，供宿主固定面板路由/固定/执行测试构造数据。
struct PinnedConfigStub {
    /// 组件身份元数据（component_id 必须为 "pinned-panel-config"）。
    core: ComponentCore,
    /// 对外暴露的固定条目（`get_settings`/`apply_settings` 直通读写供落盘路径测试）。
    items: RwLock<serde_json::Value>,
}

impl PinnedConfigStub {
    /// 以给定条目数组构造。
    fn new(items: serde_json::Value) -> Self {
        Self {
            core: ComponentCore::new(
                "pinned-panel-config".to_string(),
                "固定面板桩".to_string(),
                String::new(),
                ComponentType::Core,
                0,
            ),
            items: RwLock::new(items),
        }
    }
}

#[async_trait]
impl Configurable for PinnedConfigStub {
    fn core(&self) -> &ComponentCore {
        &self.core
    }

    fn setting_schema(&self) -> Vec<SettingDefinition> {
        Vec::new()
    }

    /// 测试桩跳过 schema 校验：读写直通内存。
    async fn validate_settings(&self, _settings: &serde_json::Value) -> Result<(), ConfigError> {
        Ok(())
    }

    fn get_settings(&self) -> serde_json::Value {
        serde_json::json!({ "items": self.items.read().clone() })
    }

    async fn apply_settings(&self, settings: serde_json::Value) -> Result<(), ConfigError> {
        // 仅接受 items 数组：注册时回填的默认空对象不得清空已有条目。
        if let Some(items) = settings.get("items") {
            if items.is_array() {
                *self.items.write() = items.clone();
            }
        }
        Ok(())
    }
}

/// 注入承载固定条目的 ConfigManager（目录按用例区分避免并行测试互相干扰）。
async fn set_pinned_items(dispatcher: &SessionDispatcher, tag: &str, items: serde_json::Value) {
    let cm = Arc::new(ConfigManager::new(
        std::env::temp_dir().join(format!("zl-pinned-test-{tag}")),
    ));
    cm.register(Arc::new(PinnedConfigStub::new(items))).await;
    dispatcher.set_config_manager(cm);
}

/// 注入同时承载固定条目与唤醒开关的 ConfigManager（同一管理器内注册双桩，
/// 避免后注册覆盖先注册：`set_config_manager` 整实例替换）。
async fn set_pinned_and_wake(
    dispatcher: &SessionDispatcher,
    tag: &str,
    items: serde_json::Value,
    wake_existing_first: bool,
    launch_new_on_failure: bool,
) {
    let cm = Arc::new(ConfigManager::new(
        std::env::temp_dir().join(format!("zl-pinned-wake-test-{tag}")),
    ));
    cm.register(Arc::new(WindowBehaviorStub::with_wake(
        wake_existing_first,
        launch_new_on_failure,
    )))
    .await;
    cm.register(Arc::new(PinnedConfigStub::new(items))).await;
    dispatcher.set_config_manager(cm);
}

/// 单条固定项 JSON（测试夹具构造）。
fn pinned_item(name: &str, target_type: &str, target: &str) -> serde_json::Value {
    serde_json::json!({
        "name": name,
        "target_type": target_type,
        "target": target,
        "icon": "",
    })
}

/// 记录型执行器桩：App 目标声明默认动作 execute、非默认动作 execute_admin 与唤醒动作。
/// `fail_wake` 为 true 时唤醒动作返回 ActivationFailed（模拟窗口未找到）。
struct RecordingExecutor {
    core: ComponentCore,
    executed: Arc<Mutex<Vec<String>>>,
    fail_wake: bool,
}

impl RecordingExecutor {
    /// 构造记录型执行器；执行过的动作 ID 追加写入 `executed`。
    fn new(executed: Arc<Mutex<Vec<String>>>, fail_wake: bool) -> Self {
        Self {
            core: ComponentCore::new(
                "test-recording-executor".to_string(),
                "记录型执行器".to_string(),
                String::new(),
                ComponentType::ActionExecutor,
                0,
            ),
            executed,
            fail_wake,
        }
    }
}

#[async_trait]
impl Configurable for RecordingExecutor {
    fn core(&self) -> &ComponentCore {
        &self.core
    }

    fn setting_schema(&self) -> Vec<SettingDefinition> {
        Vec::new()
    }
}

#[async_trait]
impl ActionExecutor for RecordingExecutor {
    fn supported_target_types(&self) -> Vec<TargetType> {
        vec![TargetType::App]
    }

    fn supported_actions(&self) -> Vec<ResultAction> {
        vec![
            ResultAction {
                id: ACTION_EXECUTE.to_string(),
                label: "打开".to_string(),
                icon: IconRequest::Path(String::new()),
                is_default: true,
                shortcut_key: String::new(),
            },
            ResultAction {
                id: ACTION_ACTIVATE_WINDOW.to_string(),
                label: "唤醒窗口".to_string(),
                icon: IconRequest::Path(String::new()),
                is_default: false,
                shortcut_key: "Shift+Enter".to_string(),
            },
            ResultAction {
                id: "execute_admin".to_string(),
                label: "以管理员身份运行".to_string(),
                icon: IconRequest::Path(String::new()),
                is_default: false,
                shortcut_key: "Ctrl+Enter".to_string(),
            },
        ]
    }

    async fn execute(
        &self,
        _ctx: &ExecutionContext,
        action_id: &str,
    ) -> Result<(), ExecutionError> {
        self.executed.lock().push(action_id.to_string());
        if self.fail_wake && action_id == ACTION_ACTIVATE_WINDOW {
            return Err(ExecutionError::ActivationFailed {
                fallback_action: ACTION_EXECUTE.to_string(),
            });
        }
        Ok(())
    }
}

/// 写入单个 App 候选项并返回其 id（id 由 add_candidate 分配）。
fn seed_app_candidate(dispatcher: &SessionDispatcher) -> CandidateId {
    seed_candidate(dispatcher, ExecutionTarget::App("test.app".to_string()))
}

/// 用指定执行目标重建单条缓存，重现刷新后 ID 被复用的情况。
fn seed_candidate(dispatcher: &SessionDispatcher, target: ExecutionTarget) -> CandidateId {
    let mut cache = CachedCandidateData::new();
    cache.add_candidate(SearchCandidate {
        id: 0,
        name: "测试应用".to_string(),
        icon: IconRequest::Path(String::new()),
        target,
        keywords: Vec::new(),
        bias: 0.0,
        trigger_keywords: Vec::new(),
    });
    let candidate_id = cache.get_candidates()[0].id;
    dispatcher.set_cached_candidates(cache);
    candidate_id
}

/// 快捷键只需要名称与目标快照。表格调用仍保留图标、目标类型及图标请求。
#[tokio::test]
async fn candidate_registry_compact_results_match_full_selection() {
    use crate::builtin_plugin::config::candidate_registry_config::CandidateRegistryConfig;

    let dispatcher = Arc::new(SessionDispatcher::new(Arc::new(PluginRegistry::new())));
    seed_app_candidate(&dispatcher);
    let registry = CandidateRegistryConfig::new(dispatcher, test_host_api());
    let full = registry
        .execute_config_action(
            "search_candidates",
            &serde_json::json!({"query": "TEST.APP"}),
        )
        .await
        .unwrap();
    let compact = registry
        .execute_config_action(
            "search_candidates",
            &serde_json::json!({"query": "测试", "compact": true}),
        )
        .await
        .unwrap();
    assert_eq!(full[0]["target"], "test.app");
    assert!(full[0]["icon"].is_string());
    assert!(full[0]["iconRequestJson"].is_string());
    assert_eq!(
        compact,
        serde_json::json!([{
            "name": "测试应用", "targetJson": full[0]["targetJson"]
        }])
    );
}

/// 成功执行候选项后写入准确率统计：总次数、首位命中、子串关系与排行均正确落盘。
#[tokio::test]
async fn executed_candidate_records_accuracy() {
    let dir = tempdir().expect("临时目录");
    let stats = Arc::new(SearchAccuracyStats::load(Arc::new(HostStorage::new(
        dir.path().to_path_buf(),
        dir.path().to_path_buf(),
        dir.path().join("cache"),
    ))));
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    dispatcher.set_search_accuracy(stats.clone());
    let emitted = Arc::new(Mutex::new(Vec::new()));
    let emitted_for_cb = emitted.clone();
    let stats_for_cb = stats.clone();
    dispatcher.set_search_accuracy_emitter(Arc::new(move || {
        let snapshot = stats_for_cb.snapshot();
        emitted_for_cb
            .lock()
            .push((snapshot.total, snapshot.success));
    }));
    let executed = Arc::new(Mutex::new(Vec::new()));
    dispatcher.register_executor(Arc::new(RecordingExecutor::new(executed.clone(), false)));
    let mut cache = CachedCandidateData::new();
    for (index, name) in ["测试应用", "首位应用"].iter().enumerate() {
        cache.add_candidate(SearchCandidate {
            id: 0,
            name: (*name).to_string(),
            icon: IconRequest::Path(String::new()),
            target: ExecutionTarget::App(format!("test.app.{}", index)),
            keywords: vec![(*name).to_string()],
            bias: 0.0,
            trigger_keywords: Vec::new(),
        });
    }
    let ids: Vec<CandidateId> = cache.get_candidates().iter().map(|c| c.id).collect();
    dispatcher.set_cached_candidates(cache);
    let candidate_id = ids[0];
    let first_candidate_id = ids[1];
    set_wake_setting(&dispatcher, false, true).await;

    dispatcher
        .execute_candidate(
            candidate_id,
            dispatcher.candidate_snapshot(),
            ACTION_EXECUTE,
            " 测试 ",
            &[],
            Some(candidate_id),
        )
        .await
        .expect("首个候选项执行应成功");
    dispatcher
        .execute_candidate(
            candidate_id,
            dispatcher.candidate_snapshot(),
            ACTION_EXECUTE,
            "别的",
            &[],
            Some(first_candidate_id),
        )
        .await
        .expect("非首个候选项执行应成功");

    let snapshot = stats.snapshot();
    assert_eq!((snapshot.total, snapshot.success), (2, 1));
    assert_eq!(
        (snapshot.substring_matches, snapshot.substring_eligible),
        (1, 1)
    );
    assert_eq!(snapshot.top_launches.len(), 1);
    assert_eq!(
        (
            snapshot.top_launches[0].candidate.as_str(),
            snapshot.top_launches[0].count
        ),
        ("测试应用", 2)
    );
    assert_eq!(snapshot.top_non_first_launches.len(), 1);
    assert_eq!(
        (
            snapshot.top_non_first_launches[0].candidate.as_str(),
            snapshot.top_non_first_launches[0].count
        ),
        ("测试应用", 1)
    );
    let content =
        std::fs::read_to_string(dir.path().join("search_accuracy.jsonl")).expect("统计文件");
    let records: Vec<serde_json::Value> = content
        .lines()
        .map(|line| serde_json::from_str(line).expect("统计行 JSON"))
        .collect();
    assert_eq!(records.len(), 2);
    assert!(records[0].get("firstCandidate").is_none());
    assert_eq!(records[0]["keywordMatch"]["kind"], "substring");
    assert_eq!(records[0]["keywordMatch"]["keyword"], "测试应用");
    assert_eq!(records[0]["keywordMatch"]["exact"], false);
    assert_eq!(records[1]["firstCandidate"], "首位应用");
    assert_eq!(records[1]["keywordMatch"]["kind"], "noSubstring");
    assert_eq!(*emitted.lock(), vec![(1, 1), (2, 1)]);
}

/// 开关开启：默认动作被改写成唤醒动作。
#[tokio::test]
async fn wake_existing_first_rewrites_default_action() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    let executed = Arc::new(Mutex::new(Vec::new()));
    dispatcher.register_executor(Arc::new(RecordingExecutor::new(executed.clone(), false)));
    let candidate_id = seed_app_candidate(&dispatcher);
    set_wake_setting(&dispatcher, true, true).await;

    dispatcher
        .execute_candidate(
            candidate_id,
            dispatcher.candidate_snapshot(),
            ACTION_EXECUTE,
            "",
            &[],
            None,
        )
        .await
        .expect("开关开启时确认应成功");

    assert_eq!(*executed.lock(), vec![ACTION_ACTIVATE_WINDOW.to_string()]);
}

/// 开关关闭：默认动作保持不变。
#[tokio::test]
async fn wake_existing_first_disabled_keeps_default_action() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    let executed = Arc::new(Mutex::new(Vec::new()));
    dispatcher.register_executor(Arc::new(RecordingExecutor::new(executed.clone(), false)));
    let candidate_id = seed_app_candidate(&dispatcher);
    set_wake_setting(&dispatcher, false, true).await;

    dispatcher
        .execute_candidate(
            candidate_id,
            dispatcher.candidate_snapshot(),
            ACTION_EXECUTE,
            "",
            &[],
            None,
        )
        .await
        .expect("开关关闭时确认应成功");

    assert_eq!(*executed.lock(), vec![ACTION_EXECUTE.to_string()]);
}

/// 显式选择非默认动作（Ctrl+Enter 管理员启动）不被改写。
#[tokio::test]
async fn wake_existing_first_does_not_rewrite_non_default_action() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    let executed = Arc::new(Mutex::new(Vec::new()));
    dispatcher.register_executor(Arc::new(RecordingExecutor::new(executed.clone(), false)));
    let candidate_id = seed_app_candidate(&dispatcher);
    set_wake_setting(&dispatcher, true, true).await;

    dispatcher
        .execute_candidate(
            candidate_id,
            dispatcher.candidate_snapshot(),
            "execute_admin",
            "",
            &[],
            None,
        )
        .await
        .expect("非默认动作确认应成功");

    assert_eq!(*executed.lock(), vec!["execute_admin".to_string()]);
}

/// 唤醒失败且回退关闭：只尝试唤醒，不执行回退动作（与 Shift+Enter 一致）。
#[tokio::test]
async fn wake_failure_without_fallback_does_not_launch() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    let executed = Arc::new(Mutex::new(Vec::new()));
    dispatcher.register_executor(Arc::new(RecordingExecutor::new(executed.clone(), true)));
    let candidate_id = seed_app_candidate(&dispatcher);
    set_wake_setting(&dispatcher, true, false).await;

    dispatcher
        .execute_candidate(
            candidate_id,
            dispatcher.candidate_snapshot(),
            ACTION_EXECUTE,
            "",
            &[],
            None,
        )
        .await
        .expect("回退关闭时确认仍应成功");

    assert_eq!(*executed.lock(), vec![ACTION_ACTIVATE_WINDOW.to_string()]);
}

/// 唤醒失败且回退开启：按 launch_new_on_failure 执行默认动作。
#[tokio::test]
async fn wake_failure_with_fallback_launches_default_action() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    let executed = Arc::new(Mutex::new(Vec::new()));
    dispatcher.register_executor(Arc::new(RecordingExecutor::new(executed.clone(), true)));
    let candidate_id = seed_app_candidate(&dispatcher);
    set_wake_setting(&dispatcher, true, true).await;

    dispatcher
        .execute_candidate(
            candidate_id,
            dispatcher.candidate_snapshot(),
            ACTION_EXECUTE,
            "",
            &[],
            None,
        )
        .await
        .expect("回退开启时确认应成功");

    assert_eq!(
        *executed.lock(),
        vec![
            ACTION_ACTIVATE_WINDOW.to_string(),
            ACTION_EXECUTE.to_string()
        ]
    );
}

/// 触发词 + 空格分隔内容的插件查询（路由命中 "=" 桩插件）。
fn plugin_query() -> Query {
    Query {
        id: "trace".to_string(),
        raw_query: "= 1+1".to_string(),
        search_term: "= 1+1".to_string(),
        confirm: false,
    }
}

/// 空查询（清空输入 / 退出面板路径发出的查询）。
fn empty_query() -> Query {
    Query {
        id: "trace".to_string(),
        raw_query: String::new(),
        search_term: String::new(),
        confirm: false,
    }
}

/// 捕获会话事件的 emitter 与事件容器（测试共用）。
fn capture_session_events(dispatcher: &SessionDispatcher) -> Arc<Mutex<Vec<SessionStateEvent>>> {
    let events = Arc::new(Mutex::new(Vec::new()));
    let capture = events.clone();
    dispatcher.set_session_emitter(Arc::new(move |event| capture.lock().push(event)));
    events
}

/// 事件形态词（宿主/插件两种形态统一到 snake_case 词表）。
fn event_view_str(event: &SessionStateEvent) -> &'static str {
    match event {
        SessionStateEvent::Host { view, .. } => view.as_str(),
        SessionStateEvent::Plugin { identity, .. } => identity.view.as_str(),
    }
}

/// 事件的插件归属 id（宿主事件为 None）。
fn event_plugin_id(event: &SessionStateEvent) -> Option<&str> {
    match event {
        SessionStateEvent::Host { .. } => None,
        SessionStateEvent::Plugin { identity, .. } => Some(identity.plugin_id.as_str()),
    }
}

/// 事件的交互契约（宿主事件无此事实，为 None）。
fn event_interaction(event: &SessionStateEvent) -> Option<&PanelInteraction> {
    match event {
        SessionStateEvent::Host { .. } => None,
        SessionStateEvent::Plugin { interaction, .. } => Some(interaction),
    }
}

/// 事件携带的面板渲染载荷（宿主事件与关键词查询投递均为 None）。
fn event_panel_content(event: &SessionStateEvent) -> Option<&PluginPanelContent> {
    match event {
        SessionStateEvent::Host { .. } => None,
        SessionStateEvent::Plugin { panel_content, .. } => panel_content.as_deref(),
    }
}

/// 事件的关键词镜像触发词（宿主事件与非关键词模型为空）。
fn event_trigger_keywords(event: &SessionStateEvent) -> &[String] {
    match event {
        SessionStateEvent::Host { .. } => &[],
        SessionStateEvent::Plugin { identity, .. } => match &identity.input_match {
            Some(InputMatch::Keywords { trigger_keywords }) => trigger_keywords,
            _ => &[],
        },
    }
}

/// 活动会话的插件归属 id（宿主会话为 None）。
fn active_plugin_id(dispatcher: &SessionDispatcher) -> Option<String> {
    match dispatcher.current_session().owner {
        SessionOwner::Plugin(identity) => Some(identity.plugin_id),
        SessionOwner::Host(_) => None,
    }
}

/// 投递不变式：UI 查询每次命中同一插件都必须投递会话投影。
///
/// 前端渲染插件面板所需的归属/交互契约/触发词只随 session-state 下发，而前端可在
/// 不发任何 IPC 的情况下本地退出面板（后端无从观测）→ 后端不得按"投影未变"裁剪投递。
/// 回归：曾按投影变化裁剪，导致同面板重入丢失交互契约（Escape 等按键失效）。
#[tokio::test]
async fn ui_plugin_hit_delivers_session_on_every_hit() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    dispatcher.set_host_api(test_host_api());
    let events = capture_session_events(&dispatcher);
    let plugin = Arc::new(RecordingStubPlugin::new(
        "=",
        Arc::new(Mutex::new(Vec::new())),
    ));
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), true);

    dispatcher
        .route_query_ui("trace-1", &plugin_query())
        .await
        .expect("首次命中应成功");
    dispatcher
        .route_query_ui("trace-2", &plugin_query())
        .await
        .expect("再次命中应成功");

    let events = events.lock();
    assert_eq!(events.len(), 2, "每次命中都必须投递会话投影");
    for event in events.iter() {
        assert_eq!(
            event_plugin_id(event),
            Some("test.="),
            "投递须携带会话归属（面板动作回传 pluginId 依赖）"
        );
        let interaction = event_interaction(event).expect("投递须携带交互契约");
        assert!(
            interaction.bindings.iter().any(|b| b.key == "Escape"),
            "投递须携带按键声明（否则面板无法退出）"
        );
        assert!(
            event_trigger_keywords(event).contains(&"=".to_string()),
            "投递须携带触发词（前端退出判定镜像参数）"
        );
    }
    assert_eq!(
        event_generation(&events[0]),
        event_generation(&events[1]),
        "投影未变：重复投递不递增代际"
    );
}

/// 事件代际（两类会话共有字段）。
fn event_generation(event: &SessionStateEvent) -> u64 {
    match event {
        SessionStateEvent::Host { generation, .. } => *generation,
        SessionStateEvent::Plugin { generation, .. } => *generation,
    }
}

/// 变更通知语义：默认搜索查询只在投影变化时推送（载荷随 bridge_query 响应下发）。
/// 与插件命中路径的无条件投递构成有意的不对称，防止有人统一改成"每次必推"。
#[tokio::test]
async fn default_search_query_notifies_only_on_projection_change() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    dispatcher.set_search_pipeline(SearchPipeline::without_engine(Vec::new(), 10));
    let events = capture_session_events(&dispatcher);

    let query = Query {
        id: "trace".to_string(),
        raw_query: "hello".to_string(),
        search_term: "hello".to_string(),
        confirm: false,
    };
    for trace in ["trace-1", "trace-2"] {
        dispatcher
            .route_query_ui(trace, &query)
            .await
            .expect("默认搜索应成功");
    }

    assert_eq!(events.lock().len(), 1, "投影未变的搜索查询不重复推送");
}

/// 只读入口（面板/CLI）命中插件不写投影、不投递（结构上无会话副作用）。
#[tokio::test]
async fn readonly_query_entries_do_not_deliver_session() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    dispatcher.set_host_api(test_host_api());
    let events = capture_session_events(&dispatcher);
    let plugin = Arc::new(RecordingStubPlugin::new(
        "=",
        Arc::new(Mutex::new(Vec::new())),
    ));
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), true);
    // CLI 入口会等待首次候选采集完成；先跑一轮，避免测试等满 60s 上限。
    dispatcher.refresh_candidates().await;

    dispatcher
        .route_query_panel("trace-1", &plugin_query(), "test.=")
        .await
        .expect("面板直调应成功");
    dispatcher
        .route_query_cli("trace-2", &plugin_query())
        .await
        .expect("CLI 查询应成功");

    assert!(events.lock().is_empty(), "只读入口不得投递会话事件");
    assert_eq!(
        dispatcher.current_view_str(),
        "none",
        "只读入口不得改写会话投影"
    );
}

/// 空查询 + 关闭常驻结果框 → 结束会话（后端裁决，前端无需显式声明会话结束）。
#[tokio::test]
async fn empty_ui_query_ends_session_when_home_disabled() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    dispatcher.set_host_api(test_host_api());
    set_home_setting(&dispatcher, false).await;
    let events = capture_session_events(&dispatcher);
    let plugin = Arc::new(RecordingStubPlugin::new(
        "=",
        Arc::new(Mutex::new(Vec::new())),
    ));
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), true);

    dispatcher
        .route_query_ui("trace-1", &plugin_query())
        .await
        .expect("插件命中应成功");
    assert_eq!(
        dispatcher.current_view_str(),
        "plugin_panel",
        "前置：已进入插件会话"
    );

    let routed = dispatcher
        .route_query_ui("trace-2", &empty_query())
        .await
        .expect("空查询应成功");

    assert!(
        matches!(routed.response, QueryResponse::Empty),
        "空查询应返回空响应"
    );
    assert_eq!(active_plugin_id(&dispatcher), None, "空查询应结束插件会话");
    assert_eq!(
        dispatcher.current_view_str(),
        "none",
        "空查询应复位会话投影"
    );
    assert_eq!(
        events
            .lock()
            .last()
            .map(event_view_str)
            .expect("应推送会话结束投影"),
        "none",
        "会话结束经 session-state 投递（前端据此复位本地状态）"
    );
}

/// 空查询 + 开启常驻结果框 → 走主页搜索（投影为搜索形态，不结束会话）。
#[tokio::test]
async fn empty_ui_query_loads_home_when_enabled() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    dispatcher.set_host_api(test_host_api());
    dispatcher.set_search_pipeline(SearchPipeline::without_engine(Vec::new(), 10));
    set_home_setting(&dispatcher, true).await;
    let plugin = Arc::new(RecordingStubPlugin::new(
        "=",
        Arc::new(Mutex::new(Vec::new())),
    ));
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), true);

    dispatcher
        .route_query_ui("trace-1", &plugin_query())
        .await
        .expect("插件命中应成功");

    dispatcher
        .route_query_ui("trace-2", &empty_query())
        .await
        .expect("空查询应成功");

    assert_eq!(
        dispatcher.current_view_str(),
        "search",
        "常驻结果框开启时空查询进入搜索形态（主页）"
    );
    assert_eq!(active_plugin_id(&dispatcher), None);
}

/// 空查询认领：已启用的行内认领插件接管渲染（会话归属为该插件，传统主页不再生效）。
#[tokio::test]
async fn empty_ui_query_routes_to_claiming_plugin() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    set_home_setting(&dispatcher, true).await;
    let plugin = Arc::new(TriggerStubPlugin::with_empty_claim_panel("test.empty"));
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), true);

    let routed = dispatcher
        .route_query_ui("trace-1", &empty_query())
        .await
        .expect("空查询应成功");

    match &routed.response {
        QueryResponse::CustomPanel {
            panel_type,
            keep_search_bar,
            ..
        } => {
            assert_eq!(panel_type, "test-empty");
            assert!(keep_search_bar, "认领面板须保留搜索栏（行内形态）");
        }
        other => panic!("空查询应由认领插件接管，实际: {:?}", other),
    }
    assert_eq!(
        active_plugin_id(&dispatcher),
        Some("test.empty".to_string()),
        "认领插件应建立插件会话"
    );
    assert_eq!(dispatcher.current_view_str(), "plugin_panel");
}

/// 认领插件交回（返回 Empty，如固定面板无配置时）→ 回落传统语义（此处主页关闭则结束会话）。
#[tokio::test]
async fn empty_claim_empty_falls_back_when_home_disabled() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    set_home_setting(&dispatcher, false).await;
    let plugin = Arc::new(TriggerStubPlugin::with_empty_claim_empty("test.empty"));
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), true);

    let routed = dispatcher
        .route_query_ui("trace-1", &empty_query())
        .await
        .expect("空查询应成功");

    assert!(
        matches!(routed.response, QueryResponse::Empty),
        "交回后应返回空响应"
    );
    assert_eq!(active_plugin_id(&dispatcher), None, "交回后应结束会话");
    assert_eq!(dispatcher.current_view_str(), "none");
}

/// 认领插件交回 + 主页开启 → 回落主页搜索（未配置时行为与过去一致）。
#[tokio::test]
async fn empty_claim_empty_falls_back_to_home_when_enabled() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    dispatcher.set_search_pipeline(SearchPipeline::without_engine(Vec::new(), 10));
    set_home_setting(&dispatcher, true).await;
    let plugin = Arc::new(TriggerStubPlugin::with_empty_claim_empty("test.empty"));
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), true);

    dispatcher
        .route_query_ui("trace-1", &empty_query())
        .await
        .expect("空查询应成功");

    assert_eq!(
        dispatcher.current_view_str(),
        "search",
        "交回后应回落主页搜索"
    );
    assert_eq!(active_plugin_id(&dispatcher), None);
}

/// 非空输入不受空查询认领影响（认领插件的 match_query 默认不劫持，照常走触发词/默认搜索）。
#[tokio::test]
async fn nonempty_query_ignores_empty_claim() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    set_home_setting(&dispatcher, false).await;
    let plugin = Arc::new(TriggerStubPlugin::with_empty_claim_panel("test.empty"));
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), true);

    let query = Query {
        id: "trace".to_string(),
        raw_query: "hello".to_string(),
        search_term: "hello".to_string(),
        confirm: false,
    };
    dispatcher
        .route_query_ui("trace-1", &query)
        .await
        .expect("非空查询应成功");

    assert_eq!(active_plugin_id(&dispatcher), None);
}

/// 面板形态插件的认领声明被忽略（仅 Inline 参与空查询路由，与触发词路由同口径）。
#[tokio::test]
async fn panel_mode_claim_is_ignored() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    set_home_setting(&dispatcher, false).await;
    let mut plugin = TriggerStubPlugin::with_empty_claim_panel("test.empty");
    plugin.metadata.mode = PluginMode::Panel;
    let plugin = Arc::new(plugin);
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), true);

    let routed = dispatcher
        .route_query_ui("trace-1", &empty_query())
        .await
        .expect("空查询应成功");

    assert!(
        matches!(routed.response, QueryResponse::Empty),
        "面板形态不得认领空查询"
    );
}

/// 禁用的认领插件不参与路由（回落传统语义）。
#[tokio::test]
async fn disabled_claim_is_ignored() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    set_home_setting(&dispatcher, false).await;
    let plugin = Arc::new(TriggerStubPlugin::with_empty_claim_panel("test.empty"));
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), false);

    let routed = dispatcher
        .route_query_ui("trace-1", &empty_query())
        .await
        .expect("空查询应成功");

    assert!(
        matches!(routed.response, QueryResponse::Empty),
        "禁用插件不得认领空查询"
    );
}

/// 多插件认领时按 (priority, plugin_id) 裁决（与触发词路由同一确定性规则）。
#[tokio::test]
async fn empty_claim_priority_wins() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    set_home_setting(&dispatcher, false).await;
    let mut low = TriggerStubPlugin::with_empty_claim_panel("test.b");
    low.metadata.priority = 20;
    let mut high = TriggerStubPlugin::with_empty_claim_panel("test.a");
    high.metadata.priority = 5;
    let low = Arc::new(low);
    let high = Arc::new(high);
    dispatcher.register_plugin(low.clone(), low.metadata_arc(), true);
    dispatcher.register_plugin(high.clone(), high.metadata_arc(), true);

    dispatcher
        .route_query_ui("trace-1", &empty_query())
        .await
        .expect("空查询应成功");

    assert_eq!(active_plugin_id(&dispatcher), Some("test.a".to_string()));
}

/// 宿主固定面板：有固定项时空查询渲染面板（会话归属为保留字，不进注册表）。
#[tokio::test]
async fn pinned_panels_render_on_empty_query() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    set_home_setting(&dispatcher, false).await;
    set_pinned_items(
        &dispatcher,
        "render",
        serde_json::json!([pinned_item("记事本", "App", "notepad.exe")]),
    )
    .await;

    let routed = dispatcher
        .route_query_ui("trace-1", &empty_query())
        .await
        .expect("空查询应成功");

    match &routed.response {
        QueryResponse::CustomPanel {
            panel_type,
            keep_search_bar,
            ..
        } => {
            assert_eq!(panel_type, "pinned");
            assert!(keep_search_bar, "固定面板须保留搜索栏（行内形态）");
        }
        other => panic!("空查询应渲染固定面板，实际: {:?}", other),
    }
    assert_eq!(
        active_plugin_id(&dispatcher),
        Some(pinned_panel::PINNED_PANEL_OWNER.to_string())
    );
    assert_eq!(dispatcher.current_view_str(), "plugin_panel");
}

/// 有固定项时优先于插件认领（用户编排高于扩展认领）。
#[tokio::test]
async fn pinned_panels_take_precedence_over_claim() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    set_home_setting(&dispatcher, false).await;
    set_pinned_items(
        &dispatcher,
        "precedence",
        serde_json::json!([pinned_item("记事本", "App", "notepad.exe")]),
    )
    .await;
    let plugin = Arc::new(TriggerStubPlugin::with_empty_claim_panel("test.empty"));
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), true);

    dispatcher
        .route_query_ui("trace-1", &empty_query())
        .await
        .expect("空查询应成功");

    assert_eq!(
        active_plugin_id(&dispatcher),
        Some(pinned_panel::PINNED_PANEL_OWNER.to_string())
    );
}

/// 固定项全部被过滤（非法/含参）时回落认领插件。
#[tokio::test]
async fn pinned_panels_all_filtered_falls_back_to_claim() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    set_home_setting(&dispatcher, false).await;
    set_pinned_items(
        &dispatcher,
        "filtered",
        serde_json::json!([
            pinned_item("", "App", "notepad.exe"),
            { "name": "x", "target_type": "Nope", "target": "y", "icon": "" },
        ]),
    )
    .await;
    let plugin = Arc::new(TriggerStubPlugin::with_empty_claim_panel("test.empty"));
    dispatcher.register_plugin(plugin.clone(), plugin.metadata_arc(), true);

    dispatcher
        .route_query_ui("trace-1", &empty_query())
        .await
        .expect("空查询应成功");

    assert_eq!(
        active_plugin_id(&dispatcher),
        Some("test.empty".to_string())
    );
}

/// 右键固定：写入配置并去重（同目标返回既有下标，不重复追加）。
#[tokio::test]
async fn pin_candidate_adds_and_dedups() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    dispatcher.set_host_api(test_host_api());
    // PinnedConfigStub 的读写直通内存：落盘断言读 pinned_panels（同一进程内内存态）。
    set_pinned_items(&dispatcher, "pin-add", serde_json::json!([])).await;
    let candidate_id = seed_app_candidate(&dispatcher);

    let first = dispatcher
        .pin_candidate(candidate_id, 0, ACTION_EXECUTE)
        .await
        .expect("固定应成功");
    assert_eq!(first, 0);
    let second = dispatcher
        .pin_candidate(candidate_id, 0, ACTION_EXECUTE)
        .await
        .expect("重复固定应成功");
    assert_eq!(second, 0, "同目标去重返回既有下标");
    let items = dispatcher.pinned_panels();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].name, "测试应用");
    assert_eq!(items[0].target_type, "App");
    assert_eq!(items[0].target, "test.app");
    assert_eq!(items[0].action_id, ACTION_EXECUTE);
}

/// 固定项执行：唤醒关闭时走默认动作（记录实际执行序列，非仅 is_ok）。
#[tokio::test]
async fn execute_pinned_runs_default_action_when_wake_disabled() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    let executed = Arc::new(Mutex::new(Vec::new()));
    dispatcher.register_executor(Arc::new(RecordingExecutor::new(executed.clone(), false)));
    set_pinned_and_wake(
        &dispatcher,
        "exec-off",
        serde_json::json!([{
            "name": "测试应用",
            "target_type": "App",
            "target": "test.app",
            "icon": ""
        }]),
        false,
        true,
    )
    .await;

    dispatcher
        .execute_pinned(0, "测试应用", "test.app")
        .await
        .expect("固定项执行应成功");
    assert_eq!(
        *executed.lock(),
        vec![ACTION_EXECUTE.to_string()],
        "唤醒关闭时执行固定时捕获的默认动作"
    );
}

/// 固定项执行：唤醒开启时默认动作改走唤醒动作（与候选确认同路径）。
#[tokio::test]
async fn execute_pinned_rewrites_to_wake_action_when_enabled() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    let executed = Arc::new(Mutex::new(Vec::new()));
    dispatcher.register_executor(Arc::new(RecordingExecutor::new(executed.clone(), false)));
    set_pinned_and_wake(
        &dispatcher,
        "exec-on",
        serde_json::json!([{
            "name": "测试应用",
            "target_type": "App",
            "target": "test.app",
            "icon": ""
        }]),
        true,
        true,
    )
    .await;

    dispatcher
        .execute_pinned(0, "测试应用", "test.app")
        .await
        .expect("固定项执行应成功");
    assert_eq!(
        *executed.lock(),
        vec![ACTION_ACTIVATE_WINDOW.to_string()],
        "唤醒开启时默认动作改走显式唤醒动作"
    );
}

/// 固定项执行：下标越界与快照不一致均拒绝（防点 A 启动 B）。
#[tokio::test]
async fn execute_pinned_rejects_stale_payload() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    set_pinned_items(
        &dispatcher,
        "stale",
        serde_json::json!([pinned_item("记事本", "App", "notepad.exe")]),
    )
    .await;

    assert!(
        dispatcher
            .execute_pinned(9, "记事本", "notepad.exe")
            .await
            .is_err(),
        "越界下标应拒绝"
    );
    assert!(
        dispatcher
            .execute_pinned(0, "记事本", "other.exe")
            .await
            .is_err(),
        "目标快照不一致应拒绝"
    );
}

/// 取消固定：按下标移除并落盘，越界拒绝。
#[tokio::test]
async fn unpin_pinned_removes_entry() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    set_pinned_items(
        &dispatcher,
        "unpin",
        serde_json::json!([
            pinned_item("甲", "App", "a.exe"),
            pinned_item("乙", "App", "b.exe"),
        ]),
    )
    .await;

    assert!(dispatcher.unpin_pinned(9).await.is_err(), "越界下标应拒绝");
    let count = dispatcher.unpin_pinned(0).await.expect("取消固定应成功");
    assert_eq!(count, 1);
    let items = dispatcher.pinned_panels();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].name, "乙");
}

/// 固定项排序：from 移动到 to 并落盘，to 越界时夹取到末尾。
#[tokio::test]
async fn move_pinned_reorders_entries() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    set_pinned_items(
        &dispatcher,
        "move",
        serde_json::json!([
            pinned_item("甲", "App", "a.exe"),
            pinned_item("乙", "App", "b.exe"),
            pinned_item("丙", "App", "c.exe"),
        ]),
    )
    .await;

    assert!(dispatcher.move_pinned(9, 0).await.is_err(), "越界源应拒绝");
    dispatcher
        .move_pinned(0, 99)
        .await
        .expect("排序应成功（to 夹取到末尾）");
    let names: Vec<String> = dispatcher
        .pinned_panels()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, vec!["乙", "丙", "甲"]);
    dispatcher.move_pinned(2, 0).await.expect("排序应成功");
    let names: Vec<String> = dispatcher
        .pinned_panels()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, vec!["甲", "乙", "丙"]);
}

/// 固定面板会话内 bridge_confirm 被显式拒绝（执行走专用固定面板命令）。
#[tokio::test]
async fn route_confirm_rejects_pinned_panel_owner() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    set_home_setting(&dispatcher, false).await;
    set_pinned_items(
        &dispatcher,
        "confirm-guard",
        serde_json::json!([pinned_item("记事本", "App", "notepad.exe")]),
    )
    .await;

    let routed = dispatcher
        .route_query_ui("trace-1", &empty_query())
        .await
        .expect("空查询应成功");
    let req = ConfirmRequest::Candidate {
        candidate_id: 0,
        candidate_generation: 0,
        action_id: ACTION_EXECUTE.to_string(),
        query_text: String::new(),
        user_args: Vec::new(),
        generation: routed.generation,
        first_candidate_id: None,
    };
    let err = dispatcher
        .route_confirm("trace-2", req)
        .await
        .expect_err("固定面板会话的确认必须拒绝");
    assert!(
        matches!(err, SessionDispatcherError::InvalidState(_)),
        "应为归属错误实际: {:?}",
        err
    );
}

/// 每轮采集都从上一次发布的世代继续递增，首次采集同时结束预热。
#[tokio::test]
async fn refresh_candidates_advances_generation_on_every_publish() {
    let dispatcher = Arc::new(SessionDispatcher::new(Arc::new(PluginRegistry::new())));
    let observed = Arc::new(Mutex::new(Vec::new()));
    let received = observed.clone();
    let weak = Arc::downgrade(&dispatcher);
    dispatcher.set_candidates_ready_emitter(Arc::new(move |generation| {
        assert_eq!(
            weak.upgrade().unwrap().get_candidates_generation(),
            generation
        );
        received.lock().push(generation);
    }));
    let before = dispatcher.get_candidates_generation();
    assert!(!dispatcher.candidates_ready(), "初始应为未就绪");

    dispatcher.refresh_candidates().await;

    assert_eq!(
        dispatcher.get_candidates_generation(),
        before + 1,
        "首个请求必须真正执行采集并写入缓存"
    );
    assert!(dispatcher.candidates_ready(), "采集完成后应就绪");

    dispatcher.refresh_candidates().await;
    assert_eq!(dispatcher.get_candidates_generation(), before + 2);
    assert_eq!(*observed.lock(), vec![before + 1, before + 2]);
}

/// 调试结果与候选详情来自同一次搜索，不受后续 ID 复用影响。
#[tokio::test]
async fn debug_search_keeps_candidates_used_for_scoring() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    dispatcher.set_search_pipeline(SearchPipeline::without_engine(Vec::new(), 10));
    seed_app_candidate(&dispatcher);
    let (snapshot, scored) = dispatcher.debug_search_snapshot("", true).await;
    let replaced = seed_candidate(&dispatcher, ExecutionTarget::App("other.app".into()));
    let id = scored[0].candidate_id;
    assert_eq!(id, replaced);
    assert_eq!(
        snapshot.get_candidate(id).unwrap().target.payload(),
        "test.app"
    );
}

/// 在求值和组装响应之间发布新缓存，旧列表必须仍携带原世代，回车不能执行新目标。
#[tokio::test]
async fn query_keeps_its_snapshot_generation_when_ids_are_reused() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    let executed = Arc::new(Mutex::new(Vec::new()));
    dispatcher.register_executor(Arc::new(RecordingExecutor::new(executed.clone(), false)));
    dispatcher.set_search_pipeline(SearchPipeline::without_engine(Vec::new(), 10));
    let candidate_id = seed_app_candidate(&dispatcher);
    let generation = dispatcher.get_candidates_generation();
    let evaluated = dispatcher
        .evaluate_query("query", &empty_query(), QueryChannel::Ui, None, None)
        .await
        .expect("默认搜索应成功");
    dispatcher.apply_session_projection(&evaluated);
    let new_id = seed_candidate(&dispatcher, ExecutionTarget::App("other.app".into()));
    assert_eq!(candidate_id, new_id);
    let routed = dispatcher.routed_from(evaluated);
    assert!(
        matches!(routed.response, QueryResponse::List { results } if results[0].id == candidate_id)
    );
    assert_eq!(routed.candidate_generation, generation);
    let confirm = |candidate_generation| ConfirmRequest::Candidate {
        candidate_id,
        candidate_generation,
        action_id: ACTION_EXECUTE.to_string(),
        query_text: String::new(),
        user_args: Vec::new(),
        generation: routed.generation,
        first_candidate_id: None,
    };
    dispatcher
        .route_confirm("stale", confirm(routed.candidate_generation))
        .await
        .expect_err("必须拒绝过期列表");
    assert!(executed.lock().is_empty());
    dispatcher
        .route_confirm("fresh", confirm(dispatcher.get_candidates_generation()))
        .await
        .expect("当前列表仍可正常执行");
    assert_eq!(executed.lock().len(), 1);
}

/// 旧列表中的 ID 已被需要参数的新目标复用，确认必须在切换面板前被拒绝。
#[tokio::test]
async fn stale_candidate_cannot_open_param_panel_or_change_settings() {
    let dispatcher = SessionDispatcher::new(Arc::new(PluginRegistry::new()));
    dispatcher.enter_host_session(HostView::Search);
    let candidate_id = seed_app_candidate(&dispatcher);
    let candidate_generation = dispatcher.get_candidates_generation();
    let request = ConfirmRequest::Candidate {
        candidate_id,
        candidate_generation,
        action_id: ACTION_EXECUTE.to_string(),
        query_text: String::new(),
        user_args: Vec::new(),
        generation: dispatcher.current_generation(),
        first_candidate_id: None,
    };
    let new_id = seed_candidate(&dispatcher, ExecutionTarget::Command("echo {}".into()));
    assert_eq!(candidate_id, new_id);
    dispatcher
        .route_confirm("stale", request)
        .await
        .expect_err("旧结果不得进入新目标的参数面板");
    assert_eq!(dispatcher.current_view_str(), "search");
    assert!(dispatcher
        .candidate_exclude_options(candidate_id, candidate_generation)
        .is_err());
    assert!(matches!(
        dispatcher
            .pin_candidate(candidate_id, candidate_generation, ACTION_EXECUTE)
            .await,
        Err(SessionDispatcherError::InvalidState(_))
    ));
}
