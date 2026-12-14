//! 全部 plugin-api 服务 trait 的桩实现。
//! 每个桩返回合理默认值（空 / Ok / false）。

use std::collections::HashMap;
use std::path::Path;

use async_trait::async_trait;
use dashmap::DashMap;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;
use tokio::time::MissedTickBehavior;

use zerolaunch_plugin_api::host::error::HostApiError;
use zerolaunch_plugin_api::host::open_target::OpenTarget;
use zerolaunch_plugin_api::services::app::app_enumerator::AppEnumerator;
use zerolaunch_plugin_api::services::app::app_launcher::AppLauncher;
use zerolaunch_plugin_api::services::app::AppInfo;
use zerolaunch_plugin_api::services::autostart::AutoStartManager;
use zerolaunch_plugin_api::services::clipboard::ClipboardManager;
use zerolaunch_plugin_api::services::focus_monitor::{FocusCallback, FocusMonitor};
use zerolaunch_plugin_api::services::hotkey::types::{Hotkey, HotkeyCallback, HotkeyEventFilter};
use zerolaunch_plugin_api::services::hotkey::HotkeyManager;
use zerolaunch_plugin_api::services::icon::icon_extractor::IconExtractor;
use zerolaunch_plugin_api::services::installation_monitor::{
    InstallationCallback, InstallationMonitor,
};
use zerolaunch_plugin_api::services::parameter::provider::{
    ProviderError, SystemParameterProvider,
};
use zerolaunch_plugin_api::services::parameter::resolver::ParameterResolver;
use zerolaunch_plugin_api::services::parameter::types::{ParameterError, ParameterSnapshot};
use zerolaunch_plugin_api::services::path::{KnownPath, PathResolver};
use zerolaunch_plugin_api::services::shell::lnk_resolver::LnkResolver;
use zerolaunch_plugin_api::services::shell::resource_loader::ResourceLoader;
use zerolaunch_plugin_api::services::shell::{CommandRunMode, ShellExecutor};
use zerolaunch_plugin_api::services::storage::storage_error::StorageError;
use zerolaunch_plugin_api::services::storage::storage_service::StorageService;
use zerolaunch_plugin_api::services::timer::{TimerCallback, TimerId, TimerManager, TimerMode};
use zerolaunch_plugin_api::services::window::window_positioner::{
    PositionRequest, WindowPosition, WindowPositioner,
};
use zerolaunch_plugin_api::services::window::WindowManager;
use zerolaunch_plugin_api::services::IconRequest;

// ===== 主题提供方 =====

/// 固定返回浅色主题的主题提供器桩，供测试构造 PluginHandle。
pub struct StubThemeProvider;

impl zerolaunch_plugin_api::services::theme::ThemeProvider for StubThemeProvider {
    /// 返回浅色主题，不触达真实系统主题。
    fn current_system_theme(&self) -> Result<zerolaunch_plugin_api::services::Theme, HostApiError> {
        Ok(zerolaunch_plugin_api::services::Theme::Light)
    }
}

// ===== 图标提取器 =====

pub struct StubIconExtractor;

#[async_trait]
impl IconExtractor for StubIconExtractor {
    async fn extract_and_process(&self, _request: &IconRequest) -> Result<Vec<u8>, HostApiError> {
        Ok(vec![])
    }

    async fn load_default_icon(&self, _request: &IconRequest) -> Vec<u8> {
        Vec::new()
    }

    fn is_network_available(&self) -> bool {
        false
    }
}

// ===== Shell 执行器 =====

#[derive(Default)]
pub struct StubShellExecutor {
    pub opens: Mutex<Vec<OpenTarget>>,
}

#[async_trait]
impl ShellExecutor for StubShellExecutor {
    async fn shell_open(&self, target: &OpenTarget) -> Result<(), HostApiError> {
        self.opens.lock().push(target.clone());
        Ok(())
    }
    async fn shell_open_folder(&self, _path: &str) -> Result<(), HostApiError> {
        Ok(())
    }
    async fn shell_execute_elevation(&self, _path: &str) -> Result<(), HostApiError> {
        Ok(())
    }
    async fn shell_execute_command(
        &self,
        _cmd: &str,
        _mode: CommandRunMode,
    ) -> Result<(), HostApiError> {
        Ok(())
    }
}

// ===== 模型服务 =====

