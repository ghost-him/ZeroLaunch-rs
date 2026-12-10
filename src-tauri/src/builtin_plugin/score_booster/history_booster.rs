use crate::core::config::setting_builders::SchemaBuilder;
use async_trait::async_trait;
use dashmap::DashMap;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use tracing::{error, warn};
use zerolaunch_plugin_api::config::{
    ComponentCore, ComponentType, ConfigError, Configurable, SettingDefinition,
};
use zerolaunch_plugin_api::{
    CachedCandidateData, CandidateId, ScoreBooster, ScoreDetail, ScoreDetailKind, ScoredCandidate,
};

/// 近期习惯保留的事件窗口数（由新到旧）。
const RECENT_HABIT_WINDOWS: usize = 7;

/// 每个事件窗口容纳的启动次数；窗口按全局启动事件推进，不按自然日。
const RECENT_HABIT_WINDOW_EVENTS: u64 = 20;

/// 历史记录增强器的强类型配置结构。
///
/// 反序列化自配置文件中 "history-booster" 组件的 settings 段。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryBoosterSettings {
    /// 历史总启动次数的权重；越大影响越强，0 表示关闭。
    #[serde(rename = "history_weight", default = "default_history_weight")]
    pub history_weight: f64,
    /// 近期启动习惯的权重；越大影响越强，0 表示关闭。
    #[serde(
        rename = "recent_habit_weight",
        default = "default_recent_habit_weight"
    )]
    pub recent_habit_weight: f64,
    /// 短期热度的权重；越大影响越强，0 表示关闭。
    #[serde(rename = "temporal_weight", default = "default_temporal_weight")]
    pub temporal_weight: f64,
    /// 短期热度的事件衰减常数（启动次数）；越大衰减越慢。
    #[serde(
        rename = "temporal_event_decay",
        default = "default_temporal_event_decay"
    )]
    pub temporal_event_decay: f64,
}

impl Default for HistoryBoosterSettings {
    fn default() -> Self {
        Self {
            history_weight: default_history_weight(),
            recent_habit_weight: default_recent_habit_weight(),
            temporal_weight: default_temporal_weight(),
            temporal_event_decay: default_temporal_event_decay(),
        }
    }
}

fn default_history_weight() -> f64 {
    0.8
}
fn default_recent_habit_weight() -> f64 {
    1.5
}
fn default_temporal_weight() -> f64 {
    0.5
}
fn default_temporal_event_decay() -> f64 {
    5.0
}

/// 历史记录增强器的持久化运行态快照。
///
/// 由 `HistoryBoosterInner::snapshot` 产出、`HistoryBoosterInner::restore` 消费，
/// 经 ConfigManager 写入独立的运行态文件（与用户配置分离）。仅限本文件内使用。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct HistoryBoosterState {
    /// 近期习惯的事件窗口，由新到旧；每项为该窗口内各目标的启动次数
    #[serde(rename = "recent_windows", default)]
    recent_windows: Vec<HashMap<String, u64>>,
    /// 历史总启动次数：目标标识 → 累计启动次数
    #[serde(rename = "history_launch_time", default)]
    history_launch_time: HashMap<String, u64>,
    /// 最近一次启动所在的事件序号：目标标识 → 全局启动序号
    #[serde(rename = "latest_launch_seq", default)]
    latest_launch_seq: HashMap<String, u64>,
    /// 全局启动事件序号，用于跨重启保持衰减距离连续
    #[serde(rename = "seq", default = "default_launch_seq")]
    seq: u64,
}

/// 运行态序号缺失时的默认值：0，表示尚未记录任何启动事件。
fn default_launch_seq() -> u64 {
    0
}

