//! 宿主图标缓存：L1 内存 + L2 文件缓存，以及按缓存等级读取的提取策略。
//!
//! 缓存与策略只服务宿主（HostApi 的实现）；平台 crate 通过 IconExtractor
//! 提供提取与后处理，不感知缓存等级、失败记录与 L1/L2 回填。
//! 查询结果的进程级后台补齐（同键去重 + 并发限流）也在此实现。

use crate::utils::atomic_file::{write_atomic, write_atomic_async};
use crate::utils::data_url::is_raster_icon;
use dashmap::{DashMap, DashSet};
use parking_lot::RwLock;
use std::path::Path;
use std::sync::{Arc, LazyLock};
use tokio::sync::Semaphore;
use tracing::{info, warn};
use zerolaunch_plugin_api::host::{CacheLevel, HostApiError};
use zerolaunch_plugin_api::services::icon::IconExtractor;
use zerolaunch_plugin_api::services::IconRequest;
use zerolaunch_plugin_api::{CandidateId, PluginHandle};

/// 失败记录文件名（位于 L2 图标缓存目录内）。
const FAILURES_FILE: &str = "failures.json";

/// 图标缓存服务，提供 L1 内存缓存 + L2 文件缓存的原子操作原语。
pub(super) struct IconCacheService {
    /// L1: 内存缓存，key 为文件名（如 "abc123.webp"），value 为 WebP 字节数据
    memory_cache: DashMap<String, Vec<u8>>,
    /// L2: 文件缓存目录路径
    cache_dir: RwLock<String>,
    /// L2: 已缓存的文件名集合（启动时扫描填充，运行时追加）
    cached_file_hashes: DashSet<String>,
    /// 提取失败记录（键同缓存键）：命中即跳过联网抓取，直到手动重试。
    /// 与图标字节同目录持久化为 `failures.json`，重启后仍生效。
    failures: DashSet<String>,
}

impl IconCacheService {
    /// 创建图标缓存服务实例。
    /// 参数：cache_dir - L2 文件缓存目录路径。
    /// 返回：初始化后的 IconCacheService（尚未扫描 L2 缓存，需调用 init()）。
    pub(super) fn new(cache_dir: String) -> Self {
        Self {
            memory_cache: DashMap::new(),
            cache_dir: RwLock::new(cache_dir),
            cached_file_hashes: DashSet::new(),
            failures: DashSet::new(),
        }
    }

    /// 初始化缓存服务，扫描 L2 文件缓存目录填充 cached_file_hashes，并载入失败记录。
    /// 参数：无。
    /// 返回：无。
    /// 特性：必须在 new() 之后、首次缓存操作之前调用。
    pub(super) fn init(&self) {
        let cache_dir = self.cache_dir.read().clone();
        let hashes = Self::scan_cached_icons(&cache_dir);
        for hash in hashes {
            self.cached_file_hashes.insert(hash);
        }
        self.load_failures();
    }

    /// 预载 L2 文件缓存到 L1 内存。
    /// 参数：无。
    /// 返回：无。
    /// 特性：并行读取，全部完成后返回；失败条目静默跳过（查询路径会回退到按需读 L2）。
    pub(super) async fn preload_l1(&self) {
        let cache_dir = self.cache_dir.read().clone();
        let keys: Vec<String> = self
            .cached_file_hashes
            .iter()
            .map(|entry| entry.clone())
            .collect();
        let mut handles = Vec::with_capacity(keys.len());
        for key in keys {
            let dir = cache_dir.clone();
            let key_clone = key.clone();
            handles.push(tauri::async_runtime::spawn(async move {
                let data = tokio::fs::read(Path::new(&dir).join(&key_clone)).await.ok();
                (key, data)
            }));
        }
        for handle in handles {
            if let Ok((key, Some(data))) = handle.await {
                self.memory_cache.insert(key, data);
            }
        }
        let (count, bytes): (usize, usize) = self
            .memory_cache
            .iter()
            .map(|e| (1, e.value().len()))
            .fold((0, 0), |(c, b), (cc, bb)| (c + cc, b + bb));
        info!(
            "图标缓存预载完成: {} 个, {:.1} KB",
            count,
            bytes as f64 / 1024.0
        );
    }