pub struct StubModelService;

#[async_trait::async_trait]
impl zerolaunch_plugin_api::services::model::ModelService for StubModelService {
    fn list_models(&self) -> Vec<zerolaunch_plugin_api::services::model::ModelInfo> {
        Vec::new()
    }

    fn model_info(
        &self,
        _model_id: &str,
    ) -> Option<zerolaunch_plugin_api::services::model::ModelInfo> {
        None
    }

    async fn chat(
        &self,
        _req: zerolaunch_plugin_api::services::model::ModelChatRequest,
    ) -> Result<
        zerolaunch_plugin_api::services::model::ModelChatResponse,
        zerolaunch_plugin_api::services::model::ModelError,
    > {
        Err(zerolaunch_plugin_api::services::model::ModelError::NotSupported)
    }

    async fn stream_chat(
        &self,
        _req: zerolaunch_plugin_api::services::model::ModelChatRequest,
        _tx: tokio::sync::mpsc::Sender<zerolaunch_plugin_api::services::model::ModelStreamChunk>,
    ) -> Result<(), zerolaunch_plugin_api::services::model::ModelError> {
        Err(zerolaunch_plugin_api::services::model::ModelError::NotSupported)
    }

    async fn embedding(
        &self,
        _req: zerolaunch_plugin_api::services::model::ModelEmbeddingRequest,
    ) -> Result<
        zerolaunch_plugin_api::services::model::ModelEmbeddingResponse,
        zerolaunch_plugin_api::services::model::ModelError,
    > {
        Err(zerolaunch_plugin_api::services::model::ModelError::NotSupported)
    }

    async fn similarity(
        &self,
        _req: zerolaunch_plugin_api::services::model::ModelSimilarityRequest,
    ) -> Result<
        zerolaunch_plugin_api::services::model::ModelSimilarityResponse,
        zerolaunch_plugin_api::services::model::ModelError,
    > {
        Err(zerolaunch_plugin_api::services::model::ModelError::NotSupported)
    }
}

// ===== 剪贴板管理 =====

/// 剪贴板管理器桩：记录写入文本，供上层断言「谁写了什么」。
///
/// 供测试构造平台面使用（如 issue 工具的剪贴板兜底路径）。
#[derive(Default)]
pub struct StubClipboardManager {
    /// 依次写入的文本（按调用顺序，与实际写入时序一致）。
    pub writes: Mutex<Vec<String>>,
}

impl ClipboardManager for StubClipboardManager {
    fn set_text(&self, text: &str) -> Result<(), HostApiError> {
        self.writes.lock().push(text.to_string());
        Ok(())
    }
}

// ===== 窗口管理 =====

pub struct StubWindowManager;

#[async_trait]
impl WindowManager for StubWindowManager {
    async fn activate_window_by_process(&self, _process_name: &str) -> Result<bool, HostApiError> {
        Ok(false)
    }
    async fn activate_window_by_title(&self, _title: &str) -> Result<bool, HostApiError> {
        Ok(false)
    }
    async fn activate_window_by_pid(&self, _pid: u32) -> Result<bool, HostApiError> {
        Ok(false)
    }
}

// ===== 窗口定位器 =====

pub struct StubWindowPositioner;

#[async_trait]
impl WindowPositioner for StubWindowPositioner {
    async fn compute_position(
        &self,
        _request: PositionRequest,
    ) -> Result<WindowPosition, HostApiError> {
        Ok(WindowPosition { x: 0, y: 0 })
    }
}

// ===== 路径解析 =====

pub struct StubPathResolver;

impl PathResolver for StubPathResolver {
    fn resolve_path(&self, _path: KnownPath) -> Result<String, HostApiError> {
        Ok(String::new())
    }
}

// ===== 应用枚举器 =====

pub struct StubAppEnumerator;

#[async_trait]
impl AppEnumerator for StubAppEnumerator {
    async fn enumerate_apps(&self) -> Vec<AppInfo> {
        vec![]
    }
}

// ===== 应用启动器 =====

pub struct StubAppLauncher;

#[async_trait]
impl AppLauncher for StubAppLauncher {
    async fn launch_app(
        &self,
        _app_id: &str,
        _args: Option<&[String]>,
    ) -> Result<u32, HostApiError> {
        Ok(0)
    }
}

// ===== 快捷方式解析 =====

