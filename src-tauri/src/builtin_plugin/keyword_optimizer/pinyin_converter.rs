use crate::core::config::setting_builders::SchemaBuilder;
use async_trait::async_trait;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::LazyLock;
use zerolaunch_plugin_api::config::{
    ComponentCore, ComponentType, ConfigError, Configurable, SettingDefinition,
};
use zerolaunch_plugin_api::{KeywordInputSource, KeywordOptimizer};

use super::input_source::{
    resolve_input_source, SOURCE_NORMALIZED_BASE, SOURCE_OPTIMIZER_OUTPUT, SOURCE_ORIGINAL_NAME,
    SOURCE_REFINED,
};

/// `pinyin.json` 的单条记录（汉字词条 → 拼音），仅本文件 `PINYIN` 初始化时反序列化。
///
/// 字段以 `#[serde(borrow)]` 直接借用 `include_str!` 的静态文本，不分配字符串；
/// 因此要求源 JSON 中不出现转义序列，否则反序列化失败。
#[derive(Deserialize)]
struct PinyinItem<'a> {
    /// 拼音串（如 "wei"）。
    #[serde(borrow)]
    pinyin: Cow<'a, str>,
    /// 汉字词条；建表时只取首字符。
    #[serde(borrow)]
    word: Cow<'a, str>,
}

static PINYIN: LazyLock<HashMap<char, Cow<'static, str>>> = LazyLock::new(|| {
    let items: Vec<PinyinItem<'static>> =
        serde_json::from_str(include_str!("pinyin.json")).expect("Failed to parse pinyin data");
    items
        .into_iter()
        .filter_map(|item| Some((item.word.chars().next()?, item.pinyin)))
        .collect()
});

/// 拼音转换器的可持久化配置
#[derive(Serialize, Deserialize)]
struct PinyinConverterSettings {
    #[serde(rename = "priority", default = "default_priority_25")]
    priority: u32,
    /// 输入来源（KeywordInputSource 的扁平 snake_case 值，见 input_source 模块常量）。
    /// 决定本优化器消费哪一层关键词产物。
    #[serde(rename = "input_source", default = "default_input_source")]
    input_source: String,
    /// 被引用生产者优化器的 component_id；仅当 input_source = optimizer_output 时生效。
    #[serde(rename = "producer_id", default)]
    producer_id: String,
}

fn default_input_source() -> String {
    SOURCE_NORMALIZED_BASE.to_string()
}

fn default_priority_25() -> u32 {
    25
}

impl Default for PinyinConverterSettings {
    fn default() -> Self {
        Self {
            priority: default_priority_25(),
            input_source: default_input_source(),
            producer_id: String::new(),
        }
    }
}

/// 连续汉字用空格分隔，非汉字原样保留，去除末尾空白。
fn convert_to_pinyin(input: &str) -> String {
    let dictionary = &*PINYIN;
    let mut result = String::with_capacity(input.len());
    let mut prev_is_han = false;
    for c in input.chars() {
        if let Some(pinyin) = dictionary.get(&c) {
            if !prev_is_han && !result.is_empty() {
                result.push(' ');
            }
            result.push_str(pinyin);
            result.push(' ');
            prev_is_han = true;
        } else {
            result.push(c);
            prev_is_han = false;
        }
    }
    result.truncate(result.trim_end().len());
    result
}

pub struct PinyinConverter {
    core: ComponentCore,
    inner: RwLock<PinyinConverterSettings>,
}

impl Default for PinyinConverter {
    fn default() -> Self {
        Self::new()
    }
}

impl PinyinConverter {
    pub fn new() -> Self {
        PinyinConverter {
            core: ComponentCore::new(
                "pinyin-converter".to_string(),
                t_key!("pinyin-converter", "name").to_string(),
                t_key!("pinyin-converter", "description").to_string(),
                ComponentType::KeywordOptimizer,
                50,
            ),
            inner: RwLock::new(PinyinConverterSettings::default()),
        }
    }
}

#[async_trait]
impl Configurable for PinyinConverter {
    fn core(&self) -> &ComponentCore {
        &self.core
    }

