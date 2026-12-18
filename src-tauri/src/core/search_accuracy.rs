use crate::core::storage::{HostStorage, StorageArea};
use crate::utils::atomic_file::write_atomic;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use tracing::{debug, warn};

/// 统计文件名（JSONL 追加日志）—— 与用户配置、组件运行态同目录，但独立成文件读写。
const STATS_FILE_NAME: &str = "search_accuracy.jsonl";

/// 统计明细格式版本；版本不匹配的历史明细不再载入，留在文件中不迁移。
const STATS_SCHEMA_VERSION: u32 = 2;

/// 排行快照保留的目标数量上限，避免 IPC 每次广播随历史目标数无限增长。
const TOP_RANKING_LIMIT: usize = 10;

/// 查询串与目标候选项搜索关键字的子串关系 —— 非布尔记录，保留命中关键字信息便于后续分析。
///
/// 由 `QueryKeywordMatch::classify` 在候选项成功启动时生成，随明细落盘与导出；
/// 快照中的子串命中数与可比较数均由该字段派生。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum QueryKeywordMatch {
    /// 查询串是某个搜索关键字的子串。
    Substring {
        /// 命中的搜索关键字原文（多个命中时取完全相等或最短者）。
        #[serde(rename = "keyword", default)]
        keyword: String,
        /// 查询串与命中关键字在归一化后完全相等。
        #[serde(rename = "exact", default)]
        exact: bool,
    },
    /// 查询串非空，但不是任何搜索关键字的子串（体现当前算法额外召回能力）。
    NoSubstring,
    /// 查询串为空或仅含空白，不参与直接子串匹配率统计。
    EmptyQuery,
}

impl QueryKeywordMatch {
    /// 判定已归一化查询串与已归一化关键词列表的子串关系。
    ///
    /// 参数：normalized_query - 经 `normalize_search_text` 处理的查询串；
    ///       normalized_keywords - 经 `normalize_search_text` 处理的候选关键字列表。
    /// 返回：空查询返回 `EmptyQuery`；命中时优先完全相等，其次最短的包含关键字；
    ///       未命中任何关键字返回 `NoSubstring`。
    pub fn classify(normalized_query: &str, normalized_keywords: &[String]) -> Self {
        if normalized_query.is_empty() {
            return Self::EmptyQuery;
        }
        let mut shortest_partial: Option<(usize, &str)> = None;
        for keyword in normalized_keywords {
            if keyword == normalized_query {
                return Self::Substring {
                    keyword: keyword.clone(),
                    exact: true,
                };
            }
            if keyword.contains(normalized_query) {
                let length = keyword.chars().count();
                if shortest_partial.is_none_or(|(best, _)| length < best) {
                    shortest_partial = Some((length, keyword.as_str()));
                }
            }
        }
        match shortest_partial {
            Some((_, keyword)) => Self::Substring {
                keyword: keyword.to_string(),
                exact: false,
            },
            None => Self::NoSubstring,
        }
    }

    /// 是否属于直接子串命中（子串匹配率分子）。
    fn is_substring(&self) -> bool {
        matches!(self, Self::Substring { .. })
    }

    /// 是否参与直接子串匹配率分母（空查询与缺失记录不参与；聚合侧仅统计首位命中记录）。
    fn is_eligible(&self) -> bool {
        matches!(self, Self::Substring { .. } | Self::NoSubstring)
    }
}

/// 一次候选项成功启动的明细 —— 查询文本、候选项显示名与执行目标、
/// 非首位启动时的首位候选项显示名、查询串与目标搜索关键字的子串关系。
///
/// 仅限 `search_accuracy` 模块内使用（JSONL 单行、导出与测试共用同一形状）；
/// 聚合计数由明细派生，不单独存储。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct AccuracyEntry {
    /// 明细格式版本；载入时与当前版本不一致的历史记录整体丢弃。
    #[serde(rename = "schemaVersion", default)]
    schema_version: u32,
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
    /// 查询串与目标候选项搜索关键字的子串关系；缺失表示未记录（不参与子串基线）。
    #[serde(rename = "keywordMatch", default)]
    keyword_match: Option<QueryKeywordMatch>,
}