    // ===== L1 内存缓存操作 =====

    /// 从 L1 内存缓存获取数据。
    /// 参数：key - 缓存键（文件名，如 "abc123.webp"）。
    /// 返回：命中返回 Some(数据)，未命中返回 None。
    fn get_l1(&self, key: &str) -> Option<Vec<u8>> {
        self.memory_cache
            .get(key)
            .map(|entry| entry.value().clone())
    }

    /// 写入 L1 内存缓存。
    /// 参数：key - 缓存键；data - 图标 WebP 数据。
    /// 返回：无。
    fn set_l1(&self, key: &str, data: Vec<u8>) {
        self.memory_cache.insert(key.to_string(), data);
    }

    // ===== L2 文件缓存操作 =====

    /// 检查 L2 文件缓存中是否包含指定键。
    /// 参数：key - 缓存键（文件名）。
    /// 返回：存在返回 true。
    fn contains_l2(&self, key: &str) -> bool {
        self.cached_file_hashes.contains(key)
    }

    // ===== 失败记录（网络类提取失败）=====

    /// 从 L2 目录读取失败记录填充内存表。
    /// 参数：无。
    /// 返回：无。
    /// 特性：文件不存在或解析失败时按空表处理。
    fn load_failures(&self) {
        self.failures.clear();
        let path = Path::new(&*self.cache_dir.read()).join(FAILURES_FILE);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => {
                warn!("读取图标失败记录失败: {}", e);
                return;
            }
        };
        match serde_json::from_slice::<Vec<String>>(&bytes) {
            Ok(keys) => {
                for key in keys {
                    self.failures.insert(key);
                }
            }
            Err(e) => warn!("解析图标失败记录失败: {}", e),
        }
    }

    /// 将失败记录写入 L2 目录；仅在集合变化时调用，文件很小。
    /// 参数：无。
    /// 返回：无。
    fn save_failures(&self) {
        let path = Path::new(&*self.cache_dir.read()).join(FAILURES_FILE);
        let mut keys: Vec<String> = self.failures.iter().map(|entry| entry.clone()).collect();
        keys.sort();
        match serde_json::to_vec(&keys) {
            Ok(bytes) => {
                if let Err(e) = write_atomic(&path, &bytes) {
                    warn!("写入图标失败记录失败: {}", e);
                }
            }
            Err(e) => warn!("序列化图标失败记录失败: {}", e),
        }
    }

    /// 判断该键是否已记录失败。
    /// 参数：key - 缓存键。
    /// 返回：true 表示命中失败记录，调用方应直接回退默认图标、不再联网。
    fn should_skip(&self, key: &str) -> bool {
        self.failures.contains(key)
    }

    /// 记录一次提取失败并立即落盘。
    /// 参数：key - 缓存键。
    /// 返回：无。
    fn mark_failed(&self, key: &str) {
        if self.failures.insert(key.to_string()) {
            self.save_failures();
        }
    }

    /// 清除单条失败记录；记录不存在时不写盘。
    /// 参数：key - 缓存键。
    /// 返回：无。
    fn clear_failed(&self, key: &str) {
        if self.failures.remove(key).is_some() {
            self.save_failures();
        }
    }

    /// 清空全部失败记录（设置页整体重试前调用）；表为空时不写盘。
    /// 参数：无。
    /// 返回：无。
    pub(super) fn clear_all_failed(&self) {
        if self.failures.is_empty() {
            return;
        }
        self.failures.clear();
        self.save_failures();
    }

    /// 从 L2 文件缓存读取数据。
    /// 参数：key - 缓存键（文件名）。
    /// 返回：成功返回 Some(数据)，失败或不存在返回 None。
    async fn get_l2(&self, key: &str) -> Option<Vec<u8>> {
        let cache_dir = self.cache_dir.read().clone();
        let icon_path = Path::new(&cache_dir).join(key);
        tokio::fs::read(&icon_path).await.ok()
    }

    /// 异步写入 L2 文件缓存。
    /// 参数：key - 缓存键（文件名）；data - 图标 WebP 数据。
    /// 返回：无。
    /// 特性：写入操作在后台线程执行，不阻塞调用方；同时更新 cached_file_hashes。
    async fn set_l2(&self, key: &str, data: Vec<u8>) {
        let cache_dir = self.cache_dir.read().clone();
        let icon_path = Path::new(&cache_dir).join(key);
        let key_owned = key.to_string();

        if let Err(e) = write_atomic_async(&icon_path, &data).await {
            warn!("写入图标缓存失败 {:?}: {}", icon_path, e);
        } else {
            self.cached_file_hashes.insert(key_owned);
        }
    }

    // ===== 管理操作 =====

    /// 更新图标缓存目录路径，同时清空 L1 内存缓存并重新扫描 L2。
    /// 参数：new_cache_dir - 新的图标文件缓存目录路径。
    /// 返回：无。
    pub(super) fn update_cache_dir(&self, new_cache_dir: &str) {
        self.memory_cache.clear();

        {
            let mut cache_dir = self.cache_dir.write();
            *cache_dir = new_cache_dir.to_string();
        }

        self.cached_file_hashes.clear();
        let hashes = Self::scan_cached_icons(new_cache_dir);
        for hash in hashes {
            self.cached_file_hashes.insert(hash);
        }
        self.load_failures();
    }

    /// 扫描缓存目录，收集当前格式（.webp）文件名集合；目录不存在时创建。
    /// 参数：cache_dir - 缓存目录路径。
    /// 返回：当前格式（.webp）文件名集合。
    fn scan_cached_icons(cache_dir: &str) -> DashSet<String> {
        let result = DashSet::new();
        match read_dir_or_create(cache_dir) {
            Ok(entries) => {
                for entry in entries.flatten() {
                    let file_name = entry.file_name();
                    let file_name = file_name.to_string_lossy();
                    if !file_name.ends_with(".webp") {
                        continue;
                    }
                    result.insert(file_name.into_owned());
                }
            }
            Err(e) => warn!("扫描图标缓存目录失败: {}", e),
        }
        result
    }
}

