pub mod bootstrap;
pub mod builtin_plugin;
pub mod cli_server;
pub mod commands;
pub mod core;
pub mod logging;
pub mod plugin_framework;
pub mod plugin_market;
pub mod sdk;
pub mod state;
#[cfg(test)]
pub mod test_support;
pub mod tray;
pub mod updater;
pub mod utils;
pub mod window;

use crate::logging::{init_logging, log_application_shutdown, log_application_start};
use crate::state::app_state::AppState;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::App;
use tauri::Manager;
use tauri::WebviewUrl;
use tauri_plugin_deep_link::DeepLinkExt;
use tracing::{debug, info, warn};
use zerolaunch_platform_windows::ComGuard;
use zerolaunch_platform_windows::WindowsPathResolver;
use zerolaunch_plugin_api::services::path::path_resolver::PathResolver;
use zerolaunch_plugin_api::services::path::KnownPath;
use zerolaunch_plugin_api::PluginContext;
static IS_EXITING: AtomicBool = AtomicBool::new(false);

pub async fn do_cleanup_before_exit(state: Arc<AppState>) {
    info!("执行退出前清理工作...");
    // 插件退出钩子最先执行：此时 HostApi、缓存与配置仍可用，插件可完成收尾。
    run_plugin_shutdown_hooks(&state).await;
    let config_manager = state.get_config_manager();
    if let Err(e) = config_manager.save_to_storage() {
        warn!("退出前配置保存失败: {}", e);
    }
    // 运行态（启动历史/查询亲和）落在独立文件，与用户配置分开保存
    config_manager.flush_runtime_state();
    // 注销全局快捷键和双击 Ctrl 监听器
    let host_api = state.get_host_api();
    if let Err(e) = host_api.unregister_all_hotkeys().await {
        warn!("退出前注销快捷键失败: {:?}", e);
    }
    log_application_shutdown();
    info!("退出前清理工作完成");
}

