use crate::core::storage::{HostStorage, StorageArea};
use crate::utils::atomic_file::write_atomic;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;
use tracing::{debug, warn};

/// 统计文件名 —— 与用户配置、组件运行态同目录，但独立成文件读写。
const STATS_FILE_NAME: &str = "search_accuracy.json";

/// 搜索准确率的落盘内容 —— 只保存总体计数与最近一次启动的候选项标识。
///
/// 仅由 `SearchAccuracyStats` 读写，反序列化自 `search_accuracy.json`。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct AccuracyRecord {
    /// 候选项被成功启动的总次数（≥ 0）。
    #[serde(rename = "total", default = "default_count")]
    total: u64,
    /// 其中「启动的是排序列表第 1 项」的次数（0 ≤ success ≤ total）。
    #[serde(rename = "success", default = "default_count")]
    success: u64,
    /// 最近一次启动的候选项标识（执行目标原文）；None 表示尚无记录。
    #[serde(rename = "lastIdentifier", default)]
    last_identifier: Option<String>,
}

/// 计数缺省值：统计从 0 开始累计。
fn default_count() -> u64 {
    0
}

/// 搜索准确率快照 —— 下发前端的只读投影（跨 IPC 序列化，键名为 camelCase）。
///
/// 仅由 `AccuracyRecord::to_snapshot` 构造，命令层直接透传；
/// 准确率不在此计算，由前端用 `success / total` 得出。
#[derive(Debug, Clone, Serialize)]
pub struct SearchAccuracySnapshot {
    /// 候选项被成功启动的总次数。
    #[serde(rename = "total")]
    pub total: u64,
    /// 其中排序列表第 1 项被启动的次数。
    #[serde(rename = "success")]
    pub success: u64,
    /// 最近一次启动的候选项标识；None 表示尚无记录。
    #[serde(rename = "lastIdentifier")]
    pub last_identifier: Option<String>,
}

impl AccuracyRecord {
    /// 投影为 IPC 快照（本投影的唯一构造入口）。
    fn to_snapshot(&self) -> SearchAccuracySnapshot {
        SearchAccuracySnapshot {
            total: self.total,
            success: self.success,
            last_identifier: self.last_identifier.clone(),
        }
    }
}

/// 搜索准确率更新推送回调 —— 由 bootstrap 拿到 AppHandle 后注入。
///
/// 参数为本次记录后的最新快照，供设置窗口实时刷新统计页；
/// CLI 等无窗口场景不注入。
pub type SearchAccuracyEmitter = Arc<dyn Fn(SearchAccuracySnapshot) + Send + Sync>;

/// 搜索准确率统计导出错误 —— 序列化快照或写入目标文件失败。
///
/// 仅由 `SearchAccuracyStats::export` 产生，命令层统一转为 BridgeError 下发前端。
#[derive(Debug)]
pub enum SearchAccuracyExportError {
    /// 快照序列化失败（理论上不可达，保留以区分失败阶段）。
    Serialize(String),
    /// 目标文件写入失败（路径不可写、磁盘满等）。
    Write(String),
}

impl std::fmt::Display for SearchAccuracyExportError {
    /// 输出面向错误日志的失败描述。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SearchAccuracyExportError::Serialize(e) => write!(f, "统计序列化失败: {e}"),
            SearchAccuracyExportError::Write(e) => write!(f, "统计写入目标文件失败: {e}"),
        }
    }
}

impl std::error::Error for SearchAccuracyExportError {}

/// 搜索准确率统计 —— 维护总体计数并原子落盘到独立文件。
///
/// 由 bootstrap 构造并注入 SessionDispatcher：写入口只有 `record`
/// （候选项执行成功后调用），读入口只有 `snapshot`（IPC 命令）。
pub struct SearchAccuracyStats {
    /// 宿主文件服务（统计固定落在配置作用域的独立文件中）。
    storage: Arc<HostStorage>,
    /// 内存计数，与文件内容保持一致；仅在载入与 `record` 时写入。
    record: Mutex<AccuracyRecord>,
}

impl SearchAccuracyStats {
    /// 载入统计文件。
    ///
    /// 参数：storage - 宿主文件服务（统计文件写在配置作用域）。
    /// 返回：统计实例；文件缺失、为空或解析失败时按空统计启动并告警。
    pub fn load(storage: Arc<HostStorage>) -> Self {
        let path = storage.root(StorageArea::Config).join(STATS_FILE_NAME);
        let record = read_record(&storage);
        debug!(
            "搜索准确率统计已载入: {:?}, 启动 {} 次 / 首位命中 {} 次",
            path, record.total, record.success
        );
        Self {
            storage,
            record: Mutex::new(record),
        }
    }

    /// 记录一次候选项成功启动。
    ///
    /// 参数：identifier - 候选项标识（执行目标原文）；is_first - 是否为排序列表第 1 项。
    /// 返回：记录后的最新快照（供推送方广播实时统计）。
    /// 说明：总次数必 +1，首位命中时成功次数 +1，并更新最近标识后原子落盘；
    /// 落盘失败仅告警——统计可再累积，不影响执行结果。
    pub fn record(&self, identifier: &str, is_first: bool) -> SearchAccuracySnapshot {
        // 持锁落盘：保证文件内容与内存计数按记录顺序单调推进，避免并发写入旧快照。
        let mut record = self.record.lock();
        record.total += 1;
        if is_first {
            record.success += 1;
        }
        record.last_identifier = Some(identifier.to_string());
        self.save(&record);
        record.to_snapshot()
    }

    /// 读取统计快照（IPC 命令使用）。
    /// 返回：当前计数与最近标识的投影。
    pub fn snapshot(&self) -> SearchAccuracySnapshot {
        self.record.lock().to_snapshot()
    }