/// 图标请求对应的缓存文件名（`<请求哈希>.webp`）。
/// 图标字节缓存与失败记录共用该键，`.webp` 后缀只在此处定义。
/// 参数：request - 图标请求。
/// 返回：缓存文件名。
pub(super) fn cache_file_name(request: &IconRequest) -> String {
    request.get_hash_string() + ".webp"
}

/// 完整的图标获取流程，包含缓存策略。
/// 按 CacheLevel 决定缓存读写与提取：
/// Full → L1 → L2 → 提取 → 写回 L1+L2；SkipMemory → L2 → 提取 → 写回 L2；
/// SkipAll → 直接提取、不读写缓存；CacheOnly → 只读 L1 → L2（命中回填 L1），不提取。
/// 缓存命中会校验内容为可识别位图，历史版本写入的非位图条目按未命中处理。
/// 参数：extractor - 平台图标提取器；cache - 图标缓存；request - 图标请求；level - 缓存等级。
/// 返回：WebP 格式图标字节数据（回退路径为原始字节，消费方按字节头嗅探 MIME）。
///       CacheOnly 未命中返回 HostApiError；提取链路失败回退默认图标（不报错）。
pub(super) async fn get_icon(
    extractor: &dyn IconExtractor,
    cache: &IconCacheService,
    request: &IconRequest,
    level: CacheLevel,
) -> Result<Vec<u8>, HostApiError> {
    let hash_key = cache_file_name(request);
    // 读 L1 与写回 L1 的等级（SkipMemory 只用文件缓存，SkipAll 完全不碰缓存）。
    let uses_l1 = matches!(level, CacheLevel::Full | CacheLevel::CacheOnly);

    // L1 查询
    if uses_l1 {
        if let Some(data) = cache.get_l1(&hash_key) {
            if is_raster_icon(&data) {
                return Ok(data);
            }
        }
    }

    // L2 查询：命中回填 L1，供后续查询免磁盘读
    if level != CacheLevel::SkipAll && cache.contains_l2(&hash_key) {
        if let Some(data) = cache.get_l2(&hash_key).await {
            if is_raster_icon(&data) {
                if uses_l1 {
                    cache.set_l1(&hash_key, data.clone());
                }
                return Ok(data);
            }
            // 非位图内容视为未命中；非只读等级走提取链路覆盖写回
            if level != CacheLevel::CacheOnly {
                return extract_and_cache(extractor, cache, request, level, &hash_key).await;
            }
        }
    }

    // 只读等级到此即未命中：调用方据此回退占位图标并异步补齐
    if level == CacheLevel::CacheOnly {
        return Err(HostApiError::IconExtractionFailed {
            request: request.get_hash_string(),
            reason: "图标缓存未命中（CacheOnly 不触发提取）".to_string(),
        });
    }

    extract_and_cache(extractor, cache, request, level, &hash_key).await
}