    fn setting_schema(&self) -> Vec<SettingDefinition> {
        vec![
            SchemaBuilder::number(
                "priority",
                t_key!("pinyin-converter", "fields.priority.label"),
                t_key!("pinyin-converter", "fields.priority.desc"),
            )
            .note(t_key!("pinyin-converter", "fields.priority.note"))
            .order(0)
            .default(25.0)
            .min(1.0)
            .max(100.0)
            .step(1.0)
            .build(),
            SchemaBuilder::select(
                "input_source",
                t_key!("pinyin-converter", "fields.input_source.label"),
                t_key!("pinyin-converter", "fields.input_source.desc"),
            )
            .note(t_key!("pinyin-converter", "fields.input_source.note"))
            .options_with_labels(&[
                (
                    SOURCE_ORIGINAL_NAME,
                    t_key!("pinyin-converter", "options.input_source.original_name"),
                ),
                (
                    SOURCE_NORMALIZED_BASE,
                    t_key!("pinyin-converter", "options.input_source.normalized_base"),
                ),
                (
                    SOURCE_REFINED,
                    t_key!("pinyin-converter", "options.input_source.refined"),
                ),
                (
                    SOURCE_OPTIMIZER_OUTPUT,
                    t_key!("pinyin-converter", "options.input_source.optimizer_output"),
                ),
            ])
            .default(SOURCE_NORMALIZED_BASE)
            .order(1)
            .build(),
            SchemaBuilder::text(
                "producer_id",
                t_key!("pinyin-converter", "fields.producer_id.label"),
                t_key!("pinyin-converter", "fields.producer_id.desc"),
            )
            .note(t_key!("pinyin-converter", "fields.producer_id.note"))
            .default("")
            .order(2)
            .visible_when("input_source", SOURCE_OPTIMIZER_OUTPUT)
            .build(),
        ]
    }

    fn get_settings(&self) -> serde_json::Value {
        serde_json::to_value(&*self.inner.read()).unwrap_or_default()
    }

    async fn apply_settings(&self, settings: serde_json::Value) -> Result<(), ConfigError> {
        let parsed = serde_json::from_value(settings).unwrap_or_default();
        *self.inner.write() = parsed;
        Ok(())
    }
}

#[async_trait]
impl KeywordOptimizer for PinyinConverter {
    async fn optimize(&self, keyword: &str) -> Vec<String> {
        vec![convert_to_pinyin(keyword)]
    }

    fn input_source(&self) -> KeywordInputSource {
        let settings = self.inner.read();
        resolve_input_source(&settings.input_source, &settings.producer_id)
    }

    fn get_priority(&self) -> u32 {
        self.inner.read().priority
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_convert_chinese_only() {
        let converter = PinyinConverter::new();
        let result = converter.optimize("微信").await;
        assert_eq!(result, vec!["wei xin"]);
    }

    #[tokio::test]
    async fn test_convert_mixed() {
        let converter = PinyinConverter::new();
        let result = converter.optimize("微信WeChat").await;
        assert_eq!(result, vec!["wei xin WeChat"]);
    }

    #[tokio::test]
    async fn test_convert_ascii_only() {
        let converter = PinyinConverter::new();
        let result = converter.optimize("chrome").await;
        assert_eq!(result, vec!["chrome"]);
    }

    #[tokio::test]
    async fn settings_round_trip_preserves_pinyin_and_spacing() {
        let converter = PinyinConverter::new();
        let settings = serde_json::json!({
            "priority": 9, "input_source": SOURCE_ORIGINAL_NAME, "producer_id": "test"
        });
        converter.apply_settings(settings.clone()).await.unwrap();
        assert_eq!(converter.get_settings(), settings);
        assert_eq!(converter.optimize("A 微信\u{3000}").await, ["A  wei xin"]);
    }
}

use crate::plugin_framework::builtin_registry::KeywordOptimizerEntry;
use std::sync::Arc;

pub(crate) fn build_pinyin_converter() -> (Arc<dyn Configurable>, Arc<dyn KeywordOptimizer>) {
    let opt: Arc<dyn KeywordOptimizer> = Arc::new(PinyinConverter::new());
    let configurable: Arc<dyn Configurable> = opt.clone();
    (configurable, opt)
}

::inventory::submit! {
    KeywordOptimizerEntry {
        component_id: "pinyin-converter",
        priority: 50,
        factory: build_pinyin_converter,
    }
}
