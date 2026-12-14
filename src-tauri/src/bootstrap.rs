//! 应用初始化序列。
//!
//! 从 lib.rs 提取的核心初始化函数，负责：
//! - `init_app_state` — 创建 HostApi、ConfigManager、PluginManager 并编排初始化顺序
//! - `init_plugin_system` — inventory 自动发现、管道构建、事件订阅

use crate::builtin_plugin::config::auto_refresh_config::AutoRefreshSettings;
use crate::builtin_plugin::config::general_config::GeneralSettings;
use crate::builtin_plugin::config::hotkey_config::{
    parse_hotkey_string, quick_launch_bindings, settings_to_hotkey_config, HotkeySettings,
};
use crate::builtin_plugin::config::window_behavior_config::{
    WindowBehaviorSettings, WINDOW_BEHAVIOR_CONFIG_ID,
};
use crate::core::parameter::DefaultParameterResolver;
use crate::core::timer::TokioTimerManager;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::{App, Emitter, Manager};
use tracing::{debug, info, warn};
use zerolaunch_platform_windows::{exe_dir, windows_platform_services};
use zerolaunch_plugin_api::host::PluginSdkConfig;
use zerolaunch_plugin_api::services::hotkey::types::{HotkeyEvent, HotkeyEventFilter};
use zerolaunch_plugin_api::services::storage::storage_service::StorageService;
use zerolaunch_plugin_api::PluginContext;

use crate::cli_server::server::apply_enabled as apply_cli_server_enabled;
use crate::core::app_command;
use crate::core::config::bias_settings::{bias_settings_to_rules, BiasSettings};
use crate::core::config::event::create_plugin_event_bus;
use crate::core::config::{ConfigEvent, ConfigManager};
use crate::core::i18n::I18nManager;
use crate::core::resource::AppResourceService;
use crate::core::search_accuracy::SearchAccuracyStats;
use crate::core::storage::HostStorage;
use crate::ensure_setting_window;
use crate::plugin_framework::inspector::Inspector;
use crate::plugin_framework::plugin_manager::PluginManager;
use crate::sdk::HostApi;
use crate::state::app_state::AppState;
use crate::tray::TrayManager;
use crate::updater::check_and_sync;
use crate::utils::trace_id::generate_trace_id;
use crate::utils::windows::is_foreground_fullscreen;
use crate::window::{
    prepare_window_position, save_window_position_if_drag, show_and_focus_settings_window,
};

/// 启动后延迟检查一次新版本。
///
/// 只刷新托盘菜单文案（有新版本时改为「发现新版本 vX.Y.Z」），不弹窗、
/// 不发通知、不打开浏览器；延迟 5 秒避开启动期的索引与窗口初始化。
fn spawn_startup_update_check(state: Arc<AppState>) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        check_and_sync(&state, false).await;
    });
}

/// 启动定时自动刷新任务。
///
/// 每分钟醒来一次，读取 auto-refresh-config 的间隔配置（分钟，0=禁用）；
/// 距上次刷新（SessionDispatcher.last_refresh，所有触发源共享的单一时间基准）
/// 达到间隔时触发 refresh_candidates —— 监控/手动/配置联动刷新后自动重置基准，
/// 天然避免短时间重复刷新，无需老版 RefreshScheduler 的调度线程与条件变量。
fn spawn_auto_refresh_task(state: Arc<AppState>) {
    tauri::async_runtime::spawn(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(60));
        loop {
            ticker.tick().await;
            // 读取定时刷新配置；组件缺失或解析失败按禁用处理
            let interval_mins = state
                .get_config_manager()
                .get_settings("auto-refresh-config")
                .and_then(|v| serde_json::from_value::<AutoRefreshSettings>(v).ok())
                .map(|s| s.auto_refresh_interval_mins)
                .unwrap_or(0.0);
            if interval_mins <= 0.0 {
                continue;
            }
            let dispatcher = state.get_session_dispatcher();
            // 启动预热未完成时跳过：预热结束会写入 last_refresh 基准；
            // 此刻发起的请求只会并入预热那一轮，或在其后再补扫一轮，纯属浪费。
            if !dispatcher.candidates_ready() {
                continue;
            }
            let interval = std::time::Duration::from_secs_f64(interval_mins * 60.0);
            if dispatcher.last_refresh_elapsed() >= interval {
                dispatcher.refresh_candidates().await;
                info!(
                    "定时刷新完成，共 {} 个候选项",
                    dispatcher.get_cached_candidates_count()
                );
            }
        }
    });
}