/// 强制从磁盘提取图标并更新缓存（跳过缓存读取）。
/// 参数：extractor - 平台图标提取器；cache - 图标缓存；request - 图标请求；level - 缓存等级。
/// 返回：WebP 格式图标字节数据，提取失败返回 HostApiError。
pub(super) async fn get_icon_and_update_cache(
    extractor: &dyn IconExtractor,
    cache: &IconCacheService,
    request: &IconRequest,
    level: CacheLevel,
) -> Result<Vec<u8>, HostApiError> {
    let hash_key = cache_file_name(request);
    let data = extractor.extract_and_process(request).await?;
    cache.clear_failed(&hash_key);
    write_back_cache(cache, &hash_key, &data, level).await;
    Ok(data)
}

/// 用自定义图标文件覆盖指定请求的 L1 + L2 缓存。
/// 参数：extractor - 平台图标提取器；cache - 图标缓存；original_request - 原始图标请求；custom_icon_path - 自定义图标文件路径。
/// 返回：成功返回 Ok(())，提取失败返回 HostApiError。
pub(super) async fn override_icon_cache(
    extractor: &dyn IconExtractor,
    cache: &IconCacheService,
    original_request: &IconRequest,
    custom_icon_path: &str,
) -> Result<(), HostApiError> {
    let hash_key = cache_file_name(original_request);
    let custom_request = IconRequest::Path(custom_icon_path.to_string());
    let data = extractor.extract_and_process(&custom_request).await?;

    cache.set_l1(&hash_key, data.clone());
    cache.set_l2(&hash_key, data).await;
    Ok(())
}

/// 根据缓存等级将图标数据写回缓存。
/// Full: 写入 L1 + L2；SkipMemory: 只写 L2；SkipAll: 不写。
async fn write_back_cache(
    cache: &IconCacheService,
    hash_key: &str,
    icon_data: &[u8],
    level: CacheLevel,
) {
    if level == CacheLevel::Full {
        cache.set_l1(hash_key, icon_data.to_vec());
    }

    if level == CacheLevel::Full || level == CacheLevel::SkipMemory {
        cache.set_l2(hash_key, icon_data.to_vec()).await;
    }
}

