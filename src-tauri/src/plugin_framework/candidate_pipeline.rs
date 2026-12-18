use crate::core::bias_rule::BiasRule;
use crate::utils::{collapse_repeated_spaces, normalize_search_text, remove_version_number};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use tracing::info;
use zerolaunch_plugin_api::config::Configurable;
use zerolaunch_plugin_api::{
    CachedCandidateData, DataSource, KeywordInjector, KeywordInputSource, KeywordOptimizer,
    SearchCandidate,
};

pub struct CandidatePipeline {
    data_sources: Vec<Arc<dyn DataSource>>,
    keyword_optimizers: Vec<Arc<dyn KeywordOptimizer>>,
    keyword_injectors: Vec<Arc<dyn KeywordInjector>>,
    bias_rules: HashMap<String, f64>,
}

impl CandidatePipeline {
    pub fn new() -> Self {
        Self {
            data_sources: Vec::new(),
            keyword_optimizers: Vec::new(),
            keyword_injectors: Vec::new(),
            bias_rules: HashMap::new(),
        }
    }

    /// 设置固定偏移量规则列表，内部转换为 HashMap 以支持 O(1) 查找。
    /// 规则按 target 精确匹配（target 已预归一化为 lowercase）。
    pub fn set_bias_rules(&mut self, rules: Vec<BiasRule>) {
        self.bias_rules = rules.into_iter().map(|r| (r.target, r.bias)).collect();
    }

    pub fn add_source(&mut self, source: Arc<dyn DataSource>) {
        self.data_sources.push(source);
    }

    pub fn remove_source(&mut self, component_id: &str) {
        self.data_sources
            .retain(|s| s.component_id() != component_id);
    }

    pub fn add_keyword_optimizer(&mut self, optimizer: Arc<dyn KeywordOptimizer>) {
        self.keyword_optimizers.push(optimizer);
    }

    pub fn remove_keyword_optimizer(&mut self, component_id: &str) {
        self.keyword_optimizers
            .retain(|op| op.component_id() != component_id);
    }

    pub fn add_keyword_injector(&mut self, injector: Arc<dyn KeywordInjector>) {
        self.keyword_injectors.push(injector);
    }

    pub fn remove_keyword_injector(&mut self, component_id: &str) {
        self.keyword_injectors
            .retain(|inj| inj.component_id() != component_id);
    }

    /// 收集数据源候选项并统一过关键字处理流水线（优化器只排序一次、候选只遍历一次）。
    /// 沉浸式插件候选不在此收集，由调用方经 CachedCandidateData::add_plugin_candidate
    /// 单独并入缓存。
    pub async fn collect(&self) -> CachedCandidateData {
        let mut raw: Vec<SearchCandidate> = Vec::new();
        for source in &self.data_sources {
            let mut fetched = source.fetch_candidates().await;
            let count = fetched.get_candidates().len();
            // 每个数据源一行：线上排查「某类候选完全搜不到」时，先看它是否采集到。
            info!(component_id = %source.component_id(), count, "数据源采集完成");
            raw.append(fetched.get_candidates_mut());
        }
        let raw_count = raw.len();

        // 优化器按 priority 升序（一次构建，供全部候选复用）
        let mut sorted: Vec<&dyn KeywordOptimizer> =
            self.keyword_optimizers.iter().map(|a| a.as_ref()).collect();
        sorted.sort_by_key(|op| op.get_priority());

        // 注入器无需排序
        let injectors: Vec<&dyn KeywordInjector> =
            self.keyword_injectors.iter().map(|a| a.as_ref()).collect();

        let mut candidates = CachedCandidateData::new();
        for candidate in raw {
            let processed = self.process_candidate(candidate, &sorted, &injectors).await;
            candidates.add_candidate(processed);
        }
        // 汇总一行：raw 与 deduped 的差值反映重复候选规模，是「候选存在但未进缓存」的关键证据。
        info!(
            sources = self.data_sources.len(),
            raw = raw_count,
            deduped = candidates.get_candidates().len(),
            "候选缓存构建完成"
        );
        candidates
    }

