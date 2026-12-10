use crate::core::cli_token::CliToken;
use crate::core::config::ConfigManager;
use crate::core::i18n::I18nManager;
use crate::core::model::ModelManager;
use crate::core::search_accuracy::SearchAccuracyStats;
use crate::core::storage::HostStorage;
use crate::plugin_framework::plugin_manager::PluginManager;
use crate::plugin_framework::PluginRegistry;
use crate::plugin_framework::SessionDispatcher;
use crate::sdk::HostApi;
use crate::tray::TrayManager;
use crate::updater::UpdateChecker;
use crate::utils::waiting_hashmap::AsyncWaitingHashMap;
use parking_lot::RwLock;
use std::sync::Arc;
use std::sync::OnceLock;
use tauri::AppHandle;
use zerolaunch_plugin_api::host::PluginHandle;

pub struct AppState {
    session_dispatcher: Arc<SessionDispatcher>,
    config_manager: RwLock<Option<Arc<ConfigManager>>>,
    main_handle: RwLock<Option<Arc<AppHandle>>>,
    waiting_hashmap: Arc<AsyncWaitingHashMap<String, Vec<(String, String)>>>,
    tray_manager: RwLock<Option<Arc<TrayManager>>>,
    game_mode: RwLock<bool>,
    /// 游戏模式是否由全屏自动检测开启（用户手动切换时清除）。
    game_mode_auto: RwLock<bool>,
    host_api: RwLock<Option<Arc<HostApi>>>,
    core_handle: RwLock<Option<Arc<PluginHandle>>>,
    inspector: RwLock<Option<Arc<crate::plugin_framework::inspector::Inspector>>>,
    /// PluginManager — 插件身份与生命周期的统一入口
    plugin_manager: RwLock<Option<Arc<PluginManager>>>,
    /// CLI server token (cached for the `cli_get_info` IPC command).
    cli_token: RwLock<Option<CliToken>>,
    /// 后端翻译服务（内置语言包 + 插件翻译目录）
    i18n_manager: RwLock<Option<Arc<I18nManager>>>,
    /// 模型管理器（聚合提供方并按 model_id 路由）
    model_manager: Arc<ModelManager>,
    /// 版本更新检查器（托盘、启动自检与设置页共用同一份状态）
    update_checker: Arc<UpdateChecker>,
    /// 搜索准确率统计（独立文件；bootstrap 首次注入，之后只读）。
    search_accuracy: OnceLock<Arc<SearchAccuracyStats>>,
    /// 宿主文件服务（配置/数据/缓存三类根目录的唯一来源；bootstrap 注入）。
    host_storage: OnceLock<Arc<HostStorage>>,
}
impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

impl AppState {
    pub fn new() -> Self {
        let plugin_registry = Arc::new(PluginRegistry::new());
        let session_dispatcher = Arc::new(SessionDispatcher::new(plugin_registry));

        AppState {
            session_dispatcher,
            config_manager: RwLock::new(None),
            main_handle: RwLock::new(None),
            waiting_hashmap: Arc::new(AsyncWaitingHashMap::new()),
            tray_manager: RwLock::new(None),
            game_mode: RwLock::new(false),
            game_mode_auto: RwLock::new(false),
            host_api: RwLock::new(None),
            core_handle: RwLock::new(None),
            inspector: RwLock::new(None),
            plugin_manager: RwLock::new(None),
            cli_token: RwLock::new(None),
            i18n_manager: RwLock::new(None),
            model_manager: Arc::new(ModelManager::new()),
            update_checker: Arc::new(UpdateChecker::new()),
            search_accuracy: OnceLock::new(),
            host_storage: OnceLock::new(),
        }
    }

    pub fn get_session_dispatcher(&self) -> &Arc<SessionDispatcher> {
        &self.session_dispatcher
    }

    /// 注入搜索准确率统计（bootstrap 启动时调用一次）。
    /// 参数：stats - 已按配置目录载入的统计实例。
    pub fn set_search_accuracy(&self, stats: Arc<SearchAccuracyStats>) {
        let _ = self.search_accuracy.set(stats);
    }

    /// 读取搜索准确率统计（IPC 命令与调度器共用的唯一实例）。
    /// 未注入时 panic：bootstrap 顺序不变式保证启动阶段完成注入。
    pub fn get_search_accuracy(&self) -> Arc<SearchAccuracyStats> {
        self.search_accuracy
            .get()
            .cloned()
            .expect("search accuracy not initialized")
    }

    /// 注入宿主文件服务（bootstrap 启动时调用一次）。
    /// 参数：storage - 已按配置/数据/缓存目录构造的实例。
    pub fn set_host_storage(&self, storage: Arc<HostStorage>) {
        let _ = self.host_storage.set(storage);
    }

    /// 读取宿主文件服务（功能模块与 IPC 命令共用）。
    /// 未注入时 panic：bootstrap 顺序不变式保证启动阶段完成注入。
    pub fn get_host_storage(&self) -> Arc<HostStorage> {
        self.host_storage
            .get()
            .cloned()
            .expect("host storage not initialized")
    }