/// 记录一次图标提取失败；整机离线时不记录，避免离线启动把所有图标标成失败。
/// 参数：extractor - 图标提取器；cache - 图标缓存；hash_key - 缓存键。
/// 返回：无。
fn record_failure(extractor: &dyn IconExtractor, cache: &IconCacheService, hash_key: &str) {
    if extractor.is_network_available() {
        cache.mark_failed(hash_key);
    }
}

/// 提取并后处理图标，成功后按缓存等级写回；失败或结果为空时回退默认图标。
/// 参数：extractor - 图标提取器；cache - 图标缓存；request - 图标请求；level - 缓存等级；hash_key - 缓存键。
/// 返回：图标字节数据（WebP，回退路径为位图原始字节）。
async fn extract_and_cache(
    extractor: &dyn IconExtractor,
    cache: &IconCacheService,
    request: &IconRequest,
    level: CacheLevel,
    hash_key: &str,
) -> Result<Vec<u8>, HostApiError> {
    // 命中失败记录直接回退默认图标：不再尝试提取，由设置页「全部重试」清除记录。
    if cache.should_skip(hash_key) {
        return Ok(extractor.load_default_icon(request).await);
    }

    let data = match extractor.extract_and_process(request).await {
        Ok(data) if !data.is_empty() => data,
        Ok(_) => {
            record_failure(extractor, cache, hash_key);
            return Ok(extractor.load_default_icon(request).await);
        }
        Err(_) => {
            record_failure(extractor, cache, hash_key);
            return Ok(extractor.load_default_icon(request).await);
        }
    };

    cache.clear_failed(hash_key);
    write_back_cache(cache, hash_key, &data, level).await;

    Ok(data)
}

/// 读取目录；目录不存在时创建后重试。
/// 参数：path - 目录路径。
/// 返回：目录条目迭代器，失败返回 io 错误。
fn read_dir_or_create(path: &str) -> std::io::Result<std::fs::ReadDir> {
    match std::fs::read_dir(path) {
        Ok(dir) => Ok(dir),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(path)?;
            std::fs::read_dir(path)
        }
        Err(e) => Err(e),
    }
}

