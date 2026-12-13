//! PluginManager — 插件生命周期的统一入口。
//!
//! 管理第三方插件的加载/卸载/安装/崩溃恢复（经 PluginHostManager），
//! 内置组件由 builtin_registry 收集后由调用方（bootstrap）注册。
//! 插件级视图数据（列表/详情/清单）：以 plugins 目录下的清单为安装事实的唯一权威，
//! 按 id 关联运行时注册（未加载时呈现错误态），不经本模块缓存。
//!
//! 注册/解注册通过 PluginRuntimeEvent 广播通道（PM → CM 解耦管道）完成，
//! ConfigManager 处理配置侧（Configurable）+ 转发 ConfigEvent 到 SessionDispatcher。

use parking_lot::{Mutex, RwLock};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tauri::AppHandle;
use tauri::Emitter;
use tokio::sync::oneshot;
use tracing::{error, info, warn};

use zerolaunch_plugin_api::host::PluginSdkConfig;
use zerolaunch_plugin_api::plugin::{PluginKind, PluginMetadata, PluginMode};
use zerolaunch_plugin_host::host_dispatch::HostCallHandler;
use zerolaunch_plugin_host::manager::{
    CrashCallback, PluginHostManager, PluginLoadError, PluginRegistration, PluginRuntimeState,
    RestartCallback,
};
use zerolaunch_plugin_host::PluginInfo;
use zerolaunch_plugin_protocol::Manifest;

use super::host_handler::TauriHostCallHandler;
use super::plugin_info::InstallError;
use super::plugin_installer::validate_plugin_id;
use super::plugin_installer::PluginInstaller;
use crate::core::config::event::{PluginEventSender, PluginRuntimeEvent};
use crate::core::config::manager::ConfigManager;
use crate::core::i18n::I18nManager;
use crate::plugin_framework::builtin_registry;
use crate::plugin_framework::builtin_registry::{CollectedBuiltins, InventoryContext};
use crate::plugin_framework::zlplugin_protocol::ZlpluginProtocolHandler;
use crate::plugin_framework::SessionDispatcher;
use crate::sdk::HostApi;
/// 校验面板形态插件的 UI 契约：声明热键的 Panel 形态插件须有 [ui].panelEntry，
/// 否则唤醒后无法渲染面板 UI。仅告警，不阻断加载。
fn check_panel_ui_contract(plugin_id: &str, metadata: &PluginMetadata, manifest: &Manifest) {
    let has_panel_entry = manifest
        .ui
        .as_ref()
        .and_then(|ui| ui.panel_entry.as_ref())
        .is_some();
    if metadata.mode == PluginMode::Panel && metadata.hotkey.is_some() && !has_panel_entry {
        warn!(
            "插件 {} 为 Panel 形态并声明了热键 {:?}，但 manifest 缺少 [ui].panelEntry，唤醒后无法渲染面板",
            plugin_id, metadata.hotkey
        );
    }
}

/// 删除插件目录；刚退出的子进程在 Windows 上会短暂持有 exe 句柄，
/// 首次失败后等待重试一次，仍失败则返回错误。
/// 参数：dir - 待删除目录。
/// 返回：成功 Ok(())，失败返回错误（消息含首次失败原因）。
async fn remove_dir_with_retry(dir: &Path) -> std::io::Result<()> {
    if let Err(first) = std::fs::remove_dir_all(dir) {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        std::fs::remove_dir_all(dir).map_err(|second| {
            std::io::Error::new(second.kind(), format!("{}（首次: {}）", second, first))
        })?;
    }
    Ok(())
}

/// PluginManager 内部错误类型。
/// 在 commands/ 层通过 From 转换为 BridgeError。
#[derive(Debug)]
pub enum PluginManagerError {
    /// 插件未找到
    PluginNotFound(String),
    /// 文件未找到
    FileNotFound(String),
    /// 不支持的文件格式
    UnsupportedFormat(String),
    /// 同名插件已安装
    AlreadyInstalled(String),
    /// 组件 id 与已注册组件冲突（加载被拒，插件未加载）
    ComponentIdCollision(String),
    /// 常规内部错误
    Internal(String),
}

impl fmt::Display for PluginManagerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PluginManagerError::PluginNotFound(msg) => write!(f, "插件未找到: {}", msg),
            PluginManagerError::FileNotFound(msg) => write!(f, "文件未找到: {}", msg),
            PluginManagerError::UnsupportedFormat(msg) => write!(f, "不支持的文件格式: {}", msg),
            PluginManagerError::AlreadyInstalled(id) => write!(f, "插件已安装: {}", id),
            PluginManagerError::ComponentIdCollision(id) => {
                write!(f, "组件 id 已被其他已注册组件占用: {}", id)
            }
            PluginManagerError::Internal(msg) => write!(f, "插件管理器内部错误: {}", msg),
        }
    }
}

impl std::error::Error for PluginManagerError {}