/// 历史记录增强器内部实现
///
/// 仅限本文件内使用，由 `HistoryBooster` 持有。
#[derive(Debug)]
struct HistoryBoosterInner {
    /// 近期习惯的事件窗口：由新到旧，每窗口累计 `RECENT_HABIT_WINDOW_EVENTS` 次启动
    recent_windows: VecDeque<DashMap<String, u64>>,
    /// 历史总启动次数
    history_launch_time: DashMap<String, u64>,
    /// 最近一次启动所在的事件序号（衰减时钟读数）
    latest_launch_seq: DashMap<String, u64>,
    /// 全局启动事件序号：每次记录启动自增，作为衰减时钟
    seq: u64,
}

impl HistoryBoosterInner {
    fn new() -> Self {
        let mut recent_windows = VecDeque::new();
        recent_windows.push_front(DashMap::new());
        HistoryBoosterInner {
            recent_windows,
            history_launch_time: DashMap::new(),
            latest_launch_seq: DashMap::new(),
            seq: 0,
        }
    }

    /// 记录一次程序启动：推进全局事件序号，更新总次数、最近启动序号与当前事件窗口。
    fn record_launch(&mut self, method_text: &str) {
        let method_key = method_text.to_string();

        self.history_launch_time
            .entry(method_key.clone())
            .and_modify(|count| *count += 1)
            .or_insert(1);

        self.seq += 1;
        self.latest_launch_seq.insert(method_key.clone(), self.seq);

        // 当前窗口已满时先滚动到新窗口，再记录本次启动：
        // 这样窗口末尾的启动仍按最新权重计，直到再发生一整窗事件才降权。
        let front_full = self
            .recent_windows
            .front()
            .map(|window| window.iter().map(|entry| *entry.value()).sum::<u64>())
            .unwrap_or(0)
            >= RECENT_HABIT_WINDOW_EVENTS;
        if front_full {
            self.recent_windows.push_front(DashMap::new());
            while self.recent_windows.len() > RECENT_HABIT_WINDOWS {
                self.recent_windows.pop_back();
            }
        }

        self.recent_windows
            .front_mut()
            .expect("近期习惯至少保留一个事件窗口")
            .entry(method_key)
            .and_modify(|count| *count += 1)
            .or_insert(1);
    }

    /// 计算历史总分（基于所有历史启动次数，对数缩放）
    fn calculate_history_score(&self, method_text: &str) -> f64 {
        if let Some(count) = self.history_launch_time.get(method_text) {
            (*count as f64).ln_1p()
        } else {
            0.0
        }
    }

    /// 计算近期习惯分数（按事件窗口位置衰减，权重 1/1.3^窗口序号）
    fn calculate_recent_habit_score(&self, method_text: &str) -> f64 {
        let mut result: f64 = 0.0;
        let mut k: f64 = 1.0;
        self.recent_windows.iter().for_each(|window| {
            if let Some(count) = window.get(method_text) {
                result += (*count as f64) * k;
            }
            k /= 1.3
        });
        result
    }

    /// 计算短期热度分数（按距上次启动的全局事件距离衰减）
    fn calculate_temporal_score(&self, method_text: &str, event_decay: f64) -> f64 {
        if let Some(last_seq) = self.latest_launch_seq.get(method_text) {
            let distance = self.seq.saturating_sub(*last_seq);
            let k = 6.0;
            k / (1.0 + (distance as f64) / event_decay)
        } else {
            0.0
        }
    }

    /// 导出运行态快照（供 ConfigManager 写入运行态文件）
    fn snapshot(&self) -> HistoryBoosterState {
        HistoryBoosterState {
            recent_windows: self
                .recent_windows
                .iter()
                .map(|window| {
                    window
                        .iter()
                        .map(|e| (e.key().clone(), *e.value()))
                        .collect()
                })
                .collect(),
            history_launch_time: self
                .history_launch_time
                .iter()
                .map(|e| (e.key().clone(), *e.value()))
                .collect(),
            latest_launch_seq: self
                .latest_launch_seq
                .iter()
                .map(|e| (e.key().clone(), *e.value()))
                .collect(),
            seq: self.seq,
        }
    }

