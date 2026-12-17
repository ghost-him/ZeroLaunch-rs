use crate::core::storage::{HostStorage, StorageArea};
use crate::utils::atomic_file::write_atomic;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use tracing::{debug, warn};

/// 统计文件名 —— 与用户配置、组件运行态同目录，但独立成文件读写。
const STATS_FILE_NAME: &str = "search_accuracy.json";

/// 排行快照保留的目标数量上限，避免 IPC 每次广播随历史目标数无限增长。
const TOP_RANKING_LIMIT: usize = 10;

/// 一次候选项成功启动的明细 —— 查询文本、候选项显示名与执行目标、
/// 非首位启动时的首位候选项显示名。
///
/// 仅限 `search_accuracy` 模块内使用（落盘、导出与测试共用同一形状）；
/// 聚合计数由明细派生，不单独存储。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct AccuracyEntry {
    /// 发起确认时输入栏中的查询文本（可为空串）。
    #[serde(rename = "query", default)]
    query: String,
    /// 候选项显示名（用户在列表中看到的内容）。
    #[serde(rename = "candidate", default)]
    candidate: String,
    /// 候选项执行目标原文（启动落点标识）。
    #[serde(rename = "target", default)]
    target: String,
    /// 列表首位候选项的显示名；仅当本次启动项不是首位时存在（缺省表示首位命中）。
    #[serde(
        rename = "firstCandidate",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    first_candidate: Option<String>,
}

/// 搜索准确率的落盘内容 —— 只保存逐条启动明细。
///
/// 仅由 `SearchAccuracyStats` 读写，反序列化自 `search_accuracy.json`；
/// 总次数 / 首位命中次数 / 聚合排行均由 `records` 派生。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct AccuracyRecord {
    /// 按记录顺序排列的全部成功启动明细；缺失字段按空明细载入。
    #[serde(rename = "records", default)]
    records: Vec<AccuracyEntry>,
}

/// 搜索启动排行项 —— 按执行目标聚合后的候选项显示名与启动次数（跨 IPC 序列化）。
///
/// 仅由 `AccuracyRecord::to_snapshot` 构造并经 `SearchAccuracySnapshot`
/// 下发前端；不可在命令层或前端另行组装。
#[derive(Debug, Clone, Serialize)]
pub struct SearchAccuracyRankingEntry {
    /// 候选项显示名；同一目标取最近一次记录的显示名。
    #[serde(rename = "candidate")]
    pub candidate: String,
    /// 该目标被成功启动的次数（正整数）。
    #[serde(rename = "count")]
    pub count: u64,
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
    /// 启动次数最多的软件排行（按目标聚合，次数降序，最多 `TOP_RANKING_LIMIT` 项）。
    #[serde(rename = "topLaunches")]
    pub top_launches: Vec<SearchAccuracyRankingEntry>,
    /// 非首位启动次数最多的软件排行（仅统计首位候选项字段有值的记录）。
    #[serde(rename = "topNonFirstLaunches")]
    pub top_non_first_launches: Vec<SearchAccuracyRankingEntry>,
}

/// 统计导出内容 —— 聚合快照 + 全量启动明细。
///
/// 仅由 `AccuracyRecord::to_export` 构造，供 `SearchAccuracyStats::export` 序列化；
/// 聚合字段经 `flatten` 与 IPC 快照同形，不重复计算。
#[derive(Serialize)]
struct AccuracyExport<'a> {
    /// 聚合计数与排行（复用 `SearchAccuracySnapshot` 投影）。
    #[serde(flatten)]
    snapshot: SearchAccuracySnapshot,
    /// 按记录顺序排列的全部启动明细。
    #[serde(rename = "records")]
    records: &'a [AccuracyEntry],
}