/// 统计运行时状态 —— 启动明细与 JSONL 追加日志句柄。
///
/// 仅由 `SearchAccuracyStats` 在统计锁内读写；明细是唯一权威，
/// 快照与导出均由 `records` 派生。
struct AccuracyState {
    /// 按记录顺序排列的全部成功启动明细；与 JSONL 有效行一一对应。
    records: Vec<AccuracyEntry>,
    /// JSONL 追加日志句柄；`None` 表示尚未打开或上次打开/写入失败待重开。
    log_file: Option<File>,
    /// 上次追加失败可能留下未以换行结束的残片，下次写入前补换行分隔。
    needs_separator: bool,
}

/// 搜索启动排行项 —— 按执行目标聚合后的候选项显示名与启动次数（跨 IPC 序列化）。
///
/// 仅由 `AccuracyState::to_snapshot` 构造并经 `SearchAccuracySnapshot`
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
/// 仅由 `AccuracyState::to_snapshot` 构造，命令层直接透传；
/// 首位命中率由前端用 `success / total` 得出，直接子串匹配率由首位命中记录中的
/// `substringMatches / substringEligible` 得出。
#[derive(Debug, Clone, Serialize)]
pub struct SearchAccuracySnapshot {
    /// 候选项被成功启动的总次数。
    #[serde(rename = "total")]
    pub total: u64,
    /// 其中排序列表第 1 项被启动的次数。
    #[serde(rename = "success")]
    pub success: u64,
    /// 首位命中记录中，查询串是目标候选项搜索关键字子串的次数（空查询与非首位启动不计）。
    #[serde(rename = "substringMatches")]
    pub substring_matches: u64,
    /// 参与直接子串匹配率分母的首位命中记录次数（非空查询且已记录关系）。
    #[serde(rename = "substringEligible")]
    pub substring_eligible: u64,
    /// 启动次数最多的软件排行（按目标聚合，次数降序，最多 `TOP_RANKING_LIMIT` 项）。
    #[serde(rename = "topLaunches")]
    pub top_launches: Vec<SearchAccuracyRankingEntry>,
    /// 非首位启动次数最多的软件排行（仅统计首位候选项字段有值的记录）。
    #[serde(rename = "topNonFirstLaunches")]
    pub top_non_first_launches: Vec<SearchAccuracyRankingEntry>,
}

/// 统计导出内容 —— 聚合快照 + 全量启动明细。
///
/// 仅由 `AccuracyState::to_export` 构造，供 `SearchAccuracyStats::export` 序列化；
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