    pub fn get_config_manager(&self) -> Arc<ConfigManager> {
        self.config_manager
            .read()
            .as_ref()
            .cloned()
            .expect("config manager not initialized")
    }

    pub fn set_config_manager(&self, config_manager: Arc<ConfigManager>) {
        *self.config_manager.write() = Some(config_manager);
    }

    pub fn get_main_handle(&self) -> Arc<AppHandle> {
        self.main_handle
            .read()
            .as_ref()
            .cloned()
            .expect("main handle not initialized")
    }

    pub fn set_main_handle(&self, handle: Arc<AppHandle>) {
        *self.main_handle.write() = Some(handle);
    }

    pub fn get_waiting_hashmap(&self) -> Arc<AsyncWaitingHashMap<String, Vec<(String, String)>>> {
        self.waiting_hashmap.clone()
    }

    pub fn set_tray_manager(&self, manager: Arc<TrayManager>) {
        *self.tray_manager.write() = Some(manager);
    }

    pub fn get_tray_manager(&self) -> Option<Arc<TrayManager>> {
        self.tray_manager.read().clone()
    }

    /// 设置游戏模式与来源标记。
    /// 参数：game_mode - 是否开启；auto - 是否由全屏自动检测触发。
    pub fn set_game_mode(&self, game_mode: bool, auto: bool) {
        *self.game_mode.write() = game_mode;
        *self.game_mode_auto.write() = auto;
    }

    pub fn get_game_mode(&self) -> bool {
        *self.game_mode.read()
    }

    /// 当前游戏模式是否由全屏自动检测开启。
    pub fn is_game_mode_auto(&self) -> bool {
        *self.game_mode_auto.read()
    }

    pub fn get_host_api(&self) -> Arc<HostApi> {
        self.host_api
            .read()
            .as_ref()
            .cloned()
            .expect("host_api not initialized")
    }

    pub fn set_host_api(&self, host_api: Arc<HostApi>) {
        *self.host_api.write() = Some(host_api);
    }

    pub fn get_core_handle(&self) -> Arc<PluginHandle> {
        self.core_handle
            .read()
            .as_ref()
            .cloned()
            .expect("core_handle not initialized")
    }

    pub fn set_core_handle(&self, handle: Arc<PluginHandle>) {
        *self.core_handle.write() = Some(handle);
    }

    pub fn get_inspector(&self) -> Option<Arc<crate::plugin_framework::inspector::Inspector>> {
        self.inspector.read().clone()
    }

    pub fn set_inspector(&self, inspector: Arc<crate::plugin_framework::inspector::Inspector>) {
        *self.inspector.write() = Some(inspector);
    }

    /// 检查调试模式是否开启。
    /// 直接从 ConfigManager 读取 general-config.is_debug_mode，无需维护独立状态。
    pub fn is_debug_mode(&self) -> bool {
        self.config_manager
            .read()
            .as_ref()
            .and_then(|cm| {
                cm.get_settings("general-config")
                    .and_then(|v| v.get("is_debug_mode")?.as_bool())
            })
            .unwrap_or(false)
    }

    /// 系统托盘图标是否显示。
    /// 直接从 ConfigManager 读取 general-config.is_show_tray_icon，无需维护独立状态。
    pub fn is_show_tray_icon(&self) -> bool {
        self.config_manager
            .read()
            .as_ref()
            .and_then(|cm| cm.get_component_setting("general-config", "is_show_tray_icon"))
            .and_then(|v| v.as_bool())
            .unwrap_or(true)
    }

    pub fn get_plugin_manager(&self) -> Arc<PluginManager> {
        self.plugin_manager
            .read()
            .as_ref()
            .cloned()
            .expect("plugin_manager not initialized")
    }

    pub fn set_plugin_manager(&self, manager: Arc<PluginManager>) {
        *self.plugin_manager.write() = Some(manager);
    }

    pub fn get_cli_token(&self) -> Option<CliToken> {
        self.cli_token.read().clone()
    }

    pub fn set_cli_token(&self, token: CliToken) {
        *self.cli_token.write() = Some(token);
    }

    pub fn get_i18n_manager(&self) -> Arc<I18nManager> {
        self.i18n_manager
            .read()
            .as_ref()
            .cloned()
            .expect("i18n manager not initialized")
    }

    pub fn set_i18n_manager(&self, i18n_manager: Arc<I18nManager>) {
        *self.i18n_manager.write() = Some(i18n_manager);
    }

    /// 获取模型管理器。
    pub fn get_model_manager(&self) -> Arc<ModelManager> {
        self.model_manager.clone()
    }

    /// 获取版本更新检查器（共享实例，读上次结果或触发新检查）。
    pub fn get_update_checker(&self) -> Arc<UpdateChecker> {
        self.update_checker.clone()
    }
}

impl std::fmt::Debug for AppState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppState")
            .field("main_handle", &self.main_handle)
            .field("waiting_hashmap", &self.waiting_hashmap)
            .finish()
    }
}