    /// 对单个候选运行完整关键字处理流水线（纯函数，值进值出）：
    /// 保留候选自带 keywords → 名称派生（优化器链）→ 注入器 → 归一化去重 → 固定偏置。
    /// `sorted` / `injectors` 由调用方一次性构建传入。
    pub async fn process_candidate(
        &self,
        mut candidate: SearchCandidate,
        sorted: &[&dyn KeywordOptimizer],
        injectors: &[&dyn KeywordInjector],
    ) -> SearchCandidate {
        let mut keywords = std::mem::take(&mut candidate.keywords);
        keywords.extend(Self::apply_keyword_optimizers(&candidate.name, sorted).await);
        for injector in injectors {
            keywords.extend(injector.inject_keywords(&candidate).await);
        }
        let keywords = keywords
            .into_iter()
            .map(|keyword| normalize_search_text(&keyword))
            .collect();
        candidate.keywords = Self::deduplicate_keywords(keywords);
        let target = candidate.target.payload().to_ascii_lowercase();
        if let Some(bias) = self.bias_rules.get(&target) {
            candidate.bias += bias;
        }
        candidate
    }

    // 对单个名称运行受控 DAG 关键词优化流水线（DAG-lite），返回去重后的关键词列表。
    //
    // 模型（替代旧「uses_context 布尔 × 单一累积池」的线性链）：
    // 1. 归一化小写基 = 去版本 + 折叠空格的展示名小写，恒进最终关键词池
    //    （对齐 legacy convert_search_keywords 的 original_lower 公共起点）；
    //    完整展示名（含版本、折叠空格、小写）作为增强关键词一并进池，
    //    保证「输含版本完整名」仍可命中（legacy 无此召回，属超集增强）。
    //    原始大小写名不进池。
    // 2. 逐优化器按 `get_priority()` 升序执行；输入由 `input_source()` 声明：
    //    - `OriginalName`：吃原始展示名（驼峰缩写）；产物进池；
    //    - `NormalizedBase`：吃归一化小写基（去版本 clean name，一次）；
    //    - `Refined`：吃当前最终池全体（幂等精化）；
    //    - `OptimizerOutput { producer_id }`：吃另一已注册优化器的**登记输出**——
    //      每个优化器执行完以自己的 component_id 将产物登记到输出注册表，
    //      消费者按其声明的 producer_id 精确取用（pinyin-converter 只是普通
    //      被引用生产者，无任何组件名硬编码）；
    // 3. 依赖执行序约束：producer 的 priority 必须小于消费者（升序遍历保证
    //    producer 先运行）；违反该约束（producer 未注册/未产出/priority 逆序）
    //    时消费者静默空输入并记 warn 日志，依赖配置方保证约束。
    // 产物永不回流到已执行层，从结构上杜绝「缩写器反复作用于派生词」的污染。
    // 参数 `sorted` 必须已按 `get_priority()` 升序排列（调用方负责排序一次复用）。
    async fn apply_keyword_optimizers(name: &str, sorted: &[&dyn KeywordOptimizer]) -> Vec<String> {
        // 归一化小写基：去版本 + 折叠空格的展示名小写。
        // 与 legacy original_lower（remove_version_number → 折叠空格 → lowercase）一致，
        // 作为所有派生词的公共起点，保证版本号不进入拼音/首字母等派生（PowerPoint 2024 → p，非 p2）。
        let base = collapse_repeated_spaces(&remove_version_number(name).to_lowercase());
        // 完整展示名（含版本号）：保留进池供全名精确召回。
        let full_lower = collapse_repeated_spaces(&name.to_lowercase());
        // 最终关键词池（会随各层产物增长；作为精化层消费的累积上下文）。
        let mut final_pool = vec![base, full_lower];
        // 输出只追加：记录每个生产者的区间即可复用原词，同时保留重复项与顺序。
        let mut outputs: HashMap<&str, Range<usize>> = HashMap::new();
        for optimizer in sorted {
            let produced = match optimizer.input_source() {
                KeywordInputSource::OriginalName => optimizer.optimize(name).await,
                KeywordInputSource::NormalizedBase => optimizer.optimize(&final_pool[0]).await,
                KeywordInputSource::Refined => Self::optimize_each(*optimizer, &final_pool).await,
                KeywordInputSource::OptimizerOutput { producer_id } => {
                    match outputs.get(producer_id.as_str()) {
                        Some(range) => {
                            Self::optimize_each(*optimizer, &final_pool[range.clone()]).await
                        }
                        None => {
                            tracing::warn!(
                                "keyword optimizer '{}' 引用 producer '{}' 无登记产物（producer 未注册/未产出/priority 逆序），本次为空输入",
                                optimizer.component_id(), producer_id
                            );
                            Vec::new()
                        }
                    }
                }
            };
            let start = final_pool.len();
            final_pool.extend(produced);
            outputs.insert(optimizer.component_id(), start..final_pool.len());
        }
        Self::deduplicate_keywords(final_pool)
    }