/// 初始化应用状态（HostApi、ConfigManager、PluginManager）。
///
/// 调用方（lib.rs 的 `run()`）将 `init_app_state` 置于 `setup` 闭包的
/// `tauri::async_runtime::block_on` 中执行。
pub(crate) async fn init_app_state(
    app: &mut App,
    path_resolver: Arc<zerolaunch_platform_windows::WindowsPathResolver>,
    app_data_dir: String,
    icon_cache_dir: String,
    config_dir: String,
) {
    debug!("开始初始化应用状态");

    let state: Arc<AppState> = app.state::<Arc<AppState>>().inner().clone();

    // 宿主文件服务：配置 / 数据 / 缓存三类根目录的唯一来源；功能模块只经它读写文件。
    let host_storage = Arc::new(HostStorage::new(
        PathBuf::from(&config_dir),
        PathBuf::from(&app_data_dir),
        PathBuf::from(&app_data_dir).join("cache"),
    ));
    state.set_host_storage(host_storage.clone());

    // 搜索准确率统计：独立文件，与用户配置、组件运行态分离；载入失败按空统计启动。
    let search_accuracy = Arc::new(SearchAccuracyStats::load(host_storage.clone()));
    state.set_search_accuracy(search_accuracy.clone());
    state
        .get_session_dispatcher()
        .set_search_accuracy(search_accuracy);

    state.set_main_handle(Arc::new(app.app_handle().clone()));
    debug!("应用句柄设置完成");

    // 每次记录准确率后向设置窗口广播最新快照：统计页据此实时刷新。
    let app_handle_for_stats = state.get_main_handle();
    state
        .get_session_dispatcher()
        .set_search_accuracy_emitter(Arc::new(move |snapshot| {
            let _ =
                app_handle_for_stats.emit_to("setting_window", "search-accuracy-updated", snapshot);
        }));

    // 初始化应用资源服务（图标等内置资源）
    // 资源目录与 exe 同级：便携包（exe + icons/ + locales/ 同层）与安装包皆如此。
    // 不用 tauri 的 resource_dir()——它在库加载期缓存一次 current_exe().canonicalize()，
    // 该次规范化失败即会永久返回 UnknownPath（部分卷不支持规范化查询，见 #92）。
    let resource_dir = exe_dir().expect("无法获取资源目录");
    let icons_dir = resource_dir.join("icons");
    let app_resource = AppResourceService::new(icons_dir.to_string_lossy().to_string());

    info!("=== Phase 1: SDK 初始化 - 创建 HostApi ===");

    let default_storage: Arc<dyn StorageService> = host_storage.clone();

    let default_app_icon_path = app_resource
        .get_icon_path("tips")
        .unwrap_or_else(|| ".".to_string());
    let default_web_icon_path = app_resource
        .get_icon_path("web_pages")
        .unwrap_or_else(|| ".".to_string());

    let app_handle = state.get_main_handle();
    let app_handle_for_notify = app_handle.clone();
    let app_handle_for_hide = app_handle.clone();
    let app_handle_for_show = app_handle.clone();
    let app_handle_for_is_visible = app_handle.clone();
    let app_handle_for_set_pos = app_handle.clone();
    let app_handle_for_third_party_plugins = app_handle.clone();

    // ModelManager 由 AppState 持有，HostApi 与 core handle 共享同一实例。
    let model_manager = state.get_model_manager();

    // 平台端口：Windows 平台实现的统一工厂（组装权在 platform-windows）。
    let platform = windows_platform_services(
        app_handle,
        path_resolver,
        default_app_icon_path,
        default_web_icon_path,
    );

    let host_api = Arc::new(
        HostApi::builder(icon_cache_dir)
            .platform(platform)
            .parameter_resolver(Arc::new(DefaultParameterResolver::new()))
            .timer_manager(Arc::new(TokioTimerManager::new()))
            .storage_service(default_storage)
            .app_icon_paths(app_resource.into_paths())
            .model_service(model_manager.clone())
            .set_window_position_callback(move |x, y| {
                if let Some(window) = app_handle_for_set_pos.get_webview_window("main") {
                    let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
                }
            })
            .notify_callback(move |title: String, message: String| {
                crate::utils::notification::notify(&app_handle_for_notify, &title, &message);
            })
            .hide_window_callback(
                move || match app_handle_for_hide.get_webview_window("main") {
                    Some(window) => {
                        if let Err(e) = window.hide() {
                            warn!("隐藏搜索栏失败: {e}");
                        }
                        let _ = window.emit("handle_focus_lost", ());
                    }
                    None => warn!("主窗口不存在，无法隐藏搜索栏"),
                },
            )
            .show_window_callback(
                move || match app_handle_for_show.get_webview_window("main") {
                    Some(window) => {
                        // 热键「没反应」最常见的原因是窗口缺失 / show/focus 被系统拒绝，
                        // 这里不能再静默吞掉错误。
                        if let Err(e) = window.show() {
                            warn!("显示搜索栏失败: {e}");
                        }
                        if let Err(e) = window.set_focus() {
                            warn!("聚焦搜索栏失败: {e}");
                        }
                        let _ = window.emit("show_window", ());
                    }
                    None => warn!("主窗口不存在，无法显示搜索栏"),
                },
            )
            .is_window_visible_callback(move || {
                app_handle_for_is_visible
                    .get_webview_window("main")
                    .map(|w| w.is_visible().unwrap_or(false))
                    .unwrap_or(false)
            })
            .build()
            .expect("Failed to build HostApi"),
    );
    state.set_host_api(host_api.clone());
    info!("HostApi 初始化完成");

    // 预载图标文件缓存到内存（L1），消除冷启动后首次查询的磁盘读；
    // 后台执行不阻塞后续初始化，查询路径 L1 未命中时仍回退按需读 L2。
    let host_api_for_preload = host_api.clone();
    tauri::async_runtime::spawn(async move {
        host_api_for_preload.preload_icon_cache().await;
    });

    // 将核心程序对于平台的操作也视为是一个插件，共用同一套pluginhandle
    let core_handle = host_api.register("core", Default::default());
    state.set_core_handle(core_handle.clone());
    info!("Core PluginHandle 注册完成");

    // embedding 缓存经宿主文件服务落在 <app_data>/cache/model-embedding/，
    // 与插件缓存（plugin-cache）分离，按宿主可丢弃缓存管理。
    let embedding_cache = Arc::new(crate::core::model::EmbeddingCache::new(
        host_storage.clone(),
    ));
    model_manager.set_cache(embedding_cache);

    // 注册安装监控刷新回调：开始菜单变化（平台层去抖合并后）自动刷新候选项缓存。
    // 必须在 init_plugin_system 加载持久化配置（可能触发监控启动）之前注册，
    // 否则监控启动后的事件窗口期内回调缺失，事件到达无人处理。
    let state_for_install_callback = state.clone();
    core_handle.register_installation_callback(
        "host:refresh_candidates",
        Arc::new(move |event| {
            let state = state_for_install_callback.clone();
            tauri::async_runtime::spawn(async move {
                let dispatcher = state.get_session_dispatcher();
                dispatcher.refresh_candidates().await;
                info!(
                    "安装监控事件（{:?}，{} 个路径）触发自动刷新，共 {} 个候选项",
                    event.kind,
                    event.changed_paths.len(),
                    dispatcher.get_cached_candidates_count()
                );
            });
        }),
    );
    info!("安装监控刷新回调已注册");

    state.set_inspector(Arc::new(Inspector::new(200)));
    info!("Plugin Inspector 已创建 (容量: 200，录制默认关闭)");

    // 创建 AppCommand 通道并初始化全局发送端。
    // 命令通道是应用基础设施（有且仅有一个消费者），使用全局 OnceLock 而非依赖注入——
    // 避免将通道穿过 PluginManager、InventoryContext 等不消费它的中间结构体。
    // 详见 core/app_command.rs 顶部注释。
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::channel::<app_command::AppCommand>(32);
    app_command::init_command_channel(cmd_tx);

    // 后端翻译服务：读取打包进资源的语言包（vite 构建时从 src-ui/i18n/locales 复制）。
    let i18n_manager = I18nManager::load(resource_dir.join("locales"));
    state.set_i18n_manager(i18n_manager.clone());
    info!("I18nManager 初始化完成");

    let tray_manager = Arc::new(TrayManager::new(host_api.clone(), i18n_manager));
    state.set_tray_manager(tray_manager);
    info!("TrayManager 创建完成");

    info!("=== Phase 2: Core 初始化 - 创建 ConfigManager ===");

    let config_manager = Arc::new(ConfigManager::new(PathBuf::from(&config_dir)));
    info!("ConfigManager 初始化完成");

    info!("=== Phase 3: PluginManager 初始化 ===");

    // 创建 PluginRuntimeEvent 通道（PM → CM 解耦管道）。
    // 接收端在 init_plugin_system 中通过 subscribe() 创建，与 ConfigEvent 模式一致。
    let (plugin_event_tx, _plugin_event_rx) = create_plugin_event_bus(256);

    // 创建 PluginManager（通过 PluginRuntimeEvent 广播通道与 CM 通信，不再直接依赖 CM）
    let plugin_manager = Arc::new(PluginManager::new());
    plugin_manager.set_plugin_event_tx(plugin_event_tx);
    plugin_manager.set_host_api(host_api.clone());
    plugin_manager.set_i18n_manager(state.get_i18n_manager());
    state.set_plugin_manager(plugin_manager.clone());

    // 将 config_manager 保存到 AppState（必须在 PluginManager 之后，因为 clone 语义）
    state.set_config_manager(config_manager);
    // 初始化内置 + 第三方插件（返回内置组件 id 集合，供 init_host_manager 注入冲突预检）
    let builtin_component_ids = init_plugin_system(&state, Path::new(&app_data_dir)).await;
    info!("Phase 3 完成: 插件系统初始化就绪");

    info!("=== Phase 4: 第三方插件加载 ===");

    plugin_manager.init_host_manager(Path::new(&app_data_dir), builtin_component_ids);
    let is_third_party_enabled = {
        let cm = state.get_config_manager();
        move |plugin_id: &str| cm.is_enabled(plugin_id)
    };
    plugin_manager
        .load_all_third_party(app_handle_for_third_party_plugins, is_third_party_enabled)
        .await;

    // 候选项采集移出启动串行链：窗口/托盘在 init_app_state 返回后立即创建，
    // 采集在后台完成（冷启动首次扫描可能数秒）。前端收到 candidates-ready 后
    // 重放当前输入，因此预热期间的查询不阻塞、也不阻塞热键唤醒。
    let dispatcher_for_warmup = state.get_session_dispatcher().clone();
    let app_handle_for_warmup = state.get_main_handle();
    tauri::async_runtime::spawn(async move {
        dispatcher_for_warmup.refresh_candidates().await;
        let count = dispatcher_for_warmup.get_cached_candidates_count();
        info!("候选项预热完成，共 {} 个", count);
        let _ = app_handle_for_warmup.emit("candidates-ready", ());
    });
    info!("Phase 4 完成: 第三方插件加载完成，候选项采集已转入后台");

    // Start CLI HTTP server（通用设置「本机 CLI 服务」控制启停）
    info!("=== Phase 5: 启动 CLI HTTP 服务器... ===");
    let cli_enabled = cli_server_enabled(&state.get_config_manager());
    if let Err(e) =
        apply_cli_server_enabled(state.clone(), Path::new(&app_data_dir), cli_enabled).await
    {
        warn!("CLI HTTP 服务器启动失败: {}", e);
    } else if !cli_enabled {
        info!("通用设置未启用本机 CLI 服务，跳过启动");
    }

    // 启动 AppCommand 消费者 task
    info!("=== Phase 6: 启动 AppCommand 消费者 ===");
    spawn_app_command_consumer(cmd_rx, state.clone());
    info!("Phase 6 完成: AppCommand 消费者已启动");

    // 启动全屏自动游戏模式检测（开关由窗口行为设置控制，默认关闭）
    spawn_fullscreen_game_mode_watcher(state.clone());
    info!("全屏自动游戏模式检测任务已启动");

    // 启动定时自动刷新任务（兜底：安装监控关闭或漏掉的变化时，索引仍会定期更新）
    spawn_auto_refresh_task(state.clone());
    info!("定时自动刷新任务已启动");

    // 启动后延迟检查一次新版本：只刷新托盘文案，不弹窗、不打开浏览器
    spawn_startup_update_check(state.clone());
    info!("启动更新自检任务已启动");

    info!(
        "应用状态初始化完成 (HostApi, ConfigManager, {} 个已注册组件)",
        state.get_config_manager().get_all_components().len()
    );
}