pub struct StubLnkResolver;

impl LnkResolver for StubLnkResolver {
    fn resolve_lnk_target(&self, _lnk_path: &str) -> Option<String> {
        None
    }
}

// ===== 资源加载器 =====

pub struct StubResourceLoader;

impl ResourceLoader for StubResourceLoader {
    fn parse_localized_names_from_dir(&self, _dir_path: &Path) -> HashMap<String, String> {
        HashMap::new()
    }
}

// ===== 参数解析器 =====

pub struct StubParameterResolver;

#[async_trait]
impl ParameterResolver for StubParameterResolver {
    async fn resolve(
        &self,
        _template: &str,
        _user_args: &[String],
        _snapshot: &ParameterSnapshot,
    ) -> Result<String, ParameterError> {
        Ok(String::new())
    }
    fn count_user_parameters(&self, _template: &str) -> usize {
        0
    }
    fn has_system_parameters(&self, _template: &str) -> bool {
        false
    }
}

// ===== 系统参数提供方 =====

pub struct StubSystemParameterProvider;

#[async_trait]
impl SystemParameterProvider for StubSystemParameterProvider {
    async fn get_value(&self) -> Result<String, ProviderError> {
        Ok(String::new())
    }
}

// ===== 开机自启动管理 =====

pub struct StubAutoStartManager;

#[async_trait]
impl AutoStartManager for StubAutoStartManager {
    async fn enable(&self, _task_name: &str, _exe_path: &str) -> Result<(), HostApiError> {
        Ok(())
    }
    async fn disable(&self, _task_name: &str) -> Result<(), HostApiError> {
        Ok(())
    }
    async fn is_enabled(&self, _task_name: &str) -> Result<bool, HostApiError> {
        Ok(false)
    }
    fn default_task_name(&self) -> String {
        "ZeroLaunch".to_string()
    }
}

// ===== 热键管理 =====

/// 按键管理器桩：记录收到的前缀注销调用与监听启动状态，供宿主路径断言。
#[derive(Default)]
pub struct StubHotkeyManager {
    /// 收到的 `unregister_callbacks_with_prefix` 前缀（按调用顺序）。
    prefixes: Mutex<Vec<String>>,
    /// 事件分发器是否已启动：`start_listening` 置真、`stop_listening` 置假。
    /// 用于断言「应用热键配置后分发器必须就绪」。
    listening: AtomicBool,
}

impl StubHotkeyManager {
    /// 返回收到的前缀注销调用（按序）。
    pub fn prefixes(&self) -> Vec<String> {
        self.prefixes.lock().clone()
    }
}

#[async_trait]
impl HotkeyManager for StubHotkeyManager {
    async fn register_hotkey(&self, _hotkey: &Hotkey) -> Result<(), HostApiError> {
        Ok(())
    }
    async fn unregister_hotkey(&self, _hotkey: &Hotkey) -> Result<(), HostApiError> {
        Ok(())
    }
    async fn unregister_all(&self) -> Result<(), HostApiError> {
        Ok(())
    }
    async fn set_double_ctrl_enabled(&self, _enabled: bool) -> Result<(), HostApiError> {
        Ok(())
    }
    async fn start_listening(&self) -> Result<(), HostApiError> {
        self.listening.store(true, Ordering::Relaxed);
        Ok(())
    }
    async fn stop_listening(&self) -> Result<(), HostApiError> {
        self.listening.store(false, Ordering::Relaxed);
        Ok(())
    }
    fn is_listening(&self) -> bool {
        self.listening.load(Ordering::Relaxed)
    }
    fn register_callback(&self, _id: &str, _filter: HotkeyEventFilter, _callback: HotkeyCallback) {}
    fn unregister_callback(&self, _id: &str) {}
    fn unregister_callbacks_with_prefix(&self, prefix: &str) {
        self.prefixes.lock().push(prefix.to_string());
    }
}

// ===== 安装监控 =====

/// 安装监控桩：记录收到的前缀注销调用，供宿主卸载路径断言。
#[derive(Default)]
pub struct StubInstallationMonitor {
    prefixes: Mutex<Vec<String>>,
}

impl StubInstallationMonitor {
    /// 返回收到的前缀注销调用（按序）。
    pub fn prefixes(&self) -> Vec<String> {
        self.prefixes.lock().clone()
    }
}