    async fn optimize_each(optimizer: &dyn KeywordOptimizer, inputs: &[String]) -> Vec<String> {
        let mut produced = Vec::new();
        for input in inputs {
            produced.extend(optimizer.optimize(input).await);
        }
        produced
    }

    fn deduplicate_keywords(keywords: Vec<String>) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        keywords
            .into_iter()
            .filter(|k| seen.insert(k.clone()))
            .collect()
    }

    /// 调试用：对单个名称运行关键字优化器链，返回所有生成的关键字。
    /// 不修改候选项缓存。内部自行排序后调用共享逻辑。
    pub async fn generate_keywords_for_name(&self, name: &str) -> Vec<String> {
        let mut sorted: Vec<&dyn KeywordOptimizer> =
            self.keyword_optimizers.iter().map(|a| a.as_ref()).collect();
        sorted.sort_by_key(|op| op.get_priority());
        Self::apply_keyword_optimizers(name, &sorted).await
    }

    /// 根据 component_id 查找已注册的 Configurable 组件。
    /// 参数：component_id - 组件标识符。
    /// 返回：找到则返回组件引用，否则返回 None。
    pub fn find_configurable(&self, component_id: &str) -> Option<Arc<dyn Configurable>> {
        // 先从数据源中查找
        if let Some(found) = self
            .data_sources
            .iter()
            .find(|s| s.component_id() == component_id)
            .map(|s| s.clone() as Arc<dyn Configurable>)
        {
            return Some(found);
        }
        // 再从关键词优化器中查找
        if let Some(found) = self
            .keyword_optimizers
            .iter()
            .find(|op| op.component_id() == component_id)
            .map(|op| op.clone() as Arc<dyn Configurable>)
        {
            return Some(found);
        }
        // 最后从关键词注入器中查找
        self.keyword_injectors
            .iter()
            .find(|inj| inj.component_id() == component_id)
            .map(|inj| inj.clone() as Arc<dyn Configurable>)
    }
}

impl Default for CandidatePipeline {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use zerolaunch_plugin_api::config::{ComponentCore, ComponentType, SettingDefinition};
    use zerolaunch_plugin_api::services::IconRequest;
    use zerolaunch_plugin_api::{ExecutionTarget, KeywordInputSource};

    #[async_trait]
    impl Configurable for MarkerOptimizer {
        fn core(&self) -> &ComponentCore {
            // 组件 ID 经 core() 读取（登记输出以 component_id 为 key），
            // 桩必须提供真实 core 而非 panic。
            &self.component_id_core
        }
        fn setting_schema(&self) -> Vec<SettingDefinition> {
            vec![]
        }
    }

    struct MarkerOptimizer {
        component_id_core: ComponentCore,
        priority: u32,
        source: KeywordInputSource,
        marker: &'static str,
    }

    fn marker(
        id: &'static str,
        priority: u32,
        source: KeywordInputSource,
        marker: &'static str,
    ) -> MarkerOptimizer {
        MarkerOptimizer {
            component_id_core: ComponentCore::new(
                id.to_string(),
                id.to_string(),
                String::new(),
                ComponentType::KeywordOptimizer,
                priority,
            ),
            priority,
            source,
            marker,
        }
    }

    fn marker_output(
        id: &'static str,
        priority: u32,
        producer_id: &'static str,
        marker: &'static str,
    ) -> MarkerOptimizer {
        MarkerOptimizer {
            component_id_core: ComponentCore::new(
                id.to_string(),
                id.to_string(),
                String::new(),
                ComponentType::KeywordOptimizer,
                priority,
            ),
            priority,
            source: KeywordInputSource::OptimizerOutput {
                producer_id: producer_id.to_string(),
            },
            marker,
        }
    }

    #[async_trait]
    impl KeywordOptimizer for MarkerOptimizer {
        async fn optimize(&self, keyword: &str) -> Vec<String> {
            let out = format!("{keyword}{}", self.marker);
            if out == keyword {
                Vec::new()
            } else {
                vec![out]
            }
        }
        fn input_source(&self) -> KeywordInputSource {
            self.source.clone()
        }
        fn get_priority(&self) -> u32 {
            self.priority
        }
    }