/// 将 general-config 的持久化语言同步到 I18nManager 并重建托盘菜单。
/// 调用点：持久化配置加载完成后、general-config 语言变更事件处理时。
fn sync_backend_language(state: &Arc<AppState>, config_manager: &ConfigManager) {
    let i18n = state.get_i18n_manager();
    let lang = config_manager.get_settings("general-config").and_then(|v| {
        v.get("language")
            .and_then(|x| x.as_str().map(str::to_string))
    });
    // 语言未变化时不重建托盘菜单：general-config 的任意设置变更
    // （自动启动、日志级别等，与语言无关）都会触发本函数，
    // 全量原生菜单重建仅在语言真正切换时执行。
    if let Some(lang) = lang {
        if lang != i18n.current_language() {
            i18n.set_language(&lang);
            if let Some(tray) = state.get_tray_manager() {
                tray.update_menu_language();
            }
            // 设置窗口标题是后端生成的原生标题，与托盘菜单同一时刻跟随语言
            apply_setting_window_title(state);
        }
    }
}

/// 当前界面语言下的设置窗口标题。
/// 参数：state - 应用状态（内含 I18nManager）。
/// 返回：`settings.title` 的当前语言译文；语言包缺失时回落为 key 原文。
pub(crate) fn setting_window_title(state: &Arc<AppState>) -> String {
    let i18n = state.get_i18n_manager();
    i18n.t(&i18n.current_language(), "settings.title")
}