    /// 从运行态快照重建内部状态（窗口顺序由新到旧，最少保留一个）
    fn restore(state: HistoryBoosterState) -> Self {
        let mut recent_windows: VecDeque<DashMap<String, u64>> = state
            .recent_windows
            .into_iter()
            .map(|window| window.into_iter().collect())
            .collect();
        if recent_windows.is_empty() {
            recent_windows.push_front(DashMap::new());
        }
        while recent_windows.len() > RECENT_HABIT_WINDOWS {
            recent_windows.pop_back();
        }
        HistoryBoosterInner {
            recent_windows,
            history_launch_time: state.history_launch_time.into_iter().collect(),
            latest_launch_seq: state.latest_launch_seq.into_iter().collect(),
            seq: state.seq,
        }
    }
}

/// 历史记录增强器 - 基于历史启动次数、近期习惯和热度对候选项进行分数增强
#[derive(Debug)]
pub struct HistoryBooster {
    core: ComponentCore,
    inner: RwLock<HistoryBoosterInner>,
    settings: RwLock<HistoryBoosterSettings>,
}

impl Default for HistoryBooster {
    fn default() -> Self {
        Self::new()
    }
}

impl HistoryBooster {
    pub fn new() -> Self {
        HistoryBooster {
            core: ComponentCore::new(
                "history-booster".to_string(),
                t_key!("history-booster", "name").to_string(),
                t_key!("history-booster", "description").to_string(),
                ComponentType::ScoreBooster,
                0,
            ),
            inner: RwLock::new(HistoryBoosterInner::new()),
            settings: RwLock::new(HistoryBoosterSettings::default()),
        }
    }
}

#[async_trait]
impl Configurable for HistoryBooster {
    fn core(&self) -> &ComponentCore {
        &self.core
    }

    fn setting_schema(&self) -> Vec<SettingDefinition> {
        vec![
            SchemaBuilder::number(
                "history_weight",
                t_key!("history-booster", "fields.history_weight.label"),
                t_key!("history-booster", "fields.history_weight.desc"),
            )
            .note(t_key!("history-booster", "fields.history_weight.note"))
            .group(t_key!("history-booster", "groups.weight"))
            .order(0)
            .default(0.8)
            .min(0.0)
            .max(10.0)
            .step(0.1)
            .build(),
            SchemaBuilder::number(
                "recent_habit_weight",
                t_key!("history-booster", "fields.recent_habit_weight.label"),
                t_key!("history-booster", "fields.recent_habit_weight.desc"),
            )
            .note(t_key!("history-booster", "fields.recent_habit_weight.note"))
            .group(t_key!("history-booster", "groups.weight"))
            .order(1)
            .default(1.5)
            .min(0.0)
            .max(10.0)
            .step(0.1)
            .build(),
            SchemaBuilder::number(
                "temporal_weight",
                t_key!("history-booster", "fields.temporal_weight.label"),
                t_key!("history-booster", "fields.temporal_weight.desc"),
            )
            .note(t_key!("history-booster", "fields.temporal_weight.note"))
            .group(t_key!("history-booster", "groups.weight"))
            .order(2)
            .default(0.5)
            .min(0.0)
            .max(10.0)
            .step(0.1)
            .build(),
            SchemaBuilder::number(
                "temporal_event_decay",
                t_key!("history-booster", "fields.temporal_event_decay.label"),
                t_key!("history-booster", "fields.temporal_event_decay.desc"),
            )
            .group(t_key!("history-booster", "groups.decay"))
            .order(3)
            .default(5.0)
            .min(1.0)
            .max(100000.0)
            .step(1.0)
            .build(),
        ]
    }

    fn get_settings(&self) -> serde_json::Value {
        serde_json::to_value(self.settings.read().clone()).unwrap_or_default()
    }

    async fn apply_settings(&self, settings: serde_json::Value) -> Result<(), ConfigError> {
        let parsed: HistoryBoosterSettings = serde_json::from_value(settings).unwrap_or_default();
        *self.settings.write() = parsed;
        Ok(())
    }