/// 执行插件退出钩子：对注册表中的每个插件统一调用 `Plugin::on_shutdown`
/// （远端适配器在内部翻译为 `plugin/shutdown` RPC），随后关闭全部插件进程。
///
/// 参数：state - 应用状态（提供插件注册表、翻译服务与第三方插件管理器）。
/// 返回：无；单个插件钩子失败仅记录日志，不阻断其余插件与整体退出。
async fn run_plugin_shutdown_hooks(state: &AppState) {
    let mut ctx = PluginContext::new("shutdown");
    ctx.locale = state.get_i18n_manager().current_language();

    let dispatcher = state.get_session_dispatcher();
    for (plugin, metadata) in dispatcher.plugin_registry().get_all_with_metadata() {
        // 内置与第三方统一走同一入口：远端适配器在内部翻译为 plugin/shutdown RPC。
        if let Err(e) = plugin.on_shutdown(&ctx).await {
            warn!("插件 {} 退出钩子失败: {}", metadata.id, e);
        }
    }

    state.get_plugin_manager().shutdown_all().await;
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // ========================================================================
    // 阶段 1: 初始化日志系统
    // ========================================================================
    let path_resolver = Arc::new(WindowsPathResolver::new());
    let log_dir = path_resolver.resolve_path(KnownPath::AppLogDir).unwrap();
    let _log_guard = init_logging(&log_dir, None);
    log_application_start();

    // 初始化 COM 库（主线程常驻，不释放）
    let _com_guard = unsafe { ComGuard::init() };
    std::mem::forget(_com_guard);

    // ========================================================================
    // 阶段 3: 构建 Tauri 应用
    // ========================================================================

    let builder = tauri::Builder::default().plugin(tauri_plugin_shell::init());
    builder
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            crate::utils::notification::notify(app, "ZeroLaunch", "程序已在运行中，无需重复启动");
        }))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_dialog::init())
        .register_uri_scheme_protocol("zlplugin", move |app, request| {
            let uri = request.uri().to_string();
            let state = app.app_handle().state::<Arc<AppState>>();
            let pm = state.get_plugin_manager();
            match pm.handle_zlplugin_uri(&uri) {
                Ok((bytes, mime)) => {
                    let mut response = http::Response::new(bytes);
                    response.headers_mut().insert(
                        http::header::CONTENT_TYPE,
                        http::HeaderValue::from_str(&mime).unwrap(),
                    );
                    // 插件资源经页面动态 import/fetch 加载（与页面不同源），放行 CORS；
                    // 执行面由 CSP script-src 的 zlplugin: 白名单约束。
                    response.headers_mut().insert(
                        http::header::ACCESS_CONTROL_ALLOW_ORIGIN,
                        http::HeaderValue::from_static("*"),
                    );
                    response
                }
                Err(e) => {
                    let msg = format!("zlplugin error: {}", e);
                    http::Response::builder()
                        .status(http::StatusCode::FORBIDDEN)
                        .body(msg.into_bytes())
                        .unwrap()
                }
            }
        })
        .manage(Arc::new(AppState::new()))
        .setup(move |app| {
            // AppHandle 副本供主题监听回调使用
            let app_handle_for_theme = app.handle().clone();
            let app_data_dir = path_resolver.resolve_path(KnownPath::AppDataDir).unwrap();
            let icon_cache_dir = path_resolver
                .resolve_path(KnownPath::AppIconCacheDir)
                .unwrap();
            let config_dir = path_resolver.resolve_path(KnownPath::AppConfigDir).unwrap();

            info!("应用数据目录: {}", app_data_dir);
            info!("图标缓存目录: {}", icon_cache_dir);
            info!("配置目录: {}", config_dir);

            tauri::async_runtime::block_on(async move {
                info!("=== 核心服务初始化 ===");
                bootstrap::init_app_state(
                    app,
                    path_resolver,
                    app_data_dir,
                    icon_cache_dir,
                    config_dir,
                )
                .await;

                info!("=== UI 组件初始化 ===");
                info!("正在初始化搜索栏窗口");
                init_search_bar_window(app);

                info!("正在初始化系统托盘");
                let show_tray_icon = app.state::<Arc<AppState>>().is_show_tray_icon();
                let tray_manager = app
                    .state::<Arc<AppState>>()
                    .get_tray_manager()
                    .expect("TrayManager not initialized");
                tray_manager.init(app, show_tray_icon).await;

                info!("正在注册深度链接");
                app.deep_link().register_all().expect("无法注册深度链接");
                info!("深度链接注册成功");

                let state_for_deeplink = app.state::<Arc<AppState>>().inner().clone();
                app.deep_link().on_open_url(move |event| {
                    let urls = event.urls();
                    debug!("收到深度链接事件: {:?}", urls);
                    let state = state_for_deeplink.clone();
                    tauri::async_runtime::spawn(async move {
                        let waiting_hashmap = state.get_waiting_hashmap();
                        for url in urls {
                            let domain = url.domain().expect("URL缺少域名").to_string();
                            let mut pairs = Vec::new();
                            url.query_pairs().into_iter().for_each(|(key, value)| {
                                pairs.push((key.to_string(), value.to_string()));
                            });
                            waiting_hashmap.insert(domain, pairs).await;
                        }
                    });
                });

                // 首次启动主动唤出搜索栏展示快速设置页：常规启动保持静默，
                // 仅在引导未完成时弹一次（页面由前端按同一标记渲染）。
                let state_for_onboarding = app.state::<Arc<AppState>>().inner().clone();
                let quick_setup_done = state_for_onboarding
                    .get_config_manager()
                    .get_component_setting("general-config", "is_quick_setup_done")
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false);
                if !quick_setup_done {
                    tauri::async_runtime::spawn(async move {
                        bootstrap::toggle_search_bar(&state_for_onboarding).await;
                    });
                }

                info!("应用启动完成");
            });

            // 系统主题监控：平台实现见 platform-windows，宿主注册回调推送前端事件
            bootstrap::init_system_theme_monitor(app_handle_for_theme);

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            // Bridge: 搜索与会话管理
            crate::commands::bridge::bridge_query,
            crate::commands::bridge::bridge_confirm,
            crate::commands::bridge::bridge_pin_candidate,
            crate::commands::bridge::bridge_execute_pinned,
            crate::commands::bridge::bridge_unpin_pinned,
            crate::commands::bridge::bridge_move_pinned,
            crate::commands::bridge::bridge_wake,
            crate::commands::bridge::bridge_wake_plugin,
            crate::commands::bridge::bridge_refresh_candidates,
            crate::commands::bridge::bridge_exclude_options,
            crate::commands::bridge::bridge_exclude_candidate,
            crate::commands::bridge::bridge_hide_window,
            crate::commands::bridge::bridge_ensure_settings_window,
            crate::commands::bridge::bridge_get_system_theme,
            // Bridge: 配置管理
            crate::commands::config_file::config_get_version,
            crate::commands::config_file::config_get_all_components,
            crate::commands::config_file::config_get_schema,
            crate::commands::config_file::config_get_settings,
            crate::commands::config_file::config_apply_settings,
            crate::commands::config_file::config_reset_settings,
            crate::commands::config_file::config_set_enabled,
            crate::commands::config_file::config_get_actions,
            crate::commands::config_file::config_execute_action,
            // 资源管理
            crate::commands::resource::resource_get,
            crate::commands::resource::resource_upload,
            // Plugin Inspector
            crate::commands::inspector::inspector_get_state,
            // 搜索准确率统计
            crate::commands::stats::stats_get_search_accuracy,
            crate::commands::stats::stats_export_search_accuracy,
            // Debug Tools
            crate::commands::debug::debug_test_search_time,
            crate::commands::debug::debug_test_index_time,
            crate::commands::debug::debug_get_search_keys,
            crate::commands::debug::debug_search_detail,
            crate::commands::debug::debug_copy_search_detail,
            crate::commands::debug::debug_get_agent_traces,
            // 剪贴板
            crate::commands::clipboard::copy_to_clipboard,
            // 前端错误上报（release 下 WebView2 控制台不可见）
            crate::commands::frontend_log::report_frontend_error,
            // Third-party Plugin Management
            crate::commands::plugin::plugin_list,
            crate::commands::plugin::plugin_get_manifest,
            crate::commands::plugin::plugin_get_detail,
            crate::commands::plugin::plugin_install_local,
            crate::commands::plugin::plugin_inspect_package,
            crate::commands::plugin::plugin_reload,
            crate::commands::plugin::plugin_uninstall,
            crate::commands::plugin::plugin_set_enabled,
            crate::commands::plugin::plugin_get_logs,
            // Plugin Market
            crate::commands::plugin_market::market_list,
            crate::commands::plugin_market::market_get_meta,
            crate::commands::plugin_market::market_install,
            crate::commands::plugin_market::market_preview_package,
            crate::commands::plugin_market::market_discard_preview,
            crate::commands::cli::cli_get_info,
            // i18n
            crate::commands::i18n::i18n_get_plugin_translations,
            // AI 助手
            crate::commands::help::help_search,
            crate::commands::help::help_ask,
            // 路径类型查询（设置页拖放判定文件/目录）
            crate::commands::path::path_kind,
            // 图标总览页（列表 / 整体重试）
            crate::commands::icon_gallery::icon_gallery_list,
            crate::commands::icon_gallery::icon_gallery_retry_all,
            // 日志导出（打包当前日志目录为 zip）
            crate::commands::log_export::export_logs,
            // 版本更新检查
            crate::commands::update::update_check,
            crate::commands::update::update_get_status,
            crate::commands::update::update_get_notes,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app_handle, event| match event {
            tauri::RunEvent::ExitRequested { api, .. } if !IS_EXITING.load(Ordering::Relaxed) => {
                info!("检测到退出请求，开始清理...");
                api.prevent_exit();
                IS_EXITING.store(true, Ordering::Relaxed);

                let app_handle = app_handle.clone();
                let state = app_handle.state::<Arc<AppState>>().inner().clone();
                tauri::async_runtime::spawn(async move {
                    do_cleanup_before_exit(state).await;
                    info!("清理完成，正在退出程序...");
                    app_handle.exit(0);
                });
            }
            _ => {}
        });
}