/// 把当前界面语言的标题写入设置窗口；窗口尚未创建时跳过。
fn apply_setting_window_title(state: &Arc<AppState>) {
    if let Some(window) = state.get_main_handle().get_webview_window("setting_window") {
        let _ = window.set_title(&setting_window_title(state));
    }
}

/// 将 general-config 的托盘图标显示设置同步到 TrayManager（即时生效）。
/// 调用点：general-config 配置变更事件处理时。
fn sync_tray_visibility(state: &Arc<AppState>) {
    if let Some(tray) = state.get_tray_manager() {
        tray.set_visible(state.is_show_tray_icon());
    }
}

/// 读取通用设置的 CLI 服务开关；缺失或解析失败按默认（启用）。
fn cli_server_enabled(config_manager: &ConfigManager) -> bool {
    config_manager
        .get_settings("general-config")
        .and_then(|v| serde_json::from_value::<GeneralSettings>(v).ok())
        .map(|s| s.enable_cli_server)
        .unwrap_or(true)
}

/// 将外观配置中的主题模式同步到 HostApi，供插件查询实际主题。
fn sync_backend_theme(host_api: &HostApi, config_manager: &ConfigManager) {
    let theme = config_manager
        .get_settings("appearance-config")
        .and_then(|s| s.get("theme").and_then(|v| v.as_str()).map(str::to_string));
    if let Some(theme) = theme {
        host_api.set_theme_mode(&theme);
    }
}