    /// 导出启动历史运行态（事件窗口、总次数、最近启动序号）
    fn runtime_state(&self) -> Option<serde_json::Value> {
        serde_json::to_value(self.inner.read().snapshot()).ok()
    }

    /// 恢复启动历史运行态；窗口顺序与事件序号原样恢复。
    /// 运行态文件损坏时告警并从空历史开始（不影响配置项）。
    fn restore_runtime_state(&self, state: serde_json::Value) {
        match serde_json::from_value::<HistoryBoosterState>(state) {
            Ok(snapshot) => *self.inner.write() = HistoryBoosterInner::restore(snapshot),
            Err(e) => warn!("[HistoryBooster] 运行态恢复失败，使用空历史: {}", e),
        }
    }
}

#[async_trait]
impl ScoreBooster for HistoryBooster {
    /// 记录候选项被选中启动
    async fn record(&self, candidate_id: CandidateId, data: &CachedCandidateData, _query: &str) {
        if let Some(search_candidate) = data.get_candidate(candidate_id) {
            let method_text = search_candidate.target.payload();
            self.inner.write().record_launch(method_text);
        } else {
            error!(
                "[HistoryBooster] 无法找到候选项数据，无法记录启动，candidate_id: {}",
                candidate_id
            );
        }
    }

    /// 基于历史启动数据增强候选项分数
    async fn boost(
        &self,
        candidates: &mut Vec<ScoredCandidate>,
        data: &CachedCandidateData,
        query: &str,
    ) {
        let inner = self.inner.read();
        let settings = self.settings.read();

        for candidate in candidates.iter_mut() {
            let method_text = match data.get_candidate(candidate.candidate_id) {
                Some(sc) => sc.target.payload(),
                None => continue,
            };

            let history_score = inner.calculate_history_score(method_text);
            let recent_habit_score = inner.calculate_recent_habit_score(method_text);
            let temporal_score =
                inner.calculate_temporal_score(method_text, settings.temporal_event_decay);

            // 动态权重总和
            let dynamic_score = settings.history_weight * history_score
                + settings.recent_habit_weight * recent_habit_score
                + settings.temporal_weight * temporal_score;

            // 基础分抑制因子：基础匹配分过低时抑制动态权重加成
            // 避免高频使用的无关程序挤占低频使用的精准匹配程序
            // 当用户没有输入时，不启用抑制因子
            let base_score = candidate.score;
            let suppression_factor = if query.is_empty() {
                1.0
            } else {
                (base_score / 15.0).clamp(0.0, 1.0)
            };

            let boost_value = dynamic_score * suppression_factor;
            candidate.score += boost_value;

            candidate.detailed_score.push(ScoreDetail {
                score: history_score,
                weight: settings.history_weight,
                description: "历史启动分数".to_string(),
                kind: ScoreDetailKind::Add,
            });
            candidate.detailed_score.push(ScoreDetail {
                score: recent_habit_score,
                weight: settings.recent_habit_weight,
                description: "近期习惯分数".to_string(),
                kind: ScoreDetailKind::Add,
            });
            candidate.detailed_score.push(ScoreDetail {
                score: temporal_score,
                weight: settings.temporal_weight,
                description: "短期热度分数".to_string(),
                kind: ScoreDetailKind::Add,
            });
            candidate.detailed_score.push(ScoreDetail {
                score: suppression_factor,
                weight: 1.0,
                description: "基础分抑制因子".to_string(),
                kind: ScoreDetailKind::Multiply,
            });
        }
    }
}

use crate::plugin_framework::builtin_registry::ScoreBoosterEntry;
use std::sync::Arc;

pub(crate) fn build_history_booster() -> (Arc<dyn Configurable>, Arc<dyn ScoreBooster>) {
    let booster: Arc<dyn ScoreBooster> = Arc::new(HistoryBooster::new());
    let configurable: Arc<dyn Configurable> = booster.clone();
    (configurable, booster)
}