#[async_trait]
impl InstallationMonitor for StubInstallationMonitor {
    async fn start_watching(&self) -> Result<(), HostApiError> {
        Ok(())
    }
    async fn stop_watching(&self) -> Result<(), HostApiError> {
        Ok(())
    }
    fn is_watching(&self) -> bool {
        false
    }
    fn register_callback(&self, _id: &str, _callback: InstallationCallback) {}
    fn unregister_callback(&self, _id: &str) {}
    fn unregister_callbacks_with_prefix(&self, prefix: &str) {
        self.prefixes.lock().push(prefix.to_string());
    }
    fn update_watch_paths(&self, _paths: Vec<String>) {}
    fn update_debounce_secs(&self, _secs: f64) {}
}

// ===== 焦点监控 =====

/// 焦点监控桩：记录收到的前缀注销调用，供宿主卸载路径断言。
#[derive(Default)]
pub struct StubFocusMonitor {
    prefixes: Mutex<Vec<String>>,
}

impl StubFocusMonitor {
    /// 返回收到的前缀注销调用（按序）。
    pub fn prefixes(&self) -> Vec<String> {
        self.prefixes.lock().clone()
    }
}

impl FocusMonitor for StubFocusMonitor {
    fn register_callback(&self, _id: &str, _callback: FocusCallback) {}
    fn unregister_callback(&self, _id: &str) {}
    fn unregister_callbacks_with_prefix(&self, prefix: &str) {
        self.prefixes.lock().push(prefix.to_string());
    }
}

// ===== 存储服务 =====

pub struct StubStorageService;

#[async_trait]
impl StorageService for StubStorageService {
    async fn upload(&self, _file_name: &str, _data: &[u8]) -> Result<(), StorageError> {
        Ok(())
    }
    async fn download(&self, _file_name: &str) -> Result<Option<Vec<u8>>, StorageError> {
        Ok(None)
    }
    fn target_dir_path(&self) -> String {
        String::new()
    }
    async fn validate(&self) -> bool {
        true
    }
    async fn delete(&self, _file_name: &str) -> Result<(), StorageError> {
        Ok(())
    }
    async fn list(&self, _prefix: &str) -> Result<Vec<String>, StorageError> {
        Ok(vec![])
    }
}

// ===== 定时器管理器 =====

/// 基于 tokio 的桩定时器管理器：mock 内真实调度，不触达宿主实现。
pub struct MockTimerManager {
    /// 自增 ID 生成器
    next_id: AtomicU64,
    /// 活跃定时器集合
    timers: Arc<DashMap<TimerId, Arc<Notify>>>,
}

impl MockTimerManager {
    /// 创建桩定时器管理器。
    pub fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            timers: Arc::new(DashMap::new()),
        }
    }
}

impl Default for MockTimerManager {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl TimerManager for MockTimerManager {
    async fn set_timer(
        &self,
        delay: Duration,
        mode: TimerMode,
        callback: TimerCallback,
    ) -> Result<TimerId, HostApiError> {
        let id = TimerId::new(self.next_id.fetch_add(1, Ordering::SeqCst));
        let notify = Arc::new(Notify::new());
        self.timers.insert(id, notify.clone());

        let timers = self.timers.clone();
        tokio::spawn(async move {
            match mode {
                TimerMode::OneShot => {
                    tokio::select! {
                        _ = tokio::time::sleep(delay) => {
                            callback(id);
                            timers.remove(&id);
                        }
                        _ = notify.notified() => {}
                    }
                }
                TimerMode::Interval => {
                    let mut interval = tokio::time::interval(delay);
                    interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
                    interval.tick().await;
                    loop {
                        tokio::select! {
                            _ = interval.tick() => callback(id),
                            _ = notify.notified() => break,
                        }
                    }
                }
            }
        });

        Ok(id)
    }

    async fn cancel_timer(&self, id: TimerId) -> Result<(), HostApiError> {
        if let Some((_, notify)) = self.timers.remove(&id) {
            notify.notify_one();
        }
        Ok(())
    }

    async fn cancel_all(&self) -> Result<(), HostApiError> {
        let entries: Vec<Arc<Notify>> = self.timers.iter().map(|e| e.value().clone()).collect();
        self.timers.clear();
        for notify in entries {
            notify.notify_one();
        }
        Ok(())
    }
}