/// 初始化插件系统。
///
/// 参数：`app_data_dir` — 插件数据目录，也是 CLI token 文件目录。
///
/// 核心流程：
/// - Phase A: inventory 自动发现并注册所有内置组件 + 快捷键回调
/// - Phase B: 加载持久化配置
/// - Phase C: 构建候选项管道和搜索管道
pub(crate) async fn init_plugin_system(
    state: &Arc<AppState>,
    app_data_dir: &Path,
) -> HashSet<String> {
    let session_dispatcher = state.get_session_dispatcher();
    let config_manager = state.get_config_manager();
    let plugin_manager = state.get_plugin_manager();
    let data_dir_for_events = app_data_dir.to_path_buf();

    session_dispatcher.set_config_manager(config_manager.clone());
    session_dispatcher.set_i18n_manager(state.get_i18n_manager());

    // 注入会话状态推送回调：路由确定插件后立即推送，不等慢查询响应，
    // 保证慢查询期间的新输入也能正确应用防抖（原 panel-interaction 无条件推送不变式，
    // 事件统一为 session-state）。
    let app_handle_for_policy = state.get_main_handle();
    let policy_emitter = Arc::new(move |event| {
        let _ = app_handle_for_policy.emit("session-state", event);
    });
    session_dispatcher.set_session_emitter(policy_emitter);

    // 订阅配置事件
    let event_router = session_dispatcher.clone();
    let app_handle = state.get_main_handle();
    let cm_for_events = config_manager.clone();
    let host_api_for_events = state.get_host_api();
    let state_for_events = state.clone();
    let model_manager_for_events = state.get_model_manager();
    let pm_for_events = plugin_manager.clone();
    let mut event_receiver = config_manager.event_sender().subscribe();
    tauri::async_runtime::spawn(async move {
        loop {
            match event_receiver.recv().await {
                Ok(event) => {
                    event_router.handle_config_event(&event).await;
                    // 插件运行时注册/解注册已经 CM 转发并由 Dispatcher 完成组件与管道更新；
                    // 到这里唤醒启停命令的等待者，命令返回时组件集合已与运行态一致。
                    if let ConfigEvent::PluginRegistered(registration)
                    | ConfigEvent::PluginUnregistered(registration) = &event
                    {
                        pm_for_events.notify_plugin_event_handled(&registration.plugin_id);
                    }
                    // 内置模型配置变更时重建提供方并刷新模型清单
                    model_manager_for_events
                        .handle_config_event(&cm_for_events, &event)
                        .await;
                    // 将 SettingsChanged 事件桥接到 Tauri 前端，实现跨窗口同步。
                    // 注：Registered/Unregistered 仅启动时触发（前端窗口未创建），
                    // EnabledChanged 暂无前端消费者，故暂不转发。
                    if let ConfigEvent::SettingsChanged {
                        component_id,
                        component_type,
                    } = &event
                    {
                        let _ = app_handle.emit(
                            "config-changed",
                            serde_json::json!({
                                "componentId": component_id,
                                "componentType": format!("{:?}", component_type),
                            }),
                        );
                        // 外观配置变更时同步主题模式到 HostApi（插件 get_theme 查询）
                        if component_id == "appearance-config" {
                            sync_backend_theme(&host_api_for_events, &cm_for_events);
                        }
                        // 语言/托盘设置即时同步；CLI 服务开关即时启停
                        if component_id == "general-config" {
                            sync_backend_language(&state_for_events, &cm_for_events);
                            sync_tray_visibility(&state_for_events);
                            let cli_enabled = cli_server_enabled(&cm_for_events);
                            let state_for_cli = state_for_events.clone();
                            let data_dir = data_dir_for_events.clone();
                            tauri::async_runtime::spawn(async move {
                                if let Err(e) =
                                    apply_cli_server_enabled(state_for_cli, &data_dir, cli_enabled)
                                        .await
                                {
                                    warn!("应用本机 CLI 服务开关失败: {}", e);
                                }
                            });
                        }
                        // 会话投影随配置变更重新推送（如面板内调整防抖延迟）
                        event_router.reemit_current_session();
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(count)) => {
                    warn!("配置事件接收器落后 {} 条消息", count);
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    info!("配置事件通道已关闭，退出监听");
                    break;
                }
            }
        }
    });

    // 订阅 PluginRuntimeEvent（PM → CM 解耦管道）
    let cm_listener = config_manager.clone();
    let mut plugin_event_rx = plugin_manager.plugin_event_tx().subscribe();
    tauri::async_runtime::spawn(async move {
        loop {
            match plugin_event_rx.recv().await {
                Ok(event) => cm_listener.handle_plugin_event(&event).await,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(count)) => {
                    warn!("PluginRuntimeEvent 接收器落后 {} 条消息", count);
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    info!("PluginRuntimeEvent 通道已关闭，退出监听");
                    break;
                }
            }
        }
    });

    let host_api = state.get_host_api();
    session_dispatcher.set_host_api(host_api.clone());
    info!("事件订阅循环已启动（ConfigEvent + PluginRuntimeEvent）");

    // ========================================================================
    // Phase A: inventory 自动发现并注册所有内置组件
    // ========================================================================
    info!("=== Phase A: inventory 自动发现并注册所有内置组件 ===");

    let collected = plugin_manager.init_builtins(session_dispatcher.clone());

    for c in collected.configurables() {
        config_manager.register(c.clone()).await;
    }

    // 注册内置运行时组件到 PluginComponentRegistry 和 SessionDispatcher
    for (c, ex) in &collected.executors {
        if config_manager.find_configurable(c.component_id()).is_some() {
            session_dispatcher.register_executor(ex.clone());
        } else {
            warn!(
                "组件 {} 的 Configurable 注册失败，跳过 Executor 注册",
                c.component_id()
            );
        }
    }
    for (c, se) in &collected.search_engines {
        if config_manager.find_configurable(c.component_id()).is_some() {
            session_dispatcher
                .components()
                .register_search_engine(se.clone());
        } else {
            warn!(
                "组件 {} 的 Configurable 注册失败，跳过 SearchEngine 注册",
                c.component_id()
            );
        }
    }
    for (c, sb) in &collected.score_boosters {
        if config_manager.find_configurable(c.component_id()).is_some() {
            session_dispatcher
                .components()
                .register_score_booster(sb.clone());
        } else {
            warn!(
                "组件 {} 的 Configurable 注册失败，跳过 ScoreBooster 注册",
                c.component_id()
            );
        }
    }
    for (c, ds) in &collected.data_sources {
        if config_manager.find_configurable(c.component_id()).is_some() {
            session_dispatcher
                .components()
                .register_data_source(ds.clone());
        } else {
            warn!(
                "组件 {} 的 Configurable 注册失败，跳过 DataSource 注册",
                c.component_id()
            );
        }
    }
    for (c, ko) in &collected.keyword_optimizers {
        if config_manager.find_configurable(c.component_id()).is_some() {
            session_dispatcher
                .components()
                .register_keyword_optimizer(ko.clone());
        } else {
            warn!(
                "组件 {} 的 Configurable 注册失败，跳过 KeywordOptimizer 注册",
                c.component_id()
            );
        }
    }
    for (c, ki) in &collected.keyword_injectors {
        if config_manager.find_configurable(c.component_id()).is_some() {
            session_dispatcher
                .components()
                .register_keyword_injector(ki.clone());
        } else {
            warn!(
                "组件 {} 的 Configurable 注册失败，跳过 KeywordInjector 注册",
                c.component_id()
            );
        }
    }
    // 内置插件 init 循环已下移至 Phase B（持久化语言同步之后）：
    // init_ctx.locale 必须携带持久化语言（Phase A 时 I18nManager.current 还是系统默认语言）。

    info!(
        "Phase A 完成: 共注册 {} 个组件",
        config_manager.get_all_components().len(),
    );

    // 注册快捷键回调：搜索栏快捷键切换显示/隐藏，快捷启动绑定直接执行候选项
    info!("正在注册快捷键回调（search_bar_toggle）...");
    let core_handle_for_hotkey = state.get_core_handle();
    let state_for_hotkey = state.clone();
    core_handle_for_hotkey.register_hotkey_callback(
        "search_bar_toggle",
        HotkeyEventFilter::All,
        Arc::new(move |event| {
            debug!("收到快捷键事件: {:?}", event);
            let state = state_for_hotkey.clone();
            tauri::async_runtime::spawn(async move {
                handle_hotkey_event(&state, event).await;
            });
        }),
    );

    // ========================================================================
    // Phase B: 加载持久化配置
    // ========================================================================
    info!("=== Phase B: 加载持久化配置 ===");
    if let Err(e) = config_manager.load_from_storage().await {
        warn!("加载持久化配置失败: {}", e);
    }
    sync_backend_theme(&state.get_host_api(), &config_manager);
    // 持久化语言在配置加载后才可知：同步后端翻译服务并重建托盘菜单
    sync_backend_language(state, &config_manager);
    // 内置触发式插件（translator/calculator/检测器）在持久化启用状态加载后注册：
    // 按 is_enabled 决定是否参与查询路由（用户禁用过的插件重启后不路由，
    // 与运行时开关语义一致）。放在 Phase B 之后，is_enabled 才能读到持久化结果。
    for (c, p, m) in &collected.plugins {
        if config_manager.find_configurable(c.component_id()).is_some() {
            // 必须走 register_plugin（统一入口）：仅调用 plugin_registry().register
            // 不会写入插件级启用状态，路由与热键唤醒都会失效。
            let enabled = config_manager.is_enabled(c.component_id());
            session_dispatcher.register_plugin(p.clone(), Arc::new(m.clone()), enabled);
        } else {
            warn!(
                "组件 {} 的 Configurable 注册失败，跳过 Plugin 注册",
                c.component_id()
            );
        }
    }

    // 内置插件全部注册后统一执行 init：向插件发放绑定身份的 PluginHandle
    // （插件在 init 中保存句柄，供 query/execute_action 访问平台能力）。
    // 此处循环仅覆盖 Phase A 已注册的内置组件；远端插件 init 由
    // SessionDispatcher 在 ConfigEvent::PluginRegistered 处理器经 plugin/init RPC
    // 调用（注册完成后触发，不重复初始化）。
    // 放在持久化语言同步之后：init_ctx.locale 需携带用户持久化语言，
    // 而非 Phase A 时的系统默认语言。
    let trace_id = generate_trace_id();
    let mut init_ctx = PluginContext::new(&trace_id);
    init_ctx.locale = state.get_i18n_manager().current_language();
    for (plugin, metadata) in session_dispatcher.plugin_registry().get_all_with_metadata() {
        let plugin_id = metadata.id.clone();
        // todo!: 这里是直接使用的默认的权限来注册的。之后可以优化成，让插件支持自己设置需要的权限
        let handle = host_api.register(&plugin_id, PluginSdkConfig::default());
        plugin
            .init(&init_ctx, Some(handle))
            .await
            .expect("内置插件初始化失败");
    }
    info!("内置插件 init 完成（PluginHandle 已发放）");

    info!("构建候选管道...");
    let mut candidate_pipeline = session_dispatcher
        .components()
        .build_candidate_pipeline(&config_manager);

    // 从 BiasConfig 组件加载固定偏移量规则并注入到候选管道
    let rules = config_manager
        .get_settings("bias-config")
        .and_then(|v| serde_json::from_value::<BiasSettings>(v).ok())
        .map(|settings| bias_settings_to_rules(&settings))
        .unwrap_or_default();
    if !rules.is_empty() {
        info!("从持久化配置加载 {} 条偏置偏移量规则", rules.len());
    }
    candidate_pipeline.set_bias_rules(rules);

    // 候选项采集不在启动串行链上执行：采集耗时（冷启动首次全盘扫描可达数秒）
    // 会推迟窗口/托盘创建。此处只交给 dispatcher 管道，由 init_app_state 在第三方
    // 插件加载后启动后台预热（refresh_candidates），完成后推送 candidates-ready。
    info!("候选管道已就绪，候选项采集转入后台预热");

    info!("根据已注册且启用的搜索引擎与增强器重建搜索管道...");
    session_dispatcher.rebuild_search_pipeline();

    // 内置模型提供方按当前配置构建并聚合模型清单（配置组件已在 Phase A 注册）
    let model_manager = state.get_model_manager();
    model_manager.register_builtin_providers(&config_manager);
    model_manager.refresh_models().await;

    info!("更新 SessionDispatcher 状态...");
    session_dispatcher
        .set_candidate_pipeline(candidate_pipeline)
        .await;

    // 收集内置组件 id 集合：plugin-host 冲突预检数据源，
    // 第三方组件不得与内置撞 id。由调用方传给 PluginManager::init_host_manager 注入。
    let builtin_component_ids: HashSet<String> =
        collected.all_component_ids().into_iter().collect();

    info!(
        "插件系统初始化完成，已注册 {} 个组件（候选项待后台预热）",
        config_manager.get_all_components().len()
    );
    builtin_component_ids
}