::inventory::submit! {
    ScoreBoosterEntry {
        component_id: "history-booster",
        priority: 0,
        factory: build_history_booster,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试用目标标识（历史记录按 payload 分桶）。
    const APP_A: &str = "app-a.exe";
    /// 测试用对照目标标识。
    const APP_B: &str = "app-b.exe";

    /// 热度只随启动事件距离衰减：距离等于衰减常数时精确减半。
    #[test]
    fn temporal_score_decays_by_launch_events() {
        let mut inner = HistoryBoosterInner::new();
        inner.record_launch(APP_A);
        assert_eq!(inner.calculate_temporal_score(APP_A, 5.0), 6.0);

        for _ in 0..5 {
            inner.record_launch(APP_B);
        }
        let half = inner.calculate_temporal_score(APP_A, 5.0);
        assert!((half - 3.0).abs() < 1e-12, "距离=衰减常数时应减半: {half}");

        for _ in 0..5 {
            inner.record_launch(APP_B);
        }
        let third = inner.calculate_temporal_score(APP_A, 5.0);
        assert!(
            (third - 2.0).abs() < 1e-12,
            "距离=2×衰减常数时应为 1/3: {third}"
        );
    }

    /// 近期习惯按 20 次启动一窗滚动：窗口满后下一次启动才降权，7 窗后淘汰。
    #[test]
    fn recent_habit_rolls_on_launch_count() {
        let mut inner = HistoryBoosterInner::new();
        for _ in 0..RECENT_HABIT_WINDOW_EVENTS {
            inner.record_launch(APP_A);
        }
        // 当前窗口恰好满 20 次，仍按最新权重计
        assert!((inner.calculate_recent_habit_score(APP_A) - 20.0).abs() < 1e-12);

        // 下一次启动触发滚动：A 的 20 次移到第二窗口，权重降为 1/1.3
        inner.record_launch(APP_B);
        let rolled = inner.calculate_recent_habit_score(APP_A);
        assert!(
            (rolled - 20.0 / 1.3).abs() < 1e-12,
            "滚动后权重应降一档: {rolled}"
        );

        // 再滚满 7 个窗口后 A 的历史窗口被淘汰
        for _ in 0..(RECENT_HABIT_WINDOWS as u64 * RECENT_HABIT_WINDOW_EVENTS) {
            inner.record_launch(APP_B);
        }
        assert_eq!(inner.calculate_recent_habit_score(APP_A), 0.0);
    }

    /// 运行态快照恢复后事件序号与窗口不变，衰减距离跨重启连续。
    #[test]
    fn snapshot_restore_keeps_event_clock() {
        let mut inner = HistoryBoosterInner::new();
        inner.record_launch(APP_A);
        for _ in 0..30 {
            inner.record_launch(APP_B);
        }

        let restored = HistoryBoosterInner::restore(inner.snapshot());
        assert_eq!(restored.seq, inner.seq);
        assert_eq!(
            restored.calculate_temporal_score(APP_A, 5.0),
            inner.calculate_temporal_score(APP_A, 5.0)
        );
        assert_eq!(
            restored.calculate_recent_habit_score(APP_A),
            inner.calculate_recent_habit_score(APP_A)
        );
    }

    /// 旧运行态（日期桶 + unix 时间戳）可解析：总次数保留，时间相关项按空态起步。
    #[test]
    fn legacy_state_restores_history_without_time_fields() {
        let legacy: HistoryBoosterState = serde_json::from_str(
            r#"{
                "launch_time": [{"date": "2026-01-01", "counts": {"app-a.exe": 5}}],
                "history_launch_time": {"app-a.exe": 5},
                "latest_launch_time": {"app-a.exe": 1700000000}
            }"#,
        )
        .expect("旧运行态应可反序列化");
        let inner = HistoryBoosterInner::restore(legacy);
        assert_eq!(inner.calculate_history_score(APP_A), 5.0f64.ln_1p());
        assert_eq!(inner.calculate_temporal_score(APP_A, 5.0), 0.0);
        assert_eq!(inner.calculate_recent_habit_score(APP_A), 0.0);
    }
}