/// 查询结果图标的进程级后台补齐：同键共享一次抓取 + 并发上限，完成后向所有等待方交付像素数据。
///
/// 参数：handle - 图标提取执行体；requests - 待补齐的 (候选 id, 图标请求)；
///       on_ready - 单条补齐完成（失败时为默认图标）后的回调。
/// 说明：查询响应不等待本任务；回调在异步任务中执行，调用方负责线程安全。
pub(crate) fn spawn_backfill(
    handle: Arc<PluginHandle>,
    requests: Vec<(CandidateId, IconRequest)>,
    on_ready: Arc<dyn Fn(CandidateId, Vec<u8>) + Send + Sync>,
) {
    /// 等待同一缓存键结果的回调：(候选 id, 交付函数)。
    type Waiter = (CandidateId, Arc<dyn Fn(CandidateId, Vec<u8>) + Send + Sync>);
    /// 正在抓取的图标缓存键 → 等待该结果的回调（同键不重复抓取，也不丢调用方回填）。
    static INFLIGHT: LazyLock<DashMap<String, Vec<Waiter>>> = LazyLock::new(DashMap::new);
    /// 全局限流：图标下载不参与查询耗时，但仍需限制并发避免网络风暴。
    static PERMITS: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(4)));

    for (id, request) in requests {
        let key = request.get_hash_string();
        match INFLIGHT.entry(key.clone()) {
            dashmap::mapref::entry::Entry::Occupied(mut occupied) => {
                occupied.get_mut().push((id, on_ready.clone()));
            }
            dashmap::mapref::entry::Entry::Vacant(vacant) => {
                vacant.insert(vec![(id, on_ready.clone())]);
                let handle = handle.clone();
                let permits = PERMITS.clone();
                tauri::async_runtime::spawn(async move {
                    let _permit = permits.acquire().await;
                    let data = handle.get_icon_or_default(request).await;
                    let waiters = INFLIGHT
                        .remove(&key)
                        .map(|(_, waiters)| waiters)
                        .unwrap_or_default();
                    for (waiter_id, deliver) in waiters {
                        deliver(waiter_id, data.clone());
                    }
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// 最小可渲染 SVG（第三方插件图标常见形态）。
    const SVG_SOURCE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><rect width="64" height="64" fill="#2f7fd8"/></svg>"##;

    /// 以 data URL 形式提供 SVG，与插件候选图标下发形态一致。
    fn svg_data_url() -> String {
        use base64::Engine;
        format!(
            "data:image/svg+xml;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(SVG_SOURCE)
        )
    }

    /// 最小提取器：返回固定可识别位图；真实光栅化由平台管线测试覆盖。
    struct StubExtractor;

    /// 1×1 透明 PNG 的真实字节，用于证明重新提取产出的是位图而非缓存中的原文。
    fn tiny_png() -> Vec<u8> {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==")
            .expect("内置 PNG 基准数据必须合法")
    }

    #[async_trait]
    impl IconExtractor for StubExtractor {
        async fn extract_and_process(
            &self,
            _request: &IconRequest,
        ) -> Result<Vec<u8>, HostApiError> {
            Ok(tiny_png())
        }

        async fn load_default_icon(&self, _request: &IconRequest) -> Vec<u8> {
            Vec::new()
        }

        fn is_network_available(&self) -> bool {
            false
        }
    }

    /// 历史版本可能把非位图字节写进 .webp 缓存条目，命中后必须重新提取而非直接返回。
    #[tokio::test]
    async fn non_raster_cache_entry_is_re_extracted() {
        let dir = tempfile::tempdir().expect("创建临时缓存目录");
        let cache = IconCacheService::new(dir.path().to_string_lossy().into_owned());
        cache.init();

        let request = IconRequest::Data(svg_data_url());
        cache
            .set_l2(&cache_file_name(&request), SVG_SOURCE.as_bytes().to_vec())
            .await;

        let data = get_icon(&StubExtractor, &cache, &request, CacheLevel::Full)
            .await
            .expect("应忽略陈旧条目并重新提取");

        assert_eq!(
            data,
            tiny_png(),
            "返回内容必须是重新提取的位图，而不是缓存中的 SVG 文本"
        );
    }

    /// 计数提取器：提取固定失败，用于验证失败记录跳过与重试。
    ///
    /// 仅限本测试模块使用：`calls` 统计提取次数，`network` 控制失败是否记账。
    struct CountingExtractor {
        /// 提取调用次数。
        calls: AtomicUsize,
        /// 网络是否可用；false 时失败不写入失败记录。
        network: bool,
    }

    #[async_trait]
    impl IconExtractor for CountingExtractor {
        async fn extract_and_process(
            &self,
            _request: &IconRequest,
        ) -> Result<Vec<u8>, HostApiError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Err(HostApiError::IconExtractionFailed {
                request: "extract".to_string(),
                reason: "stub".to_string(),
            })
        }

        async fn load_default_icon(&self, _request: &IconRequest) -> Vec<u8> {
            Vec::new()
        }

        fn is_network_available(&self) -> bool {
            self.network
        }
    }

    /// 失败记录必须落盘：重启后同一请求直接跳过，不再调用提取。
    #[tokio::test]
    async fn failure_record_persists_and_skips_retry() {
        let dir = tempfile::tempdir().expect("创建临时缓存目录");
        let cache_dir = dir.path().to_string_lossy().into_owned();
        let request = IconRequest::Url("https://example.invalid/".to_string());
        let key = cache_file_name(&request);

        let cache = IconCacheService::new(cache_dir.clone());
        cache.init();
        let extractor = CountingExtractor {
            calls: AtomicUsize::new(0),
            network: true,
        };
        let data = get_icon(&extractor, &cache, &request, CacheLevel::Full)
            .await
            .expect("提取失败应回退默认图标而不是返回错误");
        assert!(data.is_empty(), "默认图标路径为空时回退空数据");
        assert_eq!(extractor.calls.load(Ordering::SeqCst), 1);
        assert!(cache.should_skip(&key), "失败后应写入失败记录");

        // 模拟重启：新服务从同一目录读回失败记录，不再调用提取。
        let cache = IconCacheService::new(cache_dir);
        cache.init();
        let extractor = CountingExtractor {
            calls: AtomicUsize::new(0),
            network: true,
        };
        let _ = get_icon(&extractor, &cache, &request, CacheLevel::Full)
            .await
            .expect("命中失败记录应直接回退默认图标");
        assert_eq!(
            extractor.calls.load(Ordering::SeqCst),
            0,
            "已记录失败的请求不应再次联网抓取"
        );
    }

    /// 清空失败记录后必须重新尝试，并再次记录失败。
    #[tokio::test]
    async fn clearing_failure_allows_retry() {
        let dir = tempfile::tempdir().expect("创建临时缓存目录");
        let cache = IconCacheService::new(dir.path().to_string_lossy().into_owned());
        cache.init();
        let request = IconRequest::Url("https://example.invalid/".to_string());
        let key = cache_file_name(&request);
        let extractor = CountingExtractor {
            calls: AtomicUsize::new(0),
            network: true,
        };

        let _ = get_icon(&extractor, &cache, &request, CacheLevel::Full)
            .await
            .expect("首次尝试应回退默认图标");
        assert_eq!(extractor.calls.load(Ordering::SeqCst), 1);

        cache.clear_all_failed();
        let _ = get_icon(&extractor, &cache, &request, CacheLevel::Full)
            .await
            .expect("清空记录后应重新尝试");
        assert_eq!(extractor.calls.load(Ordering::SeqCst), 2);
        assert!(cache.should_skip(&key), "重试失败后应重新记录");
    }

    /// 离线时的失败不记账：避免断网启动把所有图标永久标记为失败。
    #[tokio::test]
    async fn offline_failure_is_not_recorded() {
        let dir = tempfile::tempdir().expect("创建临时缓存目录");
        let cache = IconCacheService::new(dir.path().to_string_lossy().into_owned());
        cache.init();
        let request = IconRequest::Url("https://example.invalid/".to_string());
        let key = cache_file_name(&request);
        let extractor = CountingExtractor {
            calls: AtomicUsize::new(0),
            network: false,
        };

        let _ = get_icon(&extractor, &cache, &request, CacheLevel::Full)
            .await
            .expect("离线失败应回退默认图标");
        assert!(!cache.should_skip(&key), "离线失败不应写入失败记录");
    }

    /// 非网址图标（文件路径）失败同样记账并跳过。
    #[tokio::test]
    async fn path_failure_is_recorded_and_skipped() {
        let dir = tempfile::tempdir().expect("创建临时缓存目录");
        let cache = IconCacheService::new(dir.path().to_string_lossy().into_owned());
        cache.init();
        let request = IconRequest::Path("C:/not-exists/app.exe".to_string());
        let key = cache_file_name(&request);
        let extractor = CountingExtractor {
            calls: AtomicUsize::new(0),
            network: true,
        };

        let _ = get_icon(&extractor, &cache, &request, CacheLevel::Full)
            .await
            .expect("提取失败应回退默认图标");
        assert_eq!(extractor.calls.load(Ordering::SeqCst), 1);
        assert!(cache.should_skip(&key), "文件路径失败也应写入失败记录");

        let _ = get_icon(&extractor, &cache, &request, CacheLevel::Full)
            .await
            .expect("命中失败记录应直接回退默认图标");
        assert_eq!(
            extractor.calls.load(Ordering::SeqCst),
            1,
            "已记录失败的路径不应再次提取"
        );
    }
}