/// 处理全局快捷键事件：双击 Ctrl / 搜索栏快捷键切换搜索栏，快捷启动绑定直接执行候选项。
///
/// 配置在事件到达时读取，保存配置与回调注册之间的时序因此无需协调。
/// 参数：state - 应用状态；event - 平台分发的按键事件。
async fn handle_hotkey_event(state: &Arc<AppState>, event: HotkeyEvent) {
    let hotkey = match event {
        HotkeyEvent::DoubleCtrl => {
            toggle_search_bar(state).await;
            return;
        }
        HotkeyEvent::GlobalHotkey(hotkey) => hotkey,
    };

    let settings = state
        .get_config_manager()
        .get_settings("hotkey-config")
        .and_then(|v| match serde_json::from_value::<HotkeySettings>(v) {
            Ok(settings) => Some(settings),
            Err(e) => {
                warn!(error = %e, "反序列化 hotkey-config 失败，忽略本次快捷键");
                None
            }
        })
        .unwrap_or_default();

    if parse_hotkey_string(&settings.open_search_bar).is_some_and(|matched| matched == hotkey) {
        toggle_search_bar(state).await;
        return;
    }

    let Some(binding) = quick_launch_bindings(&settings)
        .into_iter()
        .find(|binding| binding.hotkey == hotkey)
    else {
        debug!("快捷键未匹配任何动作: {:?}", hotkey);
        return;
    };

    info!("快捷启动: '{}' ({:?})", binding.name, binding.target);
    if let Err(e) = state
        .get_session_dispatcher()
        .execute_quick_launch(binding.target, &binding.name)
        .await
    {
        // 启动器不常驻可见窗口，失败反馈只能走系统通知（与 bridge_confirm 一致）。
        warn!(name = %binding.name, error = %e, "快捷启动执行失败");
        state
            .get_host_api()
            .notify("ZeroLaunch", &format!("快捷启动失败: {e}"))
            .await;
    }
}