    /// 产物登记 + 跨优化器引用正确性：
    /// - `NormalizedBase` 优化器（生产者 b）的输出以自身 component_id 登记；
    /// - `OptimizerOutput` 消费者（c）只吃 b 的登记产物，不吃归一化基或原始名
    ///   派生词（杜绝 QQ yin le→QQ→qq 式跨层污染）。
    #[tokio::test]
    async fn optimizer_output_consumes_only_producer_output() {
        let opts: Vec<MarkerOptimizer> = vec![
            marker("a-orig", 10, KeywordInputSource::OriginalName, "-orig"),
            marker("b-prod", 20, KeywordInputSource::NormalizedBase, "-prod"),
            marker_output("c-cons", 30, "b-prod", "-cons"),
            marker("d-refined", 40, KeywordInputSource::Refined, "-ref"),
        ];
        let sorted: Vec<&dyn KeywordOptimizer> =
            opts.iter().map(|o| o as &dyn KeywordOptimizer).collect();
        let out = CandidatePipeline::apply_keyword_optimizers("QQ音乐", &sorted).await;

        assert_eq!(
            out,
            [
                "qq音乐",
                "QQ音乐-orig",
                "qq音乐-prod",
                "qq音乐-prod-cons",
                "qq音乐-ref",
                "QQ音乐-orig-ref",
                "qq音乐-prod-ref",
                "qq音乐-prod-cons-ref",
            ]
        );
    }

    /// Refined 层消费当前最终池全体（幂等精化器语义），输出进入后续精化输入。
    #[tokio::test]
    async fn refined_consumes_full_pool_in_priority_order() {
        let opts: Vec<MarkerOptimizer> = vec![
            marker("x", 10, KeywordInputSource::Refined, "-x"),
            marker("y", 20, KeywordInputSource::Refined, "-y"),
        ];
        let sorted: Vec<&dyn KeywordOptimizer> =
            opts.iter().map(|o| o as &dyn KeywordOptimizer).collect();
        let out = CandidatePipeline::apply_keyword_optimizers("abc", &sorted).await;
        assert_eq!(out, ["abc", "abc-x", "abc-y", "abc-x-y"]);
    }

    /// 归一化小写基对齐 legacy：base 去版本号（clean name），完整含版本名作增强进池。
    /// 带版本号名称（PowerPoint 2024）的 NormalizedBase 消费者应作用于
    /// 去版本 clean 名（powerpoint），而非含版本的 powerpoint 2024——
    /// 与 legacy convert_search_keywords 的 original_lower 语义一致。
    #[tokio::test]
    async fn normalized_base_strips_version_like_legacy() {
        let opts: Vec<MarkerOptimizer> = vec![
            marker("base-cons", 10, KeywordInputSource::NormalizedBase, "-nb"),
            marker("full-cons", 20, KeywordInputSource::Refined, "-ref"),
        ];
        let sorted: Vec<&dyn KeywordOptimizer> =
            opts.iter().map(|o| o as &dyn KeywordOptimizer).collect();
        let out = CandidatePipeline::apply_keyword_optimizers("PowerPoint 2024", &sorted).await;

        // 归一化基 = 去版本 clean 名（legacy original_lower 语义）
        assert!(
            out.contains(&"powerpoint".to_string()),
            "缺 clean base: {out:?}"
        );
        // NormalizedBase 消费者吃 clean 名，不携带版本号
        assert!(
            out.contains(&"powerpoint-nb".to_string()),
            "NormalizedBase 应作用于去版本名: {out:?}"
        );
        // 完整含版本名作为增强关键词保留（全名精确召回）
        assert!(
            out.contains(&"powerpoint 2024".to_string()),
            "缺完整含版本名增强关键词: {out:?}"
        );
        // Refined 吃全池（含 clean base 与完整名）
        assert!(
            out.iter().any(|k| k.ends_with("-ref")),
            "Refined 应消费全池: {out:?}"
        );
        // 防回归：版本号不得混入派生词（legacy 不会产出 p2，此处断言 clean 派生无数字尾缀）
        assert!(
            !out.iter().any(|k| k.ends_with("2024-nb")),
            "NormalizedBase 产物不应携带版本号: {out:?}"
        );
    }

    /// 候选进入缓存前，自带关键字与名称派生关键字统一小写并折叠多余空格后去重。
    #[tokio::test]
    async fn process_candidate_normalizes_keywords() {
        let pipeline = CandidatePipeline::new();
        let candidate = SearchCandidate {
            id: 0,
            name: "  My   App ".to_string(),
            icon: IconRequest::Path(String::new()),
            target: ExecutionTarget::App("test.app".to_string()),
            keywords: vec!["  ALIAS   One ".to_string(), "Alias One".to_string()],
            bias: 0.0,
            trigger_keywords: Vec::new(),
        };
        let processed = pipeline.process_candidate(candidate, &[], &[]).await;
        assert_eq!(processed.keywords, vec!["alias one", "my app"]);
    }
}