    /// 将当前统计快照导出为 JSON 文件。
    /// 参数：dest - 目标文件路径（父目录不存在时自动创建，已存在时覆盖）。
    /// 返回：Ok(()) 或序列化/写入错误。
    pub fn export(&self, dest: &Path) -> Result<(), SearchAccuracyExportError> {
        let content = serde_json::to_string_pretty(&self.snapshot())
            .map_err(|e| SearchAccuracyExportError::Serialize(e.to_string()))?;
        write_atomic(dest, content.as_bytes())
            .map_err(|e| SearchAccuracyExportError::Write(e.to_string()))
    }

    /// 原子写入当前计数；序列化或写入失败仅告警。
    fn save(&self, record: &AccuracyRecord) {
        let content = match serde_json::to_string_pretty(record) {
            Ok(content) => content,
            Err(e) => {
                warn!("搜索准确率统计序列化失败: {}, 错误: {}", STATS_FILE_NAME, e);
                return;
            }
        };
        if let Err(e) =
            self.storage
                .write_atomic(StorageArea::Config, STATS_FILE_NAME, content.as_bytes())
        {
            warn!("搜索准确率统计写入失败: {}, 错误: {}", STATS_FILE_NAME, e);
        }
    }
}

/// 读取统计文件；缺失、为空或解析失败时返回空计数。
///
/// 参数：storage - 宿主文件服务（统计文件位于配置作用域）。
/// 返回：归一化后的计数（success 不超过 total）。
fn read_record(storage: &HostStorage) -> AccuracyRecord {
    let content = match storage.read_text(StorageArea::Config, STATS_FILE_NAME) {
        Ok(Some(content)) => content,
        Ok(None) => {
            debug!("搜索准确率统计文件不存在，按空统计启动");
            return AccuracyRecord::default();
        }
        Err(e) => {
            warn!("搜索准确率统计文件读取失败，按空统计启动: {}", e);
            return AccuracyRecord::default();
        }
    };
    if content.trim().is_empty() {
        return AccuracyRecord::default();
    }
    let mut record: AccuracyRecord = match serde_json::from_str(&content) {
        Ok(record) => record,
        Err(e) => {
            warn!(
                "搜索准确率统计文件解析失败，按空统计启动: {}, 错误: {}",
                STATS_FILE_NAME, e
            );
            return AccuracyRecord::default();
        }
    };
    // 入口归一化：手工改坏的文件不得让准确率超过 100%。
    if record.success > record.total {
        warn!(
            "搜索准确率统计非法（success {} > total {}），已截断",
            record.success, record.total
        );
        record.success = record.total;
    }
    record
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造以临时目录为配置根的宿主文件服务。
    fn temp_storage(dir: &Path) -> Arc<HostStorage> {
        Arc::new(HostStorage::new(
            dir.to_path_buf(),
            dir.to_path_buf(),
            dir.join("cache"),
        ))
    }

    /// 连续记录后计数正确，且重启（重新载入）后统计保留。
    #[test]
    fn record_accumulates_and_survives_reload() {
        let dir = tempfile::tempdir().unwrap();
        let stats = SearchAccuracyStats::load(temp_storage(dir.path()));

        stats.record("C:/Apps/A.exe", true);
        stats.record("C:/Apps/B.exe", false);
        stats.record("C:/Apps/C.exe", true);

        let snapshot = stats.snapshot();
        assert_eq!(snapshot.total, 3);
        assert_eq!(snapshot.success, 2);
        assert_eq!(snapshot.last_identifier.as_deref(), Some("C:/Apps/C.exe"));

        let reloaded = SearchAccuracyStats::load(temp_storage(dir.path())).snapshot();
        assert_eq!((reloaded.total, reloaded.success), (3, 2));
        assert_eq!(reloaded.last_identifier.as_deref(), Some("C:/Apps/C.exe"));
    }

    /// 缺失或损坏的统计文件按空统计启动，不阻断载入。
    #[test]
    fn missing_or_corrupted_file_starts_empty() {
        let dir = tempfile::tempdir().unwrap();
        let missing = SearchAccuracyStats::load(temp_storage(dir.path())).snapshot();
        assert_eq!((missing.total, missing.success), (0, 0));
        assert!(missing.last_identifier.is_none());

        std::fs::write(dir.path().join(STATS_FILE_NAME), "{not json").unwrap();
        let corrupted = SearchAccuracyStats::load(temp_storage(dir.path())).snapshot();
        assert_eq!((corrupted.total, corrupted.success), (0, 0));
    }

    /// 导出写出的 JSON 与统计文件同形（3 个内容：total / success / lastIdentifier）。
    #[test]
    fn export_writes_snapshot_json() {
        let dir = tempfile::tempdir().unwrap();
        let stats = SearchAccuracyStats::load(temp_storage(dir.path()));
        stats.record("C:/Apps/A.exe", true);

        let dest = dir.path().join("export/search_accuracy.json");
        stats.export(&dest).expect("导出应成功");

        let content = std::fs::read_to_string(&dest).unwrap();
        let value: serde_json::Value = serde_json::from_str(&content).unwrap();
        assert_eq!(value["total"], 1);
        assert_eq!(value["success"], 1);
        assert_eq!(value["lastIdentifier"], "C:/Apps/A.exe");
    }

    /// 手工改坏的计数在载入时归一化：成功次数不超过总次数。
    #[test]
    fn success_is_clamped_to_total_on_load() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(STATS_FILE_NAME),
            r#"{ "total": 1, "success": 5, "lastIdentifier": "x" }"#,
        )
        .unwrap();

        let snapshot = SearchAccuracyStats::load(temp_storage(dir.path())).snapshot();
        assert_eq!((snapshot.total, snapshot.success), (1, 1));
    }
}