/// 插件管理器：统一管理内置组件与第三方插件的生命周期与注册编排。
///
/// 所有方法使用 `&self`（内部 RwLock 实现可变性），
/// 与 SessionDispatcher / ConfigManager 的模式一致。
///
/// 不再直接依赖 ConfigManager，通过 PluginRuntimeEvent 广播通道与 CM 通信。
pub struct PluginManager {
    /// PluginRuntimeEvent 通道发送端（PM → CM 解耦管道）
    plugin_event_tx: RwLock<Option<PluginEventSender>>,
    /// HostApi 引用
    host_api: RwLock<Option<Arc<HostApi>>>,
    /// 后端翻译服务（host/i18n.get_locale 与插件翻译目录注册）
    i18n: RwLock<Option<Arc<I18nManager>>>,
    /// PluginHostManager（内部构造，管理子进程生命周期）
    host_manager: RwLock<Option<Arc<PluginHostManager>>>,
    /// 启停命令等待运行时事件落地的通知者（plugin_id → 等待者）。
    /// 事件由 bootstrap 订阅循环串行处理；启停命令在事件发送前登记，
    /// 处理完成后由 `notify_plugin_event_handled` 唤醒，避免紧随其后的
    /// 列表/配置读取看到旧的组件集合。
    registration_waiters: Mutex<HashMap<String, Vec<oneshot::Sender<()>>>>,
}

impl PluginManager {
    /// 创建 PluginManager 实例。
    pub fn new() -> Self {
        Self {
            plugin_event_tx: RwLock::new(None),
            host_api: RwLock::new(None),
            i18n: RwLock::new(None),
            host_manager: RwLock::new(None),
            registration_waiters: Mutex::new(HashMap::new()),
        }
    }

    // ── 依赖注入（在 init_app_state 中各调用一次） ─────────────

    /// 设置 PluginRuntimeEvent 通道发送端。
    pub fn set_plugin_event_tx(&self, tx: PluginEventSender) {
        *self.plugin_event_tx.write() = Some(tx);
    }

    /// 设置 HostApi 引用。
    pub fn set_host_api(&self, api: Arc<HostApi>) {
        *self.host_api.write() = Some(api);
    }

    /// 注入后端翻译服务（bootstrap 在加载第三方插件前调用）。
    pub fn set_i18n_manager(&self, i18n: Arc<I18nManager>) {
        *self.i18n.write() = Some(i18n);
    }

    /// 读取后端翻译服务引用。
    ///
    /// # Panics
    ///
    /// 未注入时 panic：bootstrap 顺序不变式保证 `set_i18n_manager` 先于
    /// 第三方插件加载/卸载路径执行；None 意味着初始化流程被破坏。
    fn i18n_manager(&self) -> Arc<I18nManager> {
        self.i18n
            .read()
            .as_ref()
            .cloned()
            .expect("i18n manager 必须在加载第三方插件前注入（bootstrap 顺序不变式）")
    }

    /// 初始化 PluginHostManager（PluginManager 内部构造，不从外部注入）。
    /// 子目录命名（plugins / plugin-data / plugin-logs）是 PluginManager 的内部实现细节，
    /// 调用方只需提供 app_data_dir。
    /// `builtin_component_ids` 为 plugin-host 冲突预检数据源：由调用方在 init_builtins
    /// 完成后从 CollectedBuiltins 提取传入（内置组件集合启动后稳定，注入一次即可）。
    pub fn init_host_manager(&self, app_data_dir: &Path, builtin_component_ids: HashSet<String>) {
        let plugins_dir = app_data_dir.join("plugins");
        let plugin_data_dir = app_data_dir.join("plugin-data");
        let plugin_log_dir = app_data_dir.join("plugin-logs");
        let hm = PluginHostManager::new(plugins_dir, plugin_data_dir, plugin_log_dir);
        hm.set_builtin_component_ids(builtin_component_ids);
        // 启动期全量扫描已在 new() 内完成；此处启动目录监听，之后读接口只读内存快照
        // （监听失败只降级为「动作后刷新」的最终一致，不阻断启动）。
        if let Err(e) = hm.start_installed_watcher() {
            warn!("插件目录监听启动失败，安装事实将只在安装/卸载/重载后刷新: {e}");
        }
        *self.host_manager.write() = Some(hm);
    }

    // ── 内部访问器 ──────────────────────────────────────────────

    pub(crate) fn plugin_event_tx(&self) -> PluginEventSender {
        self.plugin_event_tx
            .read()
            .as_ref()
            .cloned()
            .expect("PluginEventSender not set in PluginManager")
    }

    fn host_api(&self) -> Arc<HostApi> {
        self.host_api
            .read()
            .as_ref()
            .cloned()
            .expect("HostApi not set in PluginManager")
    }

    pub(crate) fn host_manager(&self) -> Arc<PluginHostManager> {
        self.host_manager
            .read()
            .as_ref()
            .cloned()
            .expect("PluginHostManager not set in PluginManager")
    }