impl AccuracyState {
    /// 以载入的明细构造统计状态；追加日志句柄延迟到首次记录时打开。
    /// 参数：records - 从 JSONL 载入的有效启动明细。
    /// 返回：未打开日志句柄的统计状态。
    fn new(records: Vec<AccuracyEntry>) -> Self {
        Self {
            records,
            log_file: None,
            needs_separator: false,
        }
    }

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
        // 直接子串匹配率只统计首位命中记录：非首位启动反映排序结果，不纳入匹配质量口径。
        let substring_eligible = self
            .records
            .iter()
            .filter(|entry| entry.first_candidate.is_none())
            .filter_map(|entry| entry.keyword_match.as_ref())
            .filter(|relation| relation.is_eligible())
            .count() as u64;
        let substring_matches = self
            .records
            .iter()
            .filter(|entry| entry.first_candidate.is_none())
            .filter_map(|entry| entry.keyword_match.as_ref())
            .filter(|relation| relation.is_substring())
            .count() as u64;
        SearchAccuracySnapshot {
            total: self.records.len() as u64,
            success: self
                .records
                .iter()
                .filter(|entry| entry.first_candidate.is_none())
                .count() as u64,
            substring_matches,
            substring_eligible,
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

/// 搜索准确率统计 —— 维护逐条启动明细并追加落盘到 JSONL 日志。
///
/// 由 bootstrap 构造并注入 SessionDispatcher：写入口只有 `record`
/// （候选项执行成功后调用），读入口只有 `snapshot`（IPC 命令）。
/// 聚合计数由明细派生，不单独存储。
pub struct SearchAccuracyStats {
    /// 宿主文件服务（统计固定落在配置作用域的独立 JSONL 文件中）。
    storage: Arc<HostStorage>,
    /// 内存明细与追加日志句柄；Mutex 保证记录顺序与日志行顺序一致，
    /// 仅在载入与 `record` 时写入。
    state: Mutex<AccuracyState>,
}

impl SearchAccuracyStats {
    /// 载入统计日志。
    ///
    /// 参数：storage - 宿主文件服务（统计文件写在配置作用域）。
    /// 返回：统计实例；旧版统计文件不再读取、保持原样；JSONL 中存在旧格式版本时跳过，
    ///       坏行按有效行恢复，必要时触发一次原子修复重写。
    pub fn load(storage: Arc<HostStorage>) -> Self {
        let (records, needs_repair) = read_entries(&storage);
        if needs_repair {
            rewrite_entries(&storage, &records);
        }
        let path = storage.root(StorageArea::Config).join(STATS_FILE_NAME);
        let stats = Self {
            storage,
            state: Mutex::new(AccuracyState::new(records)),
        };
        let snapshot = stats.snapshot();
        debug!(
            "搜索准确率统计已载入: {:?}, 启动 {} 次 / 首位命中 {} 次 / 首位命中内直接子串 {} 次",
            path, snapshot.total, snapshot.success, snapshot.substring_matches
        );
        stats
    }

    /// 记录一次候选项成功启动。
    ///
    /// 参数：query - 发起确认时输入栏中的查询文本；candidate - 候选项显示名；
    ///       target - 候选项执行目标原文；first_candidate - 列表首位候选项显示名
    ///       （None 表示本次启动项即首位）；keyword_match - 查询串与目标候选项
    ///       搜索关键字的子串关系。
    /// 返回：记录后的最新快照（供推送方广播实时统计）。
    /// 说明：向 JSONL 日志追加一行明细，聚合计数由明细派生；
    /// 打开/写入失败仅告警——统计可再累积，不影响执行结果。
    pub fn record(
        &self,
        query: &str,
        candidate: &str,
        target: &str,
        first_candidate: Option<&str>,
        keyword_match: QueryKeywordMatch,
    ) -> SearchAccuracySnapshot {
        // 持锁追加：保证内存明细顺序与 JSONL 行顺序一致，单写者无并发覆盖。
        let mut state = self.state.lock();
        let entry = AccuracyEntry {
            schema_version: STATS_SCHEMA_VERSION,
            query: query.to_string(),
            candidate: candidate.to_string(),
            target: target.to_string(),
            first_candidate: first_candidate.map(str::to_string),
            keyword_match: Some(keyword_match),
        };
        let line = serde_json::to_string(&entry);
        state.records.push(entry);
        match line {
            Ok(line) => self.append_line(&mut state, &line),
            Err(e) => warn!("搜索准确率统计序列化失败: {}, 错误: {}", STATS_FILE_NAME, e),
        }
        state.to_snapshot()
    }

    /// 读取统计快照（IPC 命令使用）。
    /// 返回：由明细派生的计数与排行投影。
    pub fn snapshot(&self) -> SearchAccuracySnapshot {
        self.state.lock().to_snapshot()
    }

    /// 将当前统计导出为 JSON 文件（聚合快照 + 全量明细）。
    /// 参数：dest - 目标文件路径（父目录不存在时自动创建，已存在时覆盖）。
    /// 返回：Ok(()) 或序列化/写入错误。
    pub fn export(&self, dest: &Path) -> Result<(), SearchAccuracyExportError> {
        // 持锁序列化后立即释放；目标文件写入不持有统计锁。
        let content = {
            let state = self.state.lock();
            serde_json::to_string_pretty(&state.to_export())
                .map_err(|e| SearchAccuracyExportError::Serialize(e.to_string()))?
        };
        write_atomic(dest, content.as_bytes())
            .map_err(|e| SearchAccuracyExportError::Write(e.to_string()))
    }

    /// 向 JSONL 日志追加一行（持锁调用）；打开或写入失败仅告警。
    ///
    /// 参数：state - 已加锁的统计状态；line - 不含换行的单条明细 JSON。
    /// 返回：无；写入失败时关闭句柄并标记下次写入前补换行分隔。
    fn append_line(&self, state: &mut AccuracyState, line: &str) {
        if state.log_file.is_none() {
            match self
                .storage
                .open_append(StorageArea::Config, STATS_FILE_NAME)
            {
                Ok(file) => state.log_file = Some(file),
                Err(e) => {
                    warn!("搜索准确率统计打开失败: {}, 错误: {}", STATS_FILE_NAME, e);
                    return;
                }
            }
        }
        let mut buffer = String::with_capacity(line.len() + 2);
        if state.needs_separator {
            buffer.push('\n');
        }
        buffer.push_str(line);
        buffer.push('\n');
        let write_result = match state.log_file.as_mut() {
            Some(file) => file.write_all(buffer.as_bytes()),
            None => return,
        };
        match write_result {
            Ok(()) => state.needs_separator = false,
            Err(e) => {
                // 写入可能只落下一段残片：关闭句柄，下次重开并在行首补换行分隔。
                state.needs_separator = true;
                state.log_file = None;
                warn!("搜索准确率统计写入失败: {}, 错误: {}", STATS_FILE_NAME, e);
            }
        }
    }
}

/// 逐行读取 JSONL 统计日志；无效行记告警并跳过。
///
/// 参数：storage - 宿主文件服务（统计文件位于配置作用域）。
/// 返回：`(有效明细, 是否存在需原子修复重写的无效行)`。
fn read_entries(storage: &HostStorage) -> (Vec<AccuracyEntry>, bool) {
    let content = match storage.read_text(StorageArea::Config, STATS_FILE_NAME) {
        Ok(Some(content)) => content,
        Ok(None) => {
            debug!("搜索准确率统计文件不存在，按空统计启动");
            return (Vec::new(), false);
        }
        Err(e) => {
            warn!("搜索准确率统计文件读取失败，按空统计启动: {}", e);
            return (Vec::new(), false);
        }
    };
    if content.trim().is_empty() {
        return (Vec::new(), false);
    }
    let mut entries = Vec::new();
    let mut needs_repair = false;
    for (index, line) in content.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match serde_json::from_str::<AccuracyEntry>(line) {
            Ok(entry) if entry.schema_version == STATS_SCHEMA_VERSION => entries.push(entry),
            Ok(entry) => {
                debug!(
                    "搜索准确率统计第 {} 行格式版本不兼容（{} != {}），已跳过",
                    index + 1,
                    entry.schema_version,
                    STATS_SCHEMA_VERSION
                );
            }
            Err(e) => {
                needs_repair = true;
                warn!(
                    "搜索准确率统计第 {} 行解析失败，已跳过: {}, 错误: {}",
                    index + 1,
                    STATS_FILE_NAME,
                    e
                );
            }
        }
    }
    (entries, needs_repair)
}

/// 原子重写 JSONL 日志（坏行修复用）；逐条写入单行 JSON 并以换行结尾。
///
/// 参数：storage - 宿主文件服务；entries - 需要保留的有效明细。
/// 返回：无；序列化或原子写失败仅告警（内存数据仍有效）。
fn rewrite_entries(storage: &HostStorage, entries: &[AccuracyEntry]) {
    let mut content = String::new();
    for entry in entries {
        match serde_json::to_string(entry) {
            Ok(line) => {
                content.push_str(&line);
                content.push('\n');
            }
            Err(e) => {
                warn!(
                    "搜索准确率统计修复序列化失败: {}, 错误: {}",
                    STATS_FILE_NAME, e
                );
                return;
            }
        }
    }
    if let Err(e) = storage.write_atomic(StorageArea::Config, STATS_FILE_NAME, content.as_bytes()) {
        warn!(
            "搜索准确率统计修复写入失败: {}, 错误: {}",
            STATS_FILE_NAME, e
        );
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

    /// 连续记录后计数与排行正确，JSONL 逐行追加且重启重新载入后统计保留。
    #[test]
    fn record_accumulates_and_survives_reload() {
        let dir = tempfile::tempdir().unwrap();
        let stats = SearchAccuracyStats::load(temp_storage(dir.path()));

        stats.record(
            "q-a",
            "A",
            "C:/Apps/A.exe",
            None,
            QueryKeywordMatch::Substring {
                keyword: "q-a".to_string(),
                exact: true,
            },
        );
        stats.record(
            "q-b",
            "B",
            "C:/Apps/B.exe",
            Some("A"),
            QueryKeywordMatch::NoSubstring,
        );
        stats.record(
            "q-c",
            "C",
            "C:/Apps/C.exe",
            None,
            QueryKeywordMatch::EmptyQuery,
        );

        let snapshot = stats.snapshot();
        assert_eq!((snapshot.total, snapshot.success), (3, 2));
        assert_eq!(
            (snapshot.substring_matches, snapshot.substring_eligible),
            (1, 1)
        );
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

        let log = std::fs::read_to_string(dir.path().join(STATS_FILE_NAME)).unwrap();
        let lines: Vec<serde_json::Value> = log
            .lines()
            .map(|line| serde_json::from_str(line).expect("每行应为合法 JSON"))
            .collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["schemaVersion"], STATS_SCHEMA_VERSION);
        assert_eq!(lines[0]["candidate"], "A");
        assert!(lines[0].get("firstCandidate").is_none());
        assert_eq!(lines[0]["keywordMatch"]["kind"], "substring");
        assert_eq!(lines[0]["keywordMatch"]["keyword"], "q-a");
        assert_eq!(lines[0]["keywordMatch"]["exact"], true);
        assert_eq!(lines[1]["firstCandidate"], "A");
        assert_eq!(lines[1]["keywordMatch"]["kind"], "noSubstring");
        assert_eq!(lines[2]["keywordMatch"]["kind"], "emptyQuery");

        let restarted = SearchAccuracyStats::load(temp_storage(dir.path()));
        let reloaded = restarted.snapshot();
        assert_eq!((reloaded.total, reloaded.success), (3, 2));
        assert_eq!(
            (reloaded.substring_matches, reloaded.substring_eligible),
            (1, 1)
        );
        assert_eq!(reloaded.top_launches.len(), 3);
        assert_eq!(reloaded.top_launches[0].candidate, "A");
        assert_eq!(reloaded.top_non_first_launches.len(), 1);
        assert_eq!(reloaded.top_non_first_launches[0].candidate, "B");

        restarted.record(
            "q-d",
            "D",
            "C:/Apps/D.exe",
            Some("A"),
            QueryKeywordMatch::NoSubstring,
        );
        let log = std::fs::read_to_string(dir.path().join(STATS_FILE_NAME)).unwrap();
        assert_eq!(log.lines().count(), 4);
    }

    /// 子串关系判定：空查询、完全相等、部分匹配（优先最短）与未命中（输入均已归一化）。
    #[test]
    fn query_keyword_match_classifies_relations() {
        let keywords = vec![
            "vivaldi browser".to_string(),
            "vivaldi".to_string(),
            "v".to_string(),
        ];
        assert_eq!(
            QueryKeywordMatch::classify("vivaldi", &keywords),
            QueryKeywordMatch::Substring {
                keyword: "vivaldi".to_string(),
                exact: true
            }
        );
        assert_eq!(
            QueryKeywordMatch::classify("viv", &keywords),
            QueryKeywordMatch::Substring {
                keyword: "vivaldi".to_string(),
                exact: false
            }
        );
        assert_eq!(
            QueryKeywordMatch::classify("qq", &keywords),
            QueryKeywordMatch::NoSubstring
        );
        assert_eq!(
            QueryKeywordMatch::classify("", &keywords),
            QueryKeywordMatch::EmptyQuery
        );
    }

    /// 直接子串匹配率只统计首位命中记录：非首位启动与空查询均不计入分子或分母。
    #[test]
    fn substring_counts_only_first_candidate_hits() {
        let dir = tempfile::tempdir().unwrap();
        let stats = SearchAccuracyStats::load(temp_storage(dir.path()));

        // 首位命中 + 子串命中：计入分子与分母。
        stats.record(
            "app",
            "App",
            "C:/Apps/App.exe",
            None,
            QueryKeywordMatch::Substring {
                keyword: "app".to_string(),
                exact: true,
            },
        );
        // 首位命中 + 非子串：只计入分母。
        stats.record(
            "apx",
            "App",
            "C:/Apps/App.exe",
            None,
            QueryKeywordMatch::NoSubstring,
        );
        // 非首位命中 + 子串：分子分母均不计入。
        stats.record(
            "app",
            "App",
            "C:/Apps/App.exe",
            Some("首位应用"),
            QueryKeywordMatch::Substring {
                keyword: "app".to_string(),
                exact: true,
            },
        );
        // 非首位命中 + 非子串：分子分母均不计入。
        stats.record(
            "apx",
            "App",
            "C:/Apps/App.exe",
            Some("首位应用"),
            QueryKeywordMatch::NoSubstring,
        );
        // 首位命中 + 空查询：分子分母均不计入。
        stats.record(
            "",
            "App",
            "C:/Apps/App.exe",
            None,
            QueryKeywordMatch::EmptyQuery,
        );

        let snapshot = stats.snapshot();
        assert_eq!((snapshot.total, snapshot.success), (5, 3));
        assert_eq!(
            (snapshot.substring_matches, snapshot.substring_eligible),
            (1, 2)
        );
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
                QueryKeywordMatch::NoSubstring,
            );
        }
        stats.record(
            "q",
            "App0-renamed",
            "C:/Apps/0.exe",
            Some("首位应用"),
            QueryKeywordMatch::NoSubstring,
        );
        stats.record(
            "q",
            "App0-renamed",
            "C:/Apps/0.exe",
            Some("首位应用"),
            QueryKeywordMatch::NoSubstring,
        );

