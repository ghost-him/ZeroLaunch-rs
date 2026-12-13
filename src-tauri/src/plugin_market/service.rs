//! 市场业务协调：缓存决策、安装/预检编排与暂存管理。
//!
//! 组合 `GitHubMarketClient`（网络/解析）、[`cache`]（展示数据落盘）与
//! `PluginManager`（安装/解析）；命令层只做参数解包、trace_id 与错误映射。

use super::cache;
use super::{GitHubMarketClient, MarketCardMeta, MarketError, MarketRepo};
use crate::core::config::ConfigManager;
use crate::core::storage::{HostStorage, StorageArea};
use crate::plugin_framework::plugin_manager::{PluginManager, PluginManagerError};
use std::path::PathBuf;
use std::sync::Arc;
use tauri::AppHandle;
use zerolaunch_plugin_host::PluginInfo;
use zerolaunch_plugin_protocol::Manifest;

/// 列表缓存域：`<AppDataDir>/cache/market/market-list/`。
const LIST_CACHE_DOMAIN: &str = "market-list";
/// 列表缓存键：整个列表一个文件。
const LIST_CACHE_KEY: &str = "index.json";
/// 卡片元数据缓存域：`<AppDataDir>/cache/market/market-meta/`。
const META_CACHE_DOMAIN: &str = "market-meta";