/// 切换搜索栏显示/隐藏（全局快捷键与托盘双击共用）。
///
/// 窗口可见时保存拖拽位置后隐藏；不可见时先准备窗口位置（全屏拦截 + 定位），
/// 捕获系统参数快照，再显示窗口。
pub(crate) async fn toggle_search_bar(state: &AppState) {
    let host_api = state.get_host_api();
    let config_manager = state.get_config_manager();
    let app_handle = state.get_main_handle();

    if host_api.is_window_visible() {
        save_window_position_if_drag(&config_manager, &app_handle).await;
        host_api.hide_window().await;
    } else {
        if !prepare_window_position(&config_manager, &host_api, &app_handle).await {
            return;
        }
        let _ = state.get_session_dispatcher().on_search_bar_wake().await;
        host_api.show_window().await;
    }
}

/// 启动 AppCommand 消费者 task。
///
/// 该 task 从 channel 中接收 BuiltinCommandExecutor / TrayManager 发出的应用级命令，
/// 持有 AppState 访问所有必需的服务（SessionDispatcher、HostApi、ConfigManager 等）。
fn spawn_app_command_consumer(
    mut rx: tokio::sync::mpsc::Receiver<app_command::AppCommand>,
    state: Arc<AppState>,
) {
    tauri::async_runtime::spawn(async move {
        while let Some(cmd) = rx.recv().await {
            debug!("AppCommand 消费者: 收到命令 {:?}", cmd);
            match cmd {
                app_command::AppCommand::ToggleSearchBar => {
                    toggle_search_bar(&state).await;
                }
                app_command::AppCommand::ShowSettings => {
                    let app_handle = state.get_main_handle();
                    // 设置窗口按需创建：首次打开时才初始化其 WebView2。
                    match ensure_setting_window(&app_handle) {
                        Ok(window) => show_and_focus_settings_window(&window),
                        Err(e) => warn!("{}", e),
                    }
                }
                app_command::AppCommand::RefreshCandidates => {
                    let session_dispatcher = state.get_session_dispatcher();
                    session_dispatcher.refresh_candidates().await;
                    let count = session_dispatcher.get_cached_candidates_count();
                    info!("AppCommand: 候选项刷新完成，共 {} 个", count);
                }
                app_command::AppCommand::ReregisterHotkeys => {
                    let config_manager = state.get_config_manager();
                    let host_api = state.get_host_api();
                    // 从配置管理器读取快捷键配置并重新注册
                    let hotkey_config = config_manager
                        .get_settings("hotkey-config")
                        .and_then(|v| serde_json::from_value::<HotkeySettings>(v).ok())
                        .map(|settings| settings_to_hotkey_config(&settings));
                    if let Some(config) = hotkey_config {
                        if let Err(e) = host_api.apply_hotkey_config(&config).await {
                            warn!("重新注册快捷键失败: {:?}", e);
                        } else {
                            info!("AppCommand: 快捷键重新注册成功");
                        }
                    } else {
                        warn!("AppCommand: 无法读取快捷键配置 (hotkey-config)");
                    }
                }
                app_command::AppCommand::ToggleGameMode => {
                    // 手动切换清除自动标记，全屏检测不再覆盖用户选择
                    apply_game_mode(&state, !state.get_game_mode(), false).await;
                }
                app_command::AppCommand::CheckUpdate => {
                    info!("AppCommand: 检查更新");
                    check_and_sync(&state, true).await;
                }
                app_command::AppCommand::ExitProgram => {
                    info!("AppCommand: 退出程序");
                    let app_handle = state.get_main_handle();
                    app_handle.exit(0);
                }
            }
        }
    });
}