        let snapshot = stats.snapshot();
        assert_eq!((snapshot.total, snapshot.success), (14, 12));
        assert_eq!(snapshot.top_launches.len(), TOP_RANKING_LIMIT);
        assert_eq!(snapshot.top_launches[0].candidate, "App0-renamed");
        assert_eq!(snapshot.top_launches[0].count, 3);
        assert_eq!(snapshot.top_non_first_launches.len(), 1);
        assert_eq!(snapshot.top_non_first_launches[0].candidate, "App0-renamed");
        assert_eq!(snapshot.top_non_first_launches[0].count, 2);
    }

    /// 缺失、损坏或截断尾行的统计日志按有效行启动，坏行触发原子修复清理。
    #[test]
    fn missing_or_corrupted_file_starts_empty() {
        let dir = tempfile::tempdir().unwrap();
        let missing = SearchAccuracyStats::load(temp_storage(dir.path())).snapshot();
        assert_eq!((missing.total, missing.success), (0, 0));
        assert_eq!(
            (missing.substring_matches, missing.substring_eligible),
            (0, 0)
        );
        assert!(missing.top_launches.is_empty());
        assert!(missing.top_non_first_launches.is_empty());

        let path = dir.path().join(STATS_FILE_NAME);
        std::fs::write(&path, "{not json").unwrap();
        let corrupted = SearchAccuracyStats::load(temp_storage(dir.path())).snapshot();
        assert_eq!((corrupted.total, corrupted.success), (0, 0));
        assert_eq!(
            (corrupted.substring_matches, corrupted.substring_eligible),
            (0, 0)
        );
        assert!(corrupted.top_launches.is_empty());
        assert!(corrupted.top_non_first_launches.is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
    }

    /// 有效行之后的坏行与无换行截断尾行被跳过，文件原子修复为仅含有效行。
    #[test]
    fn invalid_and_truncated_lines_are_skipped_and_repaired() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STATS_FILE_NAME);
        let first = r#"{"schemaVersion":2,"query":"q-a","candidate":"A","target":"C:/Apps/A.exe"}"#;
        let second = r#"{"schemaVersion":2,"query":"q-b","candidate":"B","target":"C:/Apps/B.exe","firstCandidate":"A"}"#;
        std::fs::write(
            &path,
            format!("{first}\n{{broken}}\n{second}\n{{\"query\":\"q-c\""),
        )
        .unwrap();

        let snapshot = SearchAccuracyStats::load(temp_storage(dir.path())).snapshot();
        assert_eq!((snapshot.total, snapshot.success), (2, 1));
        assert_eq!(
            (snapshot.substring_matches, snapshot.substring_eligible),
            (0, 0)
        );
        assert_eq!(snapshot.top_launches.len(), 2);

        let repaired = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = repaired.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(lines[0]).unwrap()["candidate"],
            "A"
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(lines[1]).unwrap()["firstCandidate"],
            "A"
        );
    }

    /// 导出写出聚合字段 + 按记录顺序排列的全量明细。
    #[test]
    fn export_writes_snapshot_and_records_json() {
        let dir = tempfile::tempdir().unwrap();
        let stats = SearchAccuracyStats::load(temp_storage(dir.path()));
        stats.record(
            "viv",
            "Vivaldi",
            "C:/Apps/Vivaldi.lnk",
            None,
            QueryKeywordMatch::Substring {
                keyword: "vivaldi".to_string(),
                exact: false,
            },
        );
        stats.record(
            "note",
            "Notepad",
            "C:/Apps/Notepad.exe",
            Some("Vivaldi"),
            QueryKeywordMatch::NoSubstring,
        );
        stats.record(
            "viv",
            "Vivaldi",
            "C:/Apps/Vivaldi.lnk",
            None,
            QueryKeywordMatch::Substring {
                keyword: "vivaldi".to_string(),
                exact: false,
            },
        );

        let dest = dir.path().join("export/search_accuracy.json");
        stats.export(&dest).expect("导出应成功");

        let content = std::fs::read_to_string(&dest).unwrap();
        let value: serde_json::Value = serde_json::from_str(&content).unwrap();
        assert_eq!(value["total"], 3);
        assert_eq!(value["success"], 2);
        assert_eq!(value["substringMatches"], 2);
        assert_eq!(value["substringEligible"], 2);
        assert!(value.get("lastIdentifier").is_none());
        assert_eq!(value["topLaunches"][0]["candidate"], "Vivaldi");
        assert_eq!(value["topLaunches"][0]["count"], 2);
        assert_eq!(value["topNonFirstLaunches"][0]["candidate"], "Notepad");
        assert_eq!(value["topNonFirstLaunches"][0]["count"], 1);
        assert_eq!(value["records"][0]["query"], "viv");
        assert_eq!(value["records"][0]["candidate"], "Vivaldi");
        assert_eq!(value["records"][0]["target"], "C:/Apps/Vivaldi.lnk");
        assert!(value["records"][0].get("firstCandidate").is_none());
        assert_eq!(value["records"][0]["keywordMatch"]["kind"], "substring");
        assert_eq!(value["records"][0]["keywordMatch"]["keyword"], "vivaldi");
        assert_eq!(value["records"][0]["keywordMatch"]["exact"], false);
        assert_eq!(value["records"][1]["query"], "note");
        assert_eq!(value["records"][1]["candidate"], "Notepad");
        assert_eq!(value["records"][1]["firstCandidate"], "Vivaldi");
        assert_eq!(value["records"][1]["keywordMatch"]["kind"], "noSubstring");
    }
}