/// 市场协调错误：网络/解析、安装与暂存失败的统一出口。
#[derive(Debug, thiserror::Error)]
pub enum MarketServiceError {
    /// 网络/解析链路错误。
    #[error(transparent)]
    Market(#[from] MarketError),
    /// 插件安装或包解析错误。
    #[error(transparent)]
    Install(#[from] PluginManagerError),
    /// 插件包文件名不合法，无法安全用作缓存路径。
    #[error("插件包文件名不合法: {0}")]
    InvalidPackage(String),
    /// 暂存文件读写失败。
    #[error("{0}")]
    Staging(String),
}

/// 市场列表响应 —— 仓库列表 + 数据年龄 + 本次刷新失败原因（跨 IPC 序列化，前端
/// `MarketListResult` 一一对应）。
///
/// 列表可能来自 24h 磁盘缓存，故新鲜度必须随数据一并下发：前端据 `fetchedAt`
/// 展示最后更新时间，据 `staleReason` 提示当前展示的是旧数据（限流/断网回落）。
#[derive(Debug, Clone, serde::Serialize)]
pub struct MarketListResult {
    /// 仓库列表（实时抓取或磁盘缓存）。
    #[serde(rename = "repos")]
    pub repos: Vec<MarketRepo>,
    /// 数据抓取时刻（unix 秒）：实时抓取为当前时间，回落缓存时为缓存写入时刻。
    #[serde(rename = "fetchedAt")]
    pub fetched_at: u64,
    /// 本次刷新失败而回落到缓存的原因（含限流重试提示）；实时抓取成功为 None。
    #[serde(rename = "staleReason")]
    pub stale_reason: Option<String>,
}

/// 市场安装预检响应 —— 仓库最新发布的插件包信息 + 包内 manifest。
///
/// 仅由安装确认弹窗消费：点击安装后先预检展示，确认后由安装命令复用本次
/// 暂存安装（整包仅下载一次）；取消时释放暂存。assetName 即暂存缓存 key。
#[derive(Debug, Clone, serde::Serialize)]
pub struct MarketPackagePreview {
    /// 发布 tag 名（如 `v1.2.3`），来源 GitHub release。
    #[serde(rename = "tagName")]
    pub tag_name: String,
    /// 插件包附件文件名（`zerolaunch-plugin-*.zip`），非空。
    #[serde(rename = "assetName")]
    pub asset_name: String,
    /// 插件包 manifest（zip 根 manifest.toml 解析结果，供用户判断是否安装）。
    #[serde(rename = "manifest")]
    pub manifest: Manifest,
}

/// 拉取插件市场仓库列表：24h 磁盘缓存优先，刷新失败回落旧数据并给出原因。
///
/// 参数：storage - 宿主文件服务；force - 手动刷新，跳过新鲜缓存。
/// 返回：仓库列表与新鲜度；无缓存且请求失败时返回市场错误。
pub async fn list_repos(
    storage: &HostStorage,
    force: bool,
) -> Result<MarketListResult, MarketError> {
    // 新鲜缓存（且非手动刷新）直接命中；过期条目留给刷新失败时回落。
    let fallback = match cache::read::<Vec<MarketRepo>>(storage, LIST_CACHE_DOMAIN, LIST_CACHE_KEY)
    {
        Some((repos, fetched_at)) if !force && cache::is_fresh(fetched_at) => {
            return Ok(MarketListResult {
                repos,
                fetched_at,
                stale_reason: None,
            })
        }
        stale => stale,
    };

    let client = GitHubMarketClient::new();
    match client.list_repos().await {
        Ok(repos) => {
            cache::write(storage, LIST_CACHE_DOMAIN, LIST_CACHE_KEY, &repos);
            Ok(MarketListResult {
                repos,
                fetched_at: cache::now_unix(),
                stale_reason: None,
            })
        }
        Err(e) => match fallback {
            Some((repos, fetched_at)) => {
                tracing::warn!("市场列表刷新失败，回落展示缓存数据: {}", e);
                Ok(MarketListResult {
                    repos,
                    fetched_at,
                    stale_reason: Some(e.to_string()),
                })
            }
            None => Err(e),
        },
    }
}

/// 查询仓库最新发布的卡片元数据：24h 磁盘缓存优先，失败沿用上次成功结果。
///
/// 参数：storage - 宿主文件服务；full_name - 仓库全名 `owner/name`；force - 手动刷新。
/// 返回：卡片元数据（元数据缺失以 None/原因字段表达，不算错误）。
pub async fn card_meta(
    storage: &HostStorage,
    full_name: &str,
    force: bool,
) -> Result<MarketCardMeta, MarketError> {
    // 仓库全名不合法（无法安全用作缓存文件名）时不做缓存，仍按实时请求返回。
    let cache_key = cache::repo_key(full_name);
    let cached = match &cache_key {
        Some(key) => cache::read::<MarketCardMeta>(storage, META_CACHE_DOMAIN, key),
        None => None,
    };
    // 新鲜缓存直接命中（手动刷新除外）；其余条目留作刷新失败时的回落。
    let cached = match cached {
        Some((meta, fetched_at)) if !force && cache::is_fresh(fetched_at) => return Ok(meta),
        other => other.map(|(meta, _)| meta),
    };

    let fresh = GitHubMarketClient::new().get_card_meta(full_name).await;
    if let Err(e) = &fresh {
        tracing::warn!("拉取市场仓库 {} 的卡片元数据失败: {}", full_name, e);
    }
    // 只有成功结果才覆盖缓存：失败时旧数据原样保留
    if let Ok(meta) = &fresh {
        if cache::is_complete(meta) {
            if let Some(key) = &cache_key {
                cache::write(storage, META_CACHE_DOMAIN, key, meta);
            }
        }
    }
    cache::pick_card_meta(fresh, cached)
}

/// 安装仓库最新发布的插件包：解析 release → 下载/复用暂存 → 交给 PluginManager 安装。
///
/// 参数：storage - 宿主文件服务；plugin_manager - 安装执行体；config_manager - 安装时
///       配置来源；app_handle - 安装事件推送句柄；full_name - 仓库全名；
///       overwrite - 同名已安装时是否覆盖。
/// 返回：安装后的插件信息；文件名非法、下载/暂存或安装失败时返回协调错误。
/// 说明：预检暂存命中时跳过重复下载；安装结束后无论成败都清理暂存。
pub async fn install_latest(
    storage: Arc<HostStorage>,
    plugin_manager: Arc<PluginManager>,
    config_manager: Arc<ConfigManager>,
    app_handle: Arc<AppHandle>,
    full_name: &str,
    overwrite: bool,
) -> Result<PluginInfo, MarketServiceError> {
    let client = GitHubMarketClient::new();
    let release = client.get_release(full_name).await?;
    let rel = format!("market/{}", release.asset_name);
    let dest = storage
        .resolve(StorageArea::Cache, &rel)
        .map_err(|e| MarketServiceError::InvalidPackage(e.to_string()))?;

    // 命中预检暂存则直接复用；未命中才下载（整包入内存后原子落盘）。
    if !dest.exists() {
        let bytes = client.download(&release.download_url).await?;
        stage_package(storage.clone(), rel.clone(), bytes).await?;
    } else {
        tracing::info!("命中预检暂存，跳过重复下载: {}", dest.display());
    }

    let install_result = plugin_manager
        .install(&dest, overwrite, &config_manager, app_handle)
        .await;
    // 无论安装成败都清理暂存文件。
    if let Err(e) = storage.remove(StorageArea::Cache, &rel) {
        tracing::warn!("清理市场下载暂存文件失败: {}", e);
    }
    Ok(install_result?)
}

/// 预检仓库最新发布的插件包：下载 → 暂存 → 解析 manifest。
///
/// 参数：storage - 宿主文件服务；plugin_manager - 包解析执行体；full_name - 仓库全名。
/// 返回：包信息与清单；下载、暂存或解析失败时返回协调错误。
/// 说明：成功时保留暂存供安装复用；解析失败时清理，避免坏包残留。
pub async fn preview_latest(
    storage: Arc<HostStorage>,
    plugin_manager: Arc<PluginManager>,
    full_name: &str,
) -> Result<MarketPackagePreview, MarketServiceError> {
    let client = GitHubMarketClient::new();
    let release = client.get_release(full_name).await?;
    let bytes = client.download(&release.download_url).await?;

    let rel = format!("market/{}", release.asset_name);
    let dest = stage_package(storage.clone(), rel.clone(), bytes).await?;

    let preview_result = plugin_manager.inspect_package(&dest);
    if preview_result.is_err() {
        if let Err(e) = storage.remove(StorageArea::Cache, &rel) {
            tracing::warn!("清理市场预检暂存文件失败: {}", e);
        }
    }

    Ok(MarketPackagePreview {
        tag_name: release.tag_name,
        asset_name: release.asset_name,
        manifest: preview_result?,
    })
}

/// 释放预检暂存的插件包；缓存不存在视为成功。
///
/// 参数：storage - 宿主文件服务；asset_name - 暂存文件名。
/// 返回：删除失败时返回协调错误。
pub async fn discard_preview(
    storage: &HostStorage,
    asset_name: &str,
) -> Result<(), MarketServiceError> {
    let rel = format!("market/{asset_name}");
    storage
        .remove(StorageArea::Cache, &rel)
        .map_err(|e| MarketServiceError::Staging(format!("释放市场预检暂存失败: {e}")))
}

/// 将下载的插件包写入宿主缓存暂存目录。
///
/// 参数：storage - 宿主文件服务；rel - 缓存作用域内的相对路径；bytes - 包内容。
/// 返回：写入后的绝对路径；文件名非法或写入失败时返回协调错误。
/// 说明：整包写入放阻塞线程池，避免大文件占用异步运行时。
async fn stage_package(
    storage: Arc<HostStorage>,
    rel: String,
    bytes: Vec<u8>,
) -> Result<PathBuf, MarketServiceError> {
    let dest = storage
        .resolve(StorageArea::Cache, &rel)
        .map_err(|e| MarketServiceError::InvalidPackage(e.to_string()))?;
    let write_storage = storage;
    let write_rel = rel;
    let joined = tauri::async_runtime::spawn_blocking(move || {
        write_storage.write_atomic(StorageArea::Cache, &write_rel, &bytes)
    })
    .await;
    match joined {
        Ok(Ok(())) => Ok(dest),
        Ok(Err(e)) => Err(MarketServiceError::Staging(format!(
            "写入插件包暂存失败: {e}"
        ))),
        Err(e) => Err(MarketServiceError::Staging(format!(
            "写入插件包暂存任务失败: {e}"
        ))),
    }
}