/// 初始化搜索栏窗口。
///
/// 注册焦点丢失回调（隐藏窗口 + 重置会话）。
/// 窗口位置由后端热键回调在 show_window() 前统一计算和设置。
///
/// 窗口失焦检测由 FocusMonitor（push-based）统一管理，
/// 本函数仅负责注册业务层回调，不直接处理窗口事件。
fn init_search_bar_window(app: &mut App) {
    let state = app.state::<Arc<AppState>>();
    let host_api = state.get_host_api();
    let session_dispatcher = state.get_session_dispatcher().clone();
    let config_manager = state.get_config_manager();

    // 注册焦点丢失回调：保存拖拽位置 → 隐藏窗口 → 重置会话（Dispatcher 内部推送会话事件）
    let core_handle = state.get_core_handle();
    let host_api_for_cb = host_api.clone();
    let config_manager_for_cb = config_manager.clone();
    let app_handle_for_cb = state.get_main_handle().clone();
    core_handle.register_focus_callback(
        "main_window_focus",
        Arc::new(move |_event| {
            let host_api = host_api_for_cb.clone();
            let session_dispatcher = session_dispatcher.clone();
            let config_manager = config_manager_for_cb.clone();
            let app_handle = app_handle_for_cb.clone();
            tauri::async_runtime::spawn(async move {
                crate::window::save_window_position_if_drag(&config_manager, &app_handle).await;
                host_api.hide_window().await;

                let reset_plugins = config_manager
                    .get_component_setting("general-config", "reset_session_on_wake")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                // 会话重置由 Dispatcher 内部推送 session-state（kind: .host., view: .none.），
                // 原 session-reset 事件已删除（统一会话事件通道，见设计 §4.4）。
                session_dispatcher.reset_session(reset_plugins);
            });
        }),
    );
}