impl AccuracyRecord {
    /// 将启动明细按目标聚合为排行（启动次数降序，同次数按候选名升序）。
    ///
    /// 参数：entries - 参与聚合的启动明细迭代器（可已过滤非首项）。
    /// 返回：最多 `TOP_RANKING_LIMIT` 项排行；同一目标取迭代中最后出现的显示名。
    fn rank_launches<'a>(
        entries: impl Iterator<Item = &'a AccuracyEntry>,
    ) -> Vec<SearchAccuracyRankingEntry> {
        let mut launches: HashMap<&'a str, (&'a str, u64)> = HashMap::new();
        for entry in entries {
            launches
                .entry(entry.target.as_str())
                .and_modify(|(candidate, count)| {
                    *candidate = entry.candidate.as_str();
                    *count += 1;
                })
                .or_insert((entry.candidate.as_str(), 1));
        }
        let mut ranked: Vec<(&'a str, &'a str, u64)> = launches
            .into_iter()
            .map(|(target, (candidate, count))| (target, candidate, count))
            .collect();
        ranked.sort_by(|a, b| {
            b.2.cmp(&a.2)
                .then_with(|| a.1.cmp(b.1))
                .then_with(|| a.0.cmp(b.0))
        });
        ranked
            .into_iter()
            .take(TOP_RANKING_LIMIT)
            .map(|(_, candidate, count)| SearchAccuracyRankingEntry {
                candidate: candidate.to_string(),
                count,
            })
            .collect()
    }

    /// 投影为 IPC 快照（本投影的唯一构造入口；聚合计数与排行由明细派生）。
    fn to_snapshot(&self) -> SearchAccuracySnapshot {
        SearchAccuracySnapshot {
            total: self.records.len() as u64,
            success: self
                .records
                .iter()
                .filter(|entry| entry.first_candidate.is_none())
                .count() as u64,
            top_launches: Self::rank_launches(self.records.iter()),
            top_non_first_launches: Self::rank_launches(
                self.records
                    .iter()
                    .filter(|entry| entry.first_candidate.is_some()),
            ),
        }
    }

    /// 投影为导出内容（同一快照 + 全量明细，导出格式的唯一构造入口）。
    fn to_export(&self) -> AccuracyExport<'_> {
        AccuracyExport {
            snapshot: self.to_snapshot(),
            records: &self.records,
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

/// 搜索准确率统计 —— 维护逐条启动明细并原子落盘到独立文件。
///
/// 由 bootstrap 构造并注入 SessionDispatcher：写入口只有 `record`
/// （候选项执行成功后调用），读入口只有 `snapshot`（IPC 命令）。
/// 聚合计数由明细派生，不单独存储。
pub struct SearchAccuracyStats {
    /// 宿主文件服务（统计固定落在配置作用域的独立文件中）。
    storage: Arc<HostStorage>,
    /// 内存明细，与文件内容保持一致；仅在载入与 `record` 时写入。
    record: Mutex<AccuracyRecord>,
}

impl SearchAccuracyStats {
    /// 载入统计文件。
    ///
    /// 参数：storage - 宿主文件服务（统计文件写在配置作用域）。
    /// 返回：统计实例；文件缺失、为空或解析失败时按空统计启动并告警。
    pub fn load(storage: Arc<HostStorage>) -> Self {
        let path = storage.root(StorageArea::Config).join(STATS_FILE_NAME);
        let (record, migrated) = read_record(&storage);
        let stats = Self {
            storage,
            record: Mutex::new(record),
        };
        if migrated {
            let record = stats.record.lock();
            stats.save(&record);
        }
        let snapshot = stats.snapshot();
        debug!(
            "搜索准确率统计已载入: {:?}, 启动 {} 次 / 首位命中 {} 次",
            path, snapshot.total, snapshot.success
        );
        stats
    }

    /// 记录一次候选项成功启动。
    ///
    /// 参数：query - 发起确认时输入栏中的查询文本；candidate - 候选项显示名；
    ///       target - 候选项执行目标原文；first_candidate - 列表首位候选项显示名
    ///       （None 表示本次启动项即首位）。
    /// 返回：记录后的最新快照（供推送方广播实时统计）。
    /// 说明：追加一条明细后原子落盘，聚合计数由明细派生；
    /// 落盘失败仅告警——统计可再累积，不影响执行结果。
    pub fn record(
        &self,
        query: &str,
        candidate: &str,
        target: &str,
        first_candidate: Option<&str>,
    ) -> SearchAccuracySnapshot {
        // 持锁落盘：保证文件内容与内存明细按记录顺序单调推进，避免并发写入旧快照。
        let mut record = self.record.lock();
        record.records.push(AccuracyEntry {
            query: query.to_string(),
            candidate: candidate.to_string(),
            target: target.to_string(),
            first_candidate: first_candidate.map(str::to_string),
        });
        self.save(&record);
        record.to_snapshot()
    }

    /// 读取统计快照（IPC 命令使用）。
    /// 返回：由明细派生的计数与排行投影。
    pub fn snapshot(&self) -> SearchAccuracySnapshot {
        self.record.lock().to_snapshot()
    }

    /// 将当前统计导出为 JSON 文件（聚合快照 + 全量明细）。
    /// 参数：dest - 目标文件路径（父目录不存在时自动创建，已存在时覆盖）。
    /// 返回：Ok(()) 或序列化/写入错误。
    pub fn export(&self, dest: &Path) -> Result<(), SearchAccuracyExportError> {
        // 持锁序列化后立即释放；目标文件写入不持有统计锁。
        let content = {
            let record = self.record.lock();
            serde_json::to_string_pretty(&record.to_export())
                .map_err(|e| SearchAccuracyExportError::Serialize(e.to_string()))?
        };
        write_atomic(dest, content.as_bytes())
            .map_err(|e| SearchAccuracyExportError::Write(e.to_string()))
    }

    /// 原子写入当前明细；序列化或写入失败仅告警。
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

/// 裁剪并迁移旧版 `isFirst` 明细；返回是否检测到旧格式。
///
/// 旧版没有首位候选项显示名，最后一次 `isFirst=false` 及其之前的数据不可无损转换，
/// 一并删除；剩余明细移除 `isFirst`，交由 `AccuracyEntry` 反序列化。
fn migrate_legacy_records(value: &mut serde_json::Value) -> bool {
    let Some(records) = value
        .get_mut("records")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return false;
    };
    if !records.iter().any(|entry| entry.get("isFirst").is_some()) {
        return false;
    }
    let keep_from = records
        .iter()
        .rposition(|entry| entry.get("isFirst").and_then(serde_json::Value::as_bool) == Some(false))
        .map_or(0, |index| index + 1);
    records.drain(..keep_from);
    for entry in records.iter_mut() {
        if let Some(object) = entry.as_object_mut() {
            object.remove("isFirst");
        }
    }
    true
}

/// 读取统计文件；缺失、为空或解析失败时返回空明细。
///
/// 旧版逐条 `isFirst` 记录载入时裁剪并迁移为当前格式。
/// 参数：storage - 宿主文件服务（统计文件位于配置作用域）。
/// 返回：`(明细, 是否需要回写迁移后的新格式)`。
fn read_record(storage: &HostStorage) -> (AccuracyRecord, bool) {
    let content = match storage.read_text(StorageArea::Config, STATS_FILE_NAME) {
        Ok(Some(content)) => content,
        Ok(None) => {
            debug!("搜索准确率统计文件不存在，按空统计启动");
            return (AccuracyRecord::default(), false);
        }
        Err(e) => {
            warn!("搜索准确率统计文件读取失败，按空统计启动: {}", e);
            return (AccuracyRecord::default(), false);
        }
    };
    if content.trim().is_empty() {
        return (AccuracyRecord::default(), false);
    }
    let mut value: serde_json::Value = match serde_json::from_str(&content) {
        Ok(value) => value,
        Err(e) => {
            warn!(
                "搜索准确率统计文件解析失败，按空统计启动: {}, 错误: {}",
                STATS_FILE_NAME, e
            );
            return (AccuracyRecord::default(), false);
        }
    };
    let migrated = migrate_legacy_records(&mut value);
    match serde_json::from_value::<AccuracyRecord>(value) {
        Ok(record) => (record, migrated),
        Err(e) => {
            warn!(
                "搜索准确率统计文件解析失败，按空统计启动: {}, 错误: {}",
                STATS_FILE_NAME, e
            );
            (AccuracyRecord::default(), false)
        }
    }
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

    /// 连续记录后计数与排行正确，且重启（重新载入）后统计保留。
    #[test]
    fn record_accumulates_and_survives_reload() {
        let dir = tempfile::tempdir().unwrap();
        let stats = SearchAccuracyStats::load(temp_storage(dir.path()));

        stats.record("q-a", "A", "C:/Apps/A.exe", None);
        stats.record("q-b", "B", "C:/Apps/B.exe", Some("A"));
        stats.record("q-c", "C", "C:/Apps/C.exe", None);

        let snapshot = stats.snapshot();
        assert_eq!((snapshot.total, snapshot.success), (3, 2));
        assert_eq!(
            snapshot
                .top_launches
                .iter()
                .map(|entry| (entry.candidate.as_str(), entry.count))
                .collect::<Vec<_>>(),
            vec![("A", 1), ("B", 1), ("C", 1)]
        );
        assert_eq!(
            snapshot
                .top_non_first_launches
                .iter()
                .map(|entry| (entry.candidate.as_str(), entry.count))
                .collect::<Vec<_>>(),
            vec![("B", 1)]
        );

        let reloaded = SearchAccuracyStats::load(temp_storage(dir.path())).snapshot();
        assert_eq!((reloaded.total, reloaded.success), (3, 2));
        assert_eq!(reloaded.top_launches.len(), 3);
        assert_eq!(reloaded.top_launches[0].candidate, "A");
        assert_eq!(reloaded.top_non_first_launches.len(), 1);
        assert_eq!(reloaded.top_non_first_launches[0].candidate, "B");
    }

    /// 排行按目标聚合：同一目标累计次数取最新显示名；非首项排行只含首位候选项字段有值的记录；超过上限截断。
    #[test]
    fn snapshot_ranks_by_target_with_limit() {
        let dir = tempfile::tempdir().unwrap();
        let stats = SearchAccuracyStats::load(temp_storage(dir.path()));

        for index in 0..12 {
            stats.record(
                "q",
                &format!("App{index}"),
                &format!("C:/Apps/{index}.exe"),
                None,
            );
        }
        stats.record("q", "App0-renamed", "C:/Apps/0.exe", Some("首位应用"));
        stats.record("q", "App0-renamed", "C:/Apps/0.exe", Some("首位应用"));

        let snapshot = stats.snapshot();
        assert_eq!((snapshot.total, snapshot.success), (14, 12));
        assert_eq!(snapshot.top_launches.len(), TOP_RANKING_LIMIT);
        assert_eq!(snapshot.top_launches[0].candidate, "App0-renamed");
        assert_eq!(snapshot.top_launches[0].count, 3);
        assert_eq!(snapshot.top_non_first_launches.len(), 1);
        assert_eq!(snapshot.top_non_first_launches[0].candidate, "App0-renamed");
        assert_eq!(snapshot.top_non_first_launches[0].count, 2);
    }

    /// 缺失或损坏的统计文件按空统计启动，不阻断载入。
    #[test]
    fn missing_or_corrupted_file_starts_empty() {
        let dir = tempfile::tempdir().unwrap();
        let missing = SearchAccuracyStats::load(temp_storage(dir.path())).snapshot();
        assert_eq!((missing.total, missing.success), (0, 0));
        assert!(missing.top_launches.is_empty());
        assert!(missing.top_non_first_launches.is_empty());

        std::fs::write(dir.path().join(STATS_FILE_NAME), "{not json").unwrap();
        let corrupted = SearchAccuracyStats::load(temp_storage(dir.path())).snapshot();
        assert_eq!((corrupted.total, corrupted.success), (0, 0));
        assert!(corrupted.top_launches.is_empty());
        assert!(corrupted.top_non_first_launches.is_empty());
    }

    /// 导出写出聚合字段 + 按记录顺序排列的全量明细。
    #[test]
    fn export_writes_snapshot_and_records_json() {
        let dir = tempfile::tempdir().unwrap();
        let stats = SearchAccuracyStats::load(temp_storage(dir.path()));
        stats.record("viv", "Vivaldi", "C:/Apps/Vivaldi.lnk", None);
        stats.record("note", "Notepad", "C:/Apps/Notepad.exe", Some("Vivaldi"));
        stats.record("viv", "Vivaldi", "C:/Apps/Vivaldi.lnk", None);

        let dest = dir.path().join("export/search_accuracy.json");
        stats.export(&dest).expect("导出应成功");

        let content = std::fs::read_to_string(&dest).unwrap();
        let value: serde_json::Value = serde_json::from_str(&content).unwrap();
        assert_eq!(value["total"], 3);
        assert_eq!(value["success"], 2);
        assert!(value.get("lastIdentifier").is_none());
        assert_eq!(value["topLaunches"][0]["candidate"], "Vivaldi");
        assert_eq!(value["topLaunches"][0]["count"], 2);
        assert_eq!(value["topNonFirstLaunches"][0]["candidate"], "Notepad");
        assert_eq!(value["topNonFirstLaunches"][0]["count"], 1);
        assert_eq!(value["records"][0]["query"], "viv");
        assert_eq!(value["records"][0]["candidate"], "Vivaldi");
        assert_eq!(value["records"][0]["target"], "C:/Apps/Vivaldi.lnk");
        assert!(value["records"][0].get("isFirst").is_none());
        assert!(value["records"][0].get("firstCandidate").is_none());
        assert_eq!(value["records"][1]["query"], "note");
        assert_eq!(value["records"][1]["candidate"], "Notepad");
        assert_eq!(value["records"][1]["firstCandidate"], "Vivaldi");
        assert!(value["records"][1].get("isFirst").is_none());
    }

    /// 旧格式按最后一次非首位启动裁剪：删除该条及之前数据，并把剩余记录迁移为当前格式回写。
    #[test]
    fn legacy_entries_trimmed_through_last_miss_and_rewritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STATS_FILE_NAME);
        std::fs::write(
            &path,
            r#"{
                "records": [
                    { "query": "a", "candidate": "A", "target": "a", "isFirst": true },
                    { "query": "b", "candidate": "B", "target": "b", "isFirst": false },
                    { "query": "c", "candidate": "C", "target": "c", "isFirst": true },
                    { "query": "d", "candidate": "D", "target": "d", "isFirst": false },
                    { "query": "e", "candidate": "E", "target": "e", "isFirst": true }
                ]
            }"#,
        )
        .unwrap();

        let snapshot = SearchAccuracyStats::load(temp_storage(dir.path())).snapshot();
        assert_eq!((snapshot.total, snapshot.success), (1, 1));
        assert_eq!(snapshot.top_launches[0].candidate, "E");
        assert!(snapshot.top_non_first_launches.is_empty());

        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let records = value["records"].as_array().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["candidate"], "E");
        assert!(records[0].get("isFirst").is_none());
        assert!(records[0].get("firstCandidate").is_none());
    }

    /// 旧格式全部为首位命中时保留全部记录，仅删除 isFirst 并转为当前格式。
    #[test]
    fn legacy_first_hit_entries_convert_without_trimming() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STATS_FILE_NAME);
        std::fs::write(
            &path,
            r#"{
                "records": [
                    { "query": "a", "candidate": "A", "target": "a", "isFirst": true },
                    { "query": "b", "candidate": "B", "target": "b", "isFirst": true }
                ]
            }"#,
        )
        .unwrap();

        let snapshot = SearchAccuracyStats::load(temp_storage(dir.path())).snapshot();
        assert_eq!((snapshot.total, snapshot.success), (2, 2));
        assert!(snapshot.top_non_first_launches.is_empty());

        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let records = value["records"].as_array().unwrap();
        assert_eq!(records.len(), 2);
        assert!(records.iter().all(|record| record.get("isFirst").is_none()));
    }

    /// 旧的纯聚合计数文件（无明细）按空统计载入：聚合由明细派生，无法还原历史明细。
    #[test]
    fn legacy_aggregate_file_loads_empty() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(STATS_FILE_NAME),
            r#"{ "total": 8, "success": 8, "lastIdentifier": "x" }"#,
        )
        .unwrap();

        let snapshot = SearchAccuracyStats::load(temp_storage(dir.path())).snapshot();
        assert_eq!((snapshot.total, snapshot.success), (0, 0));
        assert!(snapshot.top_launches.is_empty());
        assert!(snapshot.top_non_first_launches.is_empty());
    }
}