/// 应用游戏模式：更新状态与托盘勾选，并注销/恢复全局快捷键。
/// 参数：state - 应用状态；enabled - 是否开启；auto - 是否由全屏自动检测触发。
/// 状态与来源均未变化时直接返回；仅来源变化时不重复操作快捷键。
async fn apply_game_mode(state: &Arc<AppState>, enabled: bool, auto: bool) {
    let changed = state.get_game_mode() != enabled;
    if !changed && state.is_game_mode_auto() == (enabled && auto) {
        return;
    }
    state.set_game_mode(enabled, auto);
    if let Some(tray) = state.get_tray_manager() {
        tray.set_game_mode_checked(enabled);
    }
    if !changed {
        return;
    }

    let host_api = state.get_host_api();
    if enabled {
        // 游戏模式启用：注销所有快捷键，避免游戏中被弹出干扰
        if let Err(e) = host_api.unregister_all_hotkeys().await {
            warn!("游戏模式启用时注销快捷键失败: {:?}", e);
        } else {
            info!("游戏模式已启用，快捷键已注销");
        }
        return;
    }

    // 游戏模式关闭：从配置读取快捷键并重新注册
    let config_manager = state.get_config_manager();
    let hotkey_config = config_manager
        .get_settings("hotkey-config")
        .and_then(|v| serde_json::from_value::<HotkeySettings>(v).ok())
        .map(|settings| settings_to_hotkey_config(&settings));
    if let Some(config) = hotkey_config {
        if let Err(e) = host_api.apply_hotkey_config(&config).await {
            warn!("游戏模式关闭时重新注册快捷键失败: {:?}", e);
        } else {
            info!("游戏模式已关闭，快捷键已恢复");
        }
    } else {
        warn!("游戏模式关闭: 无法读取快捷键配置 (hotkey-config)");
    }
}

/// 前台全屏自动游戏模式检测。
///
/// 每秒读取一次窗口行为设置并检测前台窗口：进入全屏（含启动时已全屏、
/// 或检测刚开启时已全屏）自动开启游戏模式；离开全屏只关闭由检测开启的游戏模式。
/// 手动切换游戏模式会清除自动标记，检测不会覆盖用户选择。
fn spawn_fullscreen_game_mode_watcher(state: Arc<AppState>) {
    tauri::async_runtime::spawn(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(1));
        let mut was_fullscreen = false;
        let mut was_enabled = false;
        loop {
            ticker.tick().await;
            // 每轮读取配置：开关变化即时生效，无需 on_settings_changed
            let enabled = state
                .get_config_manager()
                .get_settings(WINDOW_BEHAVIOR_CONFIG_ID)
                .and_then(
                    |v| match serde_json::from_value::<WindowBehaviorSettings>(v) {
                        Ok(s) => Some(s.auto_game_mode_on_fullscreen),
                        Err(e) => {
                            warn!(error = %e, "反序列化 window-behavior-config 失败，回退默认");
                            None
                        }
                    },
                )
                .unwrap_or(false);
            if !enabled {
                if state.is_game_mode_auto() {
                    apply_game_mode(&state, false, false).await;
                }
                was_fullscreen = false;
                was_enabled = false;
                continue;
            }

            let fullscreen = is_foreground_fullscreen();
            // 进入全屏才开启：用户在全屏中手动关闭后，停留在同一全屏不会被立刻覆盖
            let entered = fullscreen && (!was_fullscreen || !was_enabled);
            if entered && !state.get_game_mode() {
                apply_game_mode(&state, true, true).await;
            } else if !fullscreen && was_fullscreen && state.is_game_mode_auto() {
                apply_game_mode(&state, false, false).await;
            }
            was_fullscreen = fullscreen;
            was_enabled = true;
        }
    });
}

/// 注册系统主题变化监控（宿主侧回调）。
///
/// 平台实现见 `zerolaunch_platform_windows::start_system_theme_monitor`（进程内单例）；
/// 由 setup 在应用启动时调用一次，主题变化时推送前端事件并记录日志。
pub(crate) fn init_system_theme_monitor(app_handle: tauri::AppHandle) {
    use zerolaunch_platform_windows::start_system_theme_monitor;
    use zerolaunch_plugin_api::services::Theme;

    if let Err(error) = start_system_theme_monitor(move |theme: Theme| {
        let payload = theme.as_str();
        info!(payload, "系统主题变化");
        let _ = app_handle.emit("system-theme-changed", payload);
    }) {
        warn!(error = %error, "系统主题监控启动失败");
    }
}