/// 设置窗口创建失败 —— 懒创建设置窗口时的构建错误。
///
/// 仅在窗口创建路径（`ensure_setting_window`）产生；由命令层转换为
/// `BridgeError` 返回前端，或由 AppCommand 消费者记录日志。
#[derive(Debug)]
pub(crate) struct SettingsWindowError {
    /// 底层错误描述（含 WebView2 / Win32 失败原因）。
    message: String,
}

impl std::fmt::Display for SettingsWindowError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "创建设置窗口失败: {}", self.message)
    }
}

impl std::error::Error for SettingsWindowError {}

/// 懒创建设置窗口（已存在时直接复用）。
///
/// 设置窗口不随应用启动预加载：启动即创建会多占一套 WebView2 进程，
/// 并在开机高负载时与主窗口的 WebView2 冷启动抢资源、抢焦点。
/// 调用方在需要展示设置页时先经本函数确保窗口存在（保持隐藏），再定位并显示。
///
/// 参数：app - 应用句柄。
/// 返回：设置窗口句柄。
/// 失败：窗口构建失败（WebView2 初始化异常等）。
pub(crate) fn ensure_setting_window(
    app: &tauri::AppHandle,
) -> Result<tauri::WebviewWindow, SettingsWindowError> {
    if let Some(window) = app.get_webview_window("setting_window") {
        return Ok(window);
    }

    // 标题由界面语言决定（与托盘菜单共用后端译表）；语言切换时由 bootstrap 刷新。
    let title = bootstrap::setting_window_title(app.state::<Arc<AppState>>().inner());
    let window = tauri::WebviewWindowBuilder::new(
        app,
        "setting_window",
        WebviewUrl::App("/setting_window.html".into()),
    )
    .title(title)
    .visible(false)
    // 创建时不得抢焦点：主窗口可能正在展示搜索栏/快速引导页。
    .focused(false)
    // 开启拖放以支持「第三方插件管理」页拖拽安装插件（webview 级 onDragDropEvent 接收真实路径）
    .drag_and_drop(true)
    .inner_size(1150.0, 650.0)
    .build()
    .map_err(|e| SettingsWindowError {
        message: e.to_string(),
    })?;

    // 关闭按钮由前端确认未保存修改后隐藏窗口（窗口保留复用，下次打开无需重建）；
    // 后端阻止默认关闭，避免跳过前端的确认流程。
    window.on_window_event(|event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
        }
    });

    Ok(window)
}