    /// 登记一次插件运行时事件完成通知。
    ///
    /// 调用方必须在广播 PluginLoaded/PluginUnloaded 之前登记；bootstrap 的
    /// ConfigEvent 订阅循环在 ConfigManager 转发且 Dispatcher 更新完组件后调用
    /// `notify_plugin_event_handled` 唤醒。
    /// 返回：等待用的 oneshot 接收端。
    fn register_event_waiter(&self, plugin_id: &str) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        self.registration_waiters
            .lock()
            .entry(plugin_id.to_string())
            .or_default()
            .push(tx);
        rx
    }

    /// 通知某插件的 PluginLoaded/PluginUnloaded 已被 ConfigManager 处理完毕。
    ///
    /// 仅由 bootstrap 的 PluginRuntimeEvent 订阅循环调用；唤醒后清空该插件的等待者。
    pub fn notify_plugin_event_handled(&self, plugin_id: &str) {
        let waiters = self.registration_waiters.lock().remove(plugin_id);
        if let Some(waiters) = waiters {
            for waiter in waiters {
                let _ = waiter.send(());
            }
        }
    }

    /// 等待插件运行时事件落地；超时返回 false（避免订阅循环异常时命令永久挂起）。
    async fn wait_event_handled(&self, plugin_id: &str, rx: oneshot::Receiver<()>) -> bool {
        // 超时上限按插件加载/注册的最长正常耗时估计；超时由调用方决定是否视为失败。
        const EVENT_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
        match tokio::time::timeout(EVENT_WAIT_TIMEOUT, rx).await {
            Ok(Ok(())) => true,
            _ => {
                warn!("等待插件 {} 的运行时事件处理超时", plugin_id);
                false
            }
        }
    }

    // ── 初始化 API ──────────────────────────────────────────────

    /// 收集所有内置组件（inventory 自动发现）。
    ///
    /// 参数 `session_dispatcher` 用于传递给 InventoryContext，供需要 SessionDispatcher 的组件工厂使用。
    /// 返回 `CollectedBuiltins`，调用方负责将各部分注册到 ConfigManager / SessionDispatcher，
    /// 并从中提取内置组件 id 集合传给 init_host_manager（plugin-host 冲突预检数据源）。
    pub(crate) fn init_builtins(
        &self,
        session_dispatcher: Arc<SessionDispatcher>,
    ) -> CollectedBuiltins {
        let host_api = self.host_api();
        let ctx = InventoryContext::new(host_api.clone(), session_dispatcher);
        builtin_registry::collect_all_builtin_entries(&ctx)
    }

    // ── 查询 API ────────────────────────────────────────────────

    /// 内置插件条目：以 PluginMetadata 为插件级数据源（插件管理页实体是插件而非组件），
    /// state 恒为 Running（内置编译在程序内运行），种类由 kind 字段表达，组件 id 即插件 id。
    pub fn builtin_plugin_info(&self, meta: &PluginMetadata, cm: &ConfigManager) -> PluginInfo {
        PluginInfo::from_metadata(meta, PluginRuntimeState::Running, cm.is_enabled(&meta.id))
    }

    /// 单个插件条目（详情用）：内置直接构造，第三方经已安装解析后关联运行态。
    ///
    /// 调用方已持有 metadata（registry.get），此处不重复查询；
    /// priority 由构造方统一取插件声明优先级（内置 meta.priority / 第三方插件级元数据）。
    pub fn plugin_info(
        &self,
        plugin_id: &str,
        meta: &PluginMetadata,
        cm: &ConfigManager,
    ) -> Option<PluginInfo> {
        if meta.kind == PluginKind::Builtin {
            return Some(self.builtin_plugin_info(meta, cm));
        }
        let hm = self.host_manager();
        hm.installed(plugin_id)
            .map(|installed| hm.to_info(&installed, |id| cm.is_enabled(id)))
    }

    /// 插件统一列表（IPC / CLI 共用）：内置条目 + 已安装第三方插件。
    ///
    /// 第三方条目的安装事实来自磁盘清单，运行态按 id 关联（未加载即 error 态）。
    /// priority 统一为插件声明优先级（PluginMetadata.priority），内置由代码构造为
    /// Builtin，第三方由 plugin-host 加载时强制为 ThirdParty。
    pub fn list_plugins(
        &self,
        cm: &ConfigManager,
        dispatcher: &SessionDispatcher,
    ) -> Vec<PluginInfo> {
        // 内置条目先入表：内置 id 由编译期确定，同 id 时优先于磁盘上的第三方目录。
        let mut list: Vec<PluginInfo> = dispatcher
            .plugin_registry()
            .get_all_metadata()
            .into_iter()
            .filter(|meta| meta.kind == PluginKind::Builtin)
            .map(|meta| self.builtin_plugin_info(&meta, cm))
            .collect();

        // 第三方：安装事实的唯一权威是磁盘清单（内存快照），运行态按 id 关联；
        // 未加载（启动/重载失败）的条目照常出现，状态为 error。
        // 快照由启动扫描与目录监听维护，此处只读内存，不扫盘。
        let hm = self.host_manager();
        for installed in hm.installed_snapshot() {
            if list.iter().any(|i| i.plugin_id == installed.metadata.id) {
                continue;
            }
            list.push(hm.to_info(&installed, |id| cm.is_enabled(id)));
        }
        list.sort_by_key(|p| (p.priority, p.plugin_id.clone()));
        list
    }

    /// 已安装插件的插件级元数据（已加载取注册快照，未加载由内存安装快照派生）。
    /// 参数：plugin_id - 插件 id。
    /// 返回：元数据；未安装或清单不可解析时返回 None。
    pub fn installed_metadata(&self, plugin_id: &str) -> Option<PluginMetadata> {
        self.host_manager()
            .installed(plugin_id)
            .map(|installed| installed.metadata.clone())
    }

    /// 返回插件安装根目录。
    pub fn plugins_dir(&self) -> PathBuf {
        self.host_manager().plugins_dir().to_path_buf()
    }

    /// 获取第三方插件的完整 manifest（运行中取注册快照，未加载取内存安装快照）。
    pub fn get_manifest(&self, plugin_id: &str) -> Option<Manifest> {
        self.host_manager()
            .installed(plugin_id)
            .map(|installed| installed.manifest.clone())
    }

    /// 获取第三方插件的日志文件最近 N 行。
    pub fn get_logs(
        &self,
        plugin_id: &str,
        tail_lines: usize,
    ) -> Result<Vec<String>, PluginManagerError> {
        // 入口边界校验：plugin_id 拼接进日志路径，未经校验可读任意 .log 文件。
        validate_plugin_id(plugin_id).map_err(|e| PluginManagerError::Internal(e.to_string()))?;
        let hm = self.host_manager();
        let log_file = hm.log_dir_root.join(format!("{}.log", plugin_id));
        // 日志目录边界复核（canonicalize 防符号链接逃逸）。
        if log_file.exists() {
            let canonical = log_file.canonicalize().map_err(|e| {
                PluginManagerError::Internal(format!("Cannot resolve log file: {}", e))
            })?;
            let log_root = hm.log_dir_root.canonicalize().map_err(|e| {
                PluginManagerError::Internal(format!("Cannot resolve log dir: {}", e))
            })?;
            if !canonical.starts_with(&log_root) {
                return Err(PluginManagerError::Internal(format!(
                    "日志文件超出日志目录，拒绝读取: {}",
                    canonical.display()
                )));
            }
        }

        let mut file = match std::fs::File::open(&log_file) {
            Ok(f) => f,
            Err(_) => return Ok(Vec::new()),
        };

        let file_size = file
            .metadata()
            .map_err(|e| PluginManagerError::Internal(e.to_string()))?
            .len();
        if file_size == 0 {
            return Ok(Vec::new());
        }

        // 从文件末尾读取最多 64KB，提取最后 tail_lines 行
        let tail_size = (64 * 1024).min(file_size);
        let mut buf = vec![0u8; tail_size as usize];
        file.seek(SeekFrom::End(-(tail_size as i64)))
            .map_err(|e| PluginManagerError::Internal(e.to_string()))?;
        file.read_exact(&mut buf)
            .map_err(|e| PluginManagerError::Internal(e.to_string()))?;

        let content = String::from_utf8_lossy(&buf);
        let lines: Vec<&str> = if tail_size < file_size {
            // 未从文件开头读取，跳过第一个不完整的行
            match content.find('\n') {
                Some(pos) => content[pos + 1..].lines().collect(),
                None => return Ok(vec![content.to_string()]),
            }
        } else {
            content.lines().collect()
        };

        let start = if lines.len() > tail_lines {
            lines.len() - tail_lines
        } else {
            0
        };
        Ok(lines[start..].iter().map(|s| s.to_string()).collect())
    }

    // ── zlplugin:// 协议处理 ────────────────────────────────────

    /// 处理第三方插件资源协议请求，返回 (文件字节, MIME 类型)。
    ///
    /// URI 格式：`http://zlplugin.localhost/<plugin-id>/ui/<sub-path>`
    pub fn handle_zlplugin_uri(
        &self,
        uri: &str,
    ) -> Result<(Vec<u8>, String), Box<dyn std::error::Error>> {
        let handler = ZlpluginProtocolHandler::new(self.plugins_dir());
        handler.handle(uri)
    }

    // ── 第三方插件生命周期方法 ─────────────────────────────────

    /// 从 .zip 文件或目录安装插件。
    /// 成功时发送 `plugin-installed` 事件。
    ///
    /// `overwrite=true` 时若同名插件已安装，先卸载旧版本（含子进程）再覆盖安装，
    /// 供「已安装 → 再安装 → 确认覆盖」流程使用；否则已安装直接返回 AlreadyInstalled。
    pub async fn install(
        &self,
        source_path: &Path,
        overwrite: bool,
        cm: &ConfigManager,
        app_handle: Arc<AppHandle>,
    ) -> Result<PluginInfo, PluginManagerError> {
        if !source_path.exists() {
            return Err(PluginManagerError::FileNotFound(format!(
                "File not found: {}",
                source_path.display()
            )));
        }

        // 安装判定以包内清单 id 为准（目录名可异于 id）。
        let plugin_id = self
            .installer()
            .plugin_id_of(source_path)
            .map_err(install_error_to_manager)?;

        // 安装判定前先刷新安装快照：手动放置/刚拷贝进来的目录不依赖监听线程的延迟。
        self.host_manager().refresh_installed();

        // 目录解析：清单可解析时直接移出安装目录；清单损坏（解析不出 id）时退回
        // 默认目录名，按目录是否存在判定，保证覆盖安装仍能清掉残坏目录。
        let (old_dir, is_installed) = match self.host_manager().installed(&plugin_id) {
            Some(installed) => (installed.dir.clone(), true),
            None => {
                let default_dir = self.plugins_dir().join(&plugin_id);
                let exists = default_dir.exists();
                (default_dir, exists)
            }
        };

        // 覆盖安装：先卸载旧版本（停进程 + 删目录）。
        // 顺序与 uninstall 一致：先广播 PluginUnloaded 解注册 CM/SR，再 unload 子进程，
        // 最后删目录，避免运行中文件句柄占用删除失败。
        // 未覆盖且已安装（含手动放置的异名目录）：回 ALREADY_INSTALLED 供前端走覆盖确认。
        if overwrite {
            if is_installed {
                info!("Overwriting plugin {}", plugin_id);
                let hm = self.host_manager();
                if let Some(adapters) = hm.plugins.get(&plugin_id).map(|a| a.clone()) {
                    self.plugin_event_tx()
                        .send(PluginRuntimeEvent::PluginUnloaded(adapters))
                        .ok();
                }
                if let Err(e) = hm.unload(&plugin_id).await {
                    error!("Unload during overwrite failed: {}", e);
                }
                if old_dir.exists() {
                    remove_dir_with_retry(&old_dir).await.map_err(|e| {
                        PluginManagerError::Internal(format!(
                            "Cannot remove old plugin dir before overwrite: {}",
                            e
                        ))
                    })?;
                }
                self.i18n_manager().unregister_plugin_catalog(&plugin_id);
                self.host_api().unregister(&plugin_id);
            }
        } else if is_installed {
            return Err(PluginManagerError::AlreadyInstalled(plugin_id));
        }

        let plugins_dir = self.plugins_dir();
        std::fs::create_dir_all(&plugins_dir)
            .map_err(|e| PluginManagerError::Internal(e.to_string()))?;

        let installed_dir = if source_path.is_dir() {
            self.installer()
                .install_from_dir(source_path)
                .map_err(install_error_to_manager)?
        } else if source_path.extension().map(|e| e == "zip").unwrap_or(false) {
            self.installer()
                .install_from_zip(source_path)
                .map_err(install_error_to_manager)?
        } else {
            return Err(PluginManagerError::UnsupportedFormat(
                "Unsupported file format. Use .zip or directory.".to_string(),
            ));
        };

        if let Err(e) = self
            .load_single_plugin(&installed_dir, app_handle.clone())
            .await
        {
            // 回滚：加载失败（如组件 id 冲突）时先卸载已启动的子进程（停进程 +
            // 清注册表），再删除已落盘的插件目录，避免进程残留 + Windows 文件句柄
            // 占用导致删除失败、UI 不可见、每次启动重试加载的残留目录。
            // 进程退出后文件句柄可能延迟释放（Windows），重试一次仍失败则告警。
            let plugin_id = self.installer().plugin_id_of(&installed_dir).ok();
            if let Some(id) = plugin_id {
                // 回滚清理：unload 内部已尽力停进程，失败仅记录日志
                let _ = self.host_manager().unload(&id).await;
            }
            if let Err(rm_err) = remove_dir_with_retry(&installed_dir).await {
                warn!(
                    "安装失败后清理插件目录失败: {}（目录: {}）",
                    rm_err,
                    installed_dir.display()
                );
            }
            return Err(e);
        }

        let manifest_bytes =
            std::fs::read_to_string(installed_dir.join("manifest.toml")).map_err(|e| {
                PluginManagerError::Internal(format!(
                    "Failed to read manifest after install: {}",
                    e
                ))
            })?;
        let manifest: Manifest = toml::from_str(&manifest_bytes).map_err(|e| {
            PluginManagerError::Internal(format!("Failed to parse manifest: {}", e))
        })?;
        let plugin_id = &manifest.plugin.id;
        let hm = self.host_manager();
        let adapters = hm.plugins.get(plugin_id).ok_or_else(|| {
            PluginManagerError::PluginNotFound(format!(
                "Plugin not found after load: {}",
                plugin_id
            ))
        })?;

        check_panel_ui_contract(plugin_id, &adapters.metadata, &adapters.manifest);
        let metadata = adapters.metadata.clone();
        drop(adapters);

        // 安装成功 = 文件落盘 + 子进程加载验证通过
        info!("Installed plugin {}", plugin_id);
        // 落盘事实立即反映到安装快照（列表/详情等紧随其后的 IPC 不必等监听线程）。
        hm.refresh_installed();

        // 返回值与列表/详情同源（统一视图）：不在此另算 enabled。
        self.plugin_info(plugin_id, &metadata, cm).ok_or_else(|| {
            PluginManagerError::PluginNotFound(format!(
                "Plugin not found after install: {plugin_id}"
            ))
        })
    }

    /// 读取待安装插件包（.zip 或插件目录）的 manifest，不执行安装。
    /// 供安装确认页预检展示；入口校验（存在性/格式）与 install 同口径。
    pub fn inspect_package(&self, source_path: &Path) -> Result<Manifest, PluginManagerError> {
        if !source_path.exists() {
            return Err(PluginManagerError::FileNotFound(format!(
                "File not found: {}",
                source_path.display()
            )));
        }
        if !source_path.is_dir() && !source_path.extension().map(|e| e == "zip").unwrap_or(false) {
            return Err(PluginManagerError::UnsupportedFormat(
                "Unsupported file format. Use .zip or directory.".to_string(),
            ));
        }
        self.installer()
            .read_package_manifest(source_path)
            .map_err(install_error_to_manager)
    }

    /// 重载第三方插件。
    /// 成功时发送 `plugin-installed` 事件。
    pub async fn reload(
        &self,
        plugin_id: &str,
        app_handle: Arc<AppHandle>,
    ) -> Result<(), PluginManagerError> {
        info!("Reloading plugin: {}", plugin_id);
        // 入口边界校验：plugin_id 来自前端命令参数，未经校验的 id 会传入
        // load_single_plugin 的目录拼装。
        validate_plugin_id(plugin_id).map_err(|e| PluginManagerError::Internal(e.to_string()))?;

        let hm = self.host_manager();
        // 重载同时是「启动失败后的重试」入口：先刷新快照，避免目录被手动修好后
        // 仍按旧快照报 PluginNotFound。
        hm.refresh_installed();
        let plugin = hm.installed(plugin_id).ok_or_else(|| {
            PluginManagerError::PluginNotFound(format!("Plugin not found: {}", plugin_id))
        })?;

        // 已加载则先解注册并停进程；未加载（启动失败/放弃重启）直接重试加载。
        if let Some(adapters) = hm.plugins.get(plugin_id).map(|a| a.clone()) {
            self.plugin_event_tx()
                .send(PluginRuntimeEvent::PluginUnloaded(adapters))
                .ok();
            if let Err(e) = hm.unload(plugin_id).await {
                error!("Unload during reload failed: {}", e);
            }
        }

        // 预检数据源为 plugin-host 内部（已加载插件 + 内置组件），
        // unload 已移除自身组件，无需豁免集。
        self.load_single_plugin(&plugin.dir, app_handle)
            .await
            .map_err(|e| match e {
                PluginManagerError::ComponentIdCollision(id) => {
                    PluginManagerError::ComponentIdCollision(id)
                }
                other => PluginManagerError::Internal(format!("Reload failed: {}", other)),
            })?;

        info!("Plugin {} reloaded successfully", plugin_id);
        Ok(())
    }

    /// 启动已安装的第三方插件（停用后重新启用）。
    ///
    /// 与安装/启动加载共用 `load_single_plugin`；已加载时幂等返回。
    /// 返回：加载并完成组件注册后 Ok；未安装或加载失败返回错误。
    pub async fn start_plugin(
        &self,
        plugin_id: &str,
        app_handle: Arc<AppHandle>,
    ) -> Result<(), PluginManagerError> {
        validate_plugin_id(plugin_id).map_err(|e| PluginManagerError::Internal(e.to_string()))?;
        let hm = self.host_manager();
        if hm.plugins.contains_key(plugin_id) {
            return Ok(());
        }
        hm.refresh_installed();
        let plugin = hm.installed(plugin_id).ok_or_else(|| {
            PluginManagerError::PluginNotFound(format!("Plugin not found: {}", plugin_id))
        })?;
        // 先登记等待者再加载：PluginLoaded 在 load_single_plugin 内广播，
        // 等 ConfigManager 完成组件注册后再返回，调用方随后的配置写入才可见。
        let waiter = self.register_event_waiter(plugin_id);
        self.load_single_plugin(&plugin.dir, app_handle).await?;
        if !self.wait_event_handled(plugin_id, waiter).await {
            return Err(PluginManagerError::Internal(format!(
                "插件 {} 加载后注册等待超时",
                plugin_id
            )));
        }
        info!("Plugin {} started", plugin_id);
        Ok(())
    }

    /// 停止第三方插件进程：解注册运行时组件、关闭子进程并清理宿主句柄。
    ///
    /// 保留安装目录、配置与诊断日志（与 uninstall 区分）；未加载时幂等返回。
    /// 返回：事件落地后 Ok；插件 id 非法返回错误。
    pub async fn stop_plugin(&self, plugin_id: &str) -> Result<(), PluginManagerError> {
        validate_plugin_id(plugin_id).map_err(|e| PluginManagerError::Internal(e.to_string()))?;
        let hm = self.host_manager();
        let Some(adapters) = hm.plugins.get(plugin_id).map(|a| a.clone()) else {
            return Ok(());
        };
        // 先登记等待者再广播解注册：等 ConfigManager 摘除组件后再返回，
        // 避免调用方紧随其后的列表/配置读取看到已停止插件的残留组件。
        let waiter = self.register_event_waiter(plugin_id);
        self.plugin_event_tx()
            .send(PluginRuntimeEvent::PluginUnloaded(adapters))
            .ok();
        hm.stop(plugin_id).await;
        self.i18n_manager().unregister_plugin_catalog(plugin_id);
        self.host_api().unregister(plugin_id);
        // 超时只降级告警：进程已停止，组件解注册最终由事件到达完成。
        let _ = self.wait_event_handled(plugin_id, waiter).await;
        info!("Plugin {} stopped", plugin_id);
        Ok(())
    }

    /// 卸载第三方插件。
    /// 成功时发送 `plugin-uninstalled` 事件。
    pub async fn uninstall(
        &self,
        plugin_id: &str,
        app_handle: Arc<AppHandle>,
    ) -> Result<(), PluginManagerError> {
        // 入口边界校验：plugin_id 来自前端命令参数，未经校验的 id 会让
        // 下方 join/remove_dir_all 逃出 plugins_dir（任意目录删除）。
        validate_plugin_id(plugin_id).map_err(|e| PluginManagerError::Internal(e.to_string()))?;

        let hm = self.host_manager();

        // 安装目录统一由清单解析（运行中取注册快照、未加载取内存安装快照），
        // 不依赖目录名 == plugin_id 的隐式契约，也不盲删同名目录。
        // 先刷新快照：刚手动拷贝进来、监听尚未投递的目录也能直接卸载。
        hm.refresh_installed();
        let plugin = hm.installed(plugin_id).ok_or_else(|| {
            PluginManagerError::PluginNotFound(format!("Plugin not found: {}", plugin_id))
        })?;
        let plugin_dir = plugin.dir.clone();
        // 目录边界复核：canonicalize 后必须位于 plugins_dir 内（覆盖手动放置的
        // 异名目录也在此保护内）。
        if plugin_dir.exists() {
            let canonical = plugin_dir.canonicalize().map_err(|e| {
                PluginManagerError::Internal(format!("Cannot resolve plugin dir: {}", e))
            })?;
            let plugins_root = hm.plugins_dir().canonicalize().map_err(|e| {
                PluginManagerError::Internal(format!("Cannot resolve plugins dir: {}", e))
            })?;
            if !canonical.starts_with(&plugins_root) {
                return Err(PluginManagerError::Internal(format!(
                    "插件目录超出安装根目录，拒绝删除: {}",
                    canonical.display()
                )));
            }
        }

        if let Some(adapters) = hm.plugins.get(plugin_id) {
            let adapters = adapters.clone();
            self.plugin_event_tx()
                .send(PluginRuntimeEvent::PluginUnloaded(adapters))
                .ok();
        }

        if let Err(e) = hm.unload(plugin_id).await {
            error!("Unload during uninstall failed: {}", e);
        }

        if plugin_dir.exists() {
            remove_dir_with_retry(&plugin_dir).await.map_err(|e| {
                PluginManagerError::Internal(format!("Cannot remove plugin dir: {}", e))
            })?;
        }

        // 目录已删除：立即刷新快照，插件管理中紧随其后的列表/详情不再出现该条目。
        hm.refresh_installed();

        self.i18n_manager().unregister_plugin_catalog(plugin_id);

        self.host_api().unregister(plugin_id);

        let _ = app_handle.emit(
            "plugin-uninstalled",
            serde_json::json!({
                "pluginId": plugin_id,
            }),
        );

        info!("Plugin {} uninstalled successfully", plugin_id);
        Ok(())
    }

    /// 关闭全部第三方插件子进程（应用退出清理）。
    ///
    /// 退出钩子由调用方在进入本方法前经 `Plugin::on_shutdown` 统一执行；
    /// 本方法只关闭进程并清空登记，不删除诊断日志，也不重复发送钩子。
    pub async fn shutdown_all(&self) {
        self.host_manager().shutdown_all().await;
    }

    /// 扫描并加载所有第三方插件。
    ///
    /// 每个插件的注册通过 PluginRuntimeEvent 广播通道（PM → CM）完成，
    /// CM 收到后注册 Configurable 并转发 ConfigEvent 到 SessionDispatcher。
    /// 参数：app_handle - 加载期事件发射；is_enabled - 插件级启用态谓词。
    ///       已禁用的第三方插件跳过加载（停用即停进程，启用时由 start_plugin 拉起）。
    pub async fn load_all_third_party(
        &self,
        app_handle: Arc<AppHandle>,
        is_enabled: impl Fn(&str) -> bool + Send + Sync,
    ) {
        let installed = self.host_manager().installed_snapshot();

        if installed.is_empty() {
            info!(
                "No third-party plugins found in {}",
                self.plugins_dir().display()
            );
            return;
        }

        info!("Found {} third-party plugin(s)", installed.len());

        for plugin in installed {
            let metadata = &plugin.metadata;
            if !is_enabled(&metadata.id) {
                info!("第三方插件 {} 已禁用，跳过加载", metadata.id);
                continue;
            }
            if let Err(e) = self
                .load_single_plugin(&plugin.dir, app_handle.clone())
                .await
            {
                error!("Failed to load plugin from {}: {}", plugin.dir.display(), e);
            }
        }
    }

    // ── 内部：第三方插件加载 ─────────────────────────────────────

    /// 加载单个第三方插件。
    ///
    /// 通过 PluginRuntimeEvent::PluginLoaded 广播通知 CM：
    /// CM 收到后注册 Configurable + 转发 ConfigEvent::PluginRegistered 到 SR。
    /// 崩溃即解注册回调（on_crash）在崩溃发生时以旧注册包解注册 CM/SR 并清理 HostApi。
    /// 成功时发送 `plugin-installed` Tauri 事件。
    async fn load_single_plugin(
        &self,
        plugin_dir: &Path,
        app_handle: Arc<AppHandle>,
    ) -> Result<(), PluginManagerError> {
        let host_manager = self.host_manager();
        let host_api = self.host_api();

        let manifest_path = plugin_dir.join("manifest.toml");
        let manifest_bytes = std::fs::read_to_string(&manifest_path)
            .map_err(|e| PluginManagerError::Internal(format!("read manifest: {}", e)))?;
        let manifest: Manifest = toml::from_str(&manifest_bytes)
            .map_err(|e| PluginManagerError::Internal(format!("parse manifest: {}", e)))?;
        let plugin_id = manifest.plugin.id.clone();

        // 重新加载/重复加载时先移除旧 catalog，避免残留
        self.i18n_manager().unregister_plugin_catalog(&plugin_id);

        let _handle = host_api.register(&plugin_id, PluginSdkConfig::default());

        let handler: Arc<dyn HostCallHandler> = Arc::new(TauriHostCallHandler::new(
            host_api.clone(),
            plugin_id.clone(),
            Some(app_handle.clone()),
            self.i18n_manager(),
        ));

        let on_restart = self.make_restart_callback(plugin_id.clone());
        let on_crash = self.make_crash_callback(plugin_id.clone());

        let registered = host_manager
            .load(
                plugin_dir,
                handler,
                on_restart,
                on_crash,
                0, // 初次加载，无先前重启记录
                &self.i18n_manager().current_language(),
            )
            .await
            .map_err(|e| match e {
                PluginLoadError::ComponentIdCollision { component_id, .. } => {
                    PluginManagerError::ComponentIdCollision(component_id)
                }
                other => PluginManagerError::Internal(format!("plugin-host load: {}", other)),
            })?;

        if let Err(e) = self
            .plugin_event_tx()
            .send(PluginRuntimeEvent::PluginLoaded(registered.clone()))
        {
            error!("广播 PluginLoaded 失败（无接收者？）: {}", e);
        }

        // 注册插件翻译目录（<plugin_dir>/i18n/<lang>.json），供前端经 IPC 合并
        self.i18n_manager()
            .register_plugin_catalog(&plugin_id, plugin_dir);

        check_panel_ui_contract(&plugin_id, &registered.metadata, &registered.manifest);

        info!("Loaded third-party plugin: {}", plugin_id);

        let _ = app_handle.emit(
            "plugin-installed",
            serde_json::json!({
                "pluginId": plugin_id,
                "name": manifest.plugin.name,
                "version": manifest.plugin.version,
            }),
        );

        Ok(())
    }

    // ── 崩溃恢复 ───────────────────────────────────────────────

    /// 为崩溃恢复场景构建 restart 回调。
    ///
    /// 返回的闭包接收 `PluginRegistration` 并返回一个 future，
    /// watchdog 会 `.await` 该 future 以完成重新注册。
    /// 通过 PluginRuntimeEvent 管道通知 CM 解注册旧组件 + 注册新组件。
    /// 为崩溃恢复场景构建 restart 回调。
    ///
    /// 返回的闭包接收重启后的 `PluginRegistration` 并返回一个 future，
    /// watchdog 会 `.await` 该 future 以完成重新注册。
    /// 旧组件已在崩溃处理第一步经 on_crash 解注册，此处只注册新组件。
    fn make_restart_callback(&self, plugin_id: String) -> RestartCallback {
        let tx = self.plugin_event_tx();

        Arc::new(move |new_adapters: PluginRegistration| {
            let tx = tx.clone();
            let pid = plugin_id.clone();

            Box::pin(async move {
                tx.send(PluginRuntimeEvent::PluginLoaded(new_adapters.clone()))
                    .ok();
                info!(
                    "Restarted third-party plugin: {} (adapters re-registered)",
                    pid
                );
            })
        })
    }

    /// 为崩溃恢复构建「崩溃即解注册」回调。
    ///
    /// 崩溃处理第一步以旧注册包调用：解注册 CM/SR 组件（PluginUnloaded 事件）
    /// 并清理 HostApi 句柄。无论后续重启成败，组件都不再残留。
    fn make_crash_callback(&self, plugin_id: String) -> CrashCallback {
        let tx = self.plugin_event_tx();
        let host_api = self.host_api();
        let host_manager = self.host_manager();
        let i18n = self.i18n_manager();

        Arc::new(move |prev: PluginRegistration| {
            tx.send(PluginRuntimeEvent::PluginUnloaded(prev)).ok();
            host_api.unregister(&plugin_id);
            // 崩溃时同步最新语言到重启上下文：崩溃重启的 initialize 握手
            // 携带实时 locale（而非首次加载时的快照）。
            host_manager.update_locale(&plugin_id, &i18n.current_language());
            info!(
                "Plugin {} crashed — stale components unregistered",
                plugin_id
            );
        })
    }

    // ── 安装器（委托至 PluginInstaller） ────────────────────────────

    /// 返回一个临时安装器实例（创建轻量，每次从 PluginManager 的 plugins_dir 新鲜构造）。
    fn installer(&self) -> PluginInstaller {
        PluginInstaller::new(self.plugins_dir())
    }
}

/// 将安装器错误转换为 PluginManagerError，保留「已安装」语义供 IPC 层区分。
fn install_error_to_manager(e: InstallError) -> PluginManagerError {
    match e {
        InstallError::AlreadyInstalled(id) => PluginManagerError::AlreadyInstalled(id),
        other => PluginManagerError::Internal(other.to_string()),
    }
}

impl Default for PluginManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试用最小合法清单（[plugin] 必填字段 + components.provides）。
    const SAMPLE_MANIFEST: &str = r#"
[plugin]
id = "com.example.sample"
name = "Sample Plugin"
version = "1.2.3"
description = "未加载插件的列表测试"
author = "tester"
mode = "inline"
triggerKeywords = []
supportedOs = ["windows"]
priority = 100

[components]
provides = ["data_source"]
"#;

    /// 准备一个 plugins 目录，内含「目录名异于插件 id」的已安装插件。
    fn manager_with_installed_plugin() -> (PluginManager, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let pm = PluginManager::new();
        pm.init_host_manager(dir.path(), HashSet::new());
        let plugin_dir = dir.path().join("plugins").join("manually-placed-dir");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::write(plugin_dir.join("manifest.toml"), SAMPLE_MANIFEST).unwrap();
        (pm, dir)
    }

    /// 已安装但未加载的插件必须以 error 态出现在列表：安装事实来自磁盘清单，
    /// 若列表只取运行时注册，加载失败的插件就会从 UI 消失且无卸载入口。
    /// 启用态取配置源（无配置条目时按默认启用），不因未加载而伪报禁用。
    #[test]
    fn lists_installed_plugin_that_is_not_loaded() {
        let (pm, dir) = manager_with_installed_plugin();
        let cm = ConfigManager::new(dir.path().join("config"));

        let hm = pm.host_manager();
        // 快照在启动时扫描一次；测试在 init 之后才落盘目录，故显式刷新（与安装链路口径一致）。
        hm.refresh_installed();
        let installed = hm.installed_snapshot();
        assert_eq!(installed.len(), 1);
        let info = hm.to_info(&installed[0], |id| cm.is_enabled(id));

        assert_eq!(info.plugin_id, "com.example.sample");
        assert_eq!(info.name, "Sample Plugin");
        assert_eq!(info.state, PluginRuntimeState::Error);
        assert!(info.enabled, "启用态取配置源，加载失败不改变启用事实");
    }

    /// 单插件解析以清单 id 为准（目录名可异于 id）；未安装返回 None。
    #[test]
    fn resolves_installed_plugin_by_manifest_id() {
        let (pm, _dir) = manager_with_installed_plugin();

        let hm = pm.host_manager();
        // 读接口不扫盘：先刷新安装快照（启动扫描发生在目录落盘之前）。
        hm.refresh_installed();
        let plugin = hm.installed("com.example.sample").unwrap();
        assert_eq!(plugin.metadata.id, "com.example.sample");
        assert_eq!(plugin.dir.file_name().unwrap(), "manually-placed-dir");
        assert!(hm.installed("com.example.other").is_none());
    }
}
