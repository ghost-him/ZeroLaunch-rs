//! 内置模型提供方的连接配置与模型条目。
//!
//! 连接配置属于宿主 provider 层；模型条目复用 plugin-api 的能力枚举，
//! 并按 chat / embedding 分支承载各自的配置字段。

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use zerolaunch_plugin_api::services::model::{
    ChatCapability, EmbeddingCapability, ModelSimilarity,
};

/// chat 模型的通用生成参数与模型元数据。
///
/// 仅由 `ModelEntryConfig::Chat` 使用，配置字段不绑定具体 provider。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatModelConfig {
    /// 采样温度（0-2）；未配置时使用 0.7。
    #[serde(default = "default_chat_temperature")]
    pub temperature: f32,
    /// 单次最大输出 token；未配置时使用 2048。
    #[serde(default = "default_chat_max_tokens")]
    pub max_tokens: u32,
    /// 核采样阈值（0-1）；未配置时使用 1.0。
    #[serde(default = "default_chat_top_p")]
    pub top_p: f32,
    /// 深度思考档位；未配置时使用 none。
    #[serde(default = "default_reasoning_effort")]
    pub reasoning_effort: String,
    /// provider 声明的最大上下文长度；0 表示尚未获取。
    #[serde(default = "default_context_length")]
    pub context_length: u32,
    /// 模型声明支持的 chat 能力清单。
    #[serde(default = "default_chat_capabilities", rename = "chat_capabilities")]
    pub capabilities: Vec<ChatCapability>,
}

impl Default for ChatModelConfig {
    fn default() -> Self {
        Self {
            temperature: default_chat_temperature(),
            max_tokens: default_chat_max_tokens(),
            top_p: default_chat_top_p(),
            reasoning_effort: default_reasoning_effort(),
            context_length: default_context_length(),
            capabilities: default_chat_capabilities(),
        }
    }
}
/// 返回 chat 温度默认值。
fn default_chat_temperature() -> f32 {
    0.7
}

/// 返回 chat 最大输出 token 默认值。
fn default_chat_max_tokens() -> u32 {
    2048
}

/// 返回 chat top-p 默认值。
fn default_chat_top_p() -> f32 {
    1.0
}

/// 返回 reasoning 档位默认值。
fn default_reasoning_effort() -> String {
    "none".to_string()
}

/// 返回未获取模型元数据时的上下文长度值。
fn default_context_length() -> u32 {
    0
}

/// embedding 模型的通用输出配置与模型元数据。
///
/// 仅由 `ModelEntryConfig::Embedding` 使用，配置字段不绑定具体 provider。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmbeddingModelConfig {
    /// embedding 输出维度；未配置时使用 768，拉取元数据后由 provider 覆盖。
    #[serde(default = "default_embedding_dimensions")]
    pub dimensions: u32,
    /// provider 声明的最大输入上下文长度；0 表示尚未获取。
    #[serde(default = "default_context_length")]
    pub context_length: u32,
    /// 模型推荐的向量相似度计算方式。
    #[serde(default)]
    pub similarity: ModelSimilarity,
    /// 模型声明支持的 embedding 能力清单。
    #[serde(
        default = "default_embedding_capabilities",
        rename = "embedding_capabilities"
    )]
    pub capabilities: Vec<EmbeddingCapability>,
}

impl Default for EmbeddingModelConfig {
    fn default() -> Self {
        Self {
            dimensions: default_embedding_dimensions(),
            context_length: default_context_length(),
            similarity: ModelSimilarity::default(),
            capabilities: default_embedding_capabilities(),
        }
    }
}

/// 返回 embedding 维度默认值。
fn default_embedding_dimensions() -> u32 {
    768
}

/// 单个模型条目：按模型种类隔离宿主配置字段。
///
/// 由 model-*-config 组件持久化并由 OpenAI/Ollama provider 消费；
/// Chat 与 Embedding 分支使用相同的 `kind` 平铺 JSON 形式。
#[derive(Debug, Clone, PartialEq)]
pub enum ModelEntryConfig {
    /// chat 模型条目；由文本生成 provider 清单与 chat 调用消费。
    Chat {
        /// provider 内部模型名；空串条目会被 provider 忽略。
        name: String,
        /// chat 模型默认参数与能力声明。
        config: ChatModelConfig,
    },
    /// embedding 模型条目；由向量 provider 清单与 embedding 调用消费。
    Embedding {
        /// provider 内部模型名；空串条目会被 provider 忽略。
        name: String,
        /// embedding 输出配置与能力声明。
        config: EmbeddingModelConfig,
    },
}

/// 模型条目的内部平铺序列化表示。
///
/// 仅限本文件内使用，用于保持设置 JSON 的 `kind` 标签与 snake_case 字段。
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind")]
enum ModelEntryConfigRepr {
    /// chat 平铺配置，缺失字段使用 ChatModelConfig 默认值。
    #[serde(rename = "chat")]
    Chat {
        /// provider 内部模型名。
        #[serde(rename = "name", default)]
        name: String,
        /// chat 配置字段，平铺到条目对象。
        #[serde(flatten)]
        config: ChatModelConfig,
    },
    /// embedding 平铺配置，缺失字段使用 EmbeddingModelConfig 默认值。
    #[serde(rename = "embedding")]
    Embedding {
        /// provider 内部模型名。
        #[serde(rename = "name", default)]
        name: String,
        /// embedding 配置字段，平铺到条目对象。
        #[serde(flatten)]
        config: EmbeddingModelConfig,
    },
}

impl From<ModelEntryConfig> for ModelEntryConfigRepr {
    fn from(value: ModelEntryConfig) -> Self {
        match value {
            ModelEntryConfig::Chat { name, config } => Self::Chat { name, config },
            ModelEntryConfig::Embedding { name, config } => Self::Embedding { name, config },
        }
    }
}

impl From<ModelEntryConfigRepr> for ModelEntryConfig {
    fn from(value: ModelEntryConfigRepr) -> Self {
        match value {
            ModelEntryConfigRepr::Chat { name, config } => Self::Chat { name, config },
            ModelEntryConfigRepr::Embedding { name, config } => Self::Embedding { name, config },
        }
    }
}

impl Serialize for ModelEntryConfig {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        // 下发形状的唯一构造是 ModelEntryConfigRepr 的 From 实现，此处只做转接。
        ModelEntryConfigRepr::from(self.clone()).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ModelEntryConfig {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let mut value = Value::deserialize(deserializer)?;
        if let Value::Object(object) = &mut value {
            object
                .entry("kind".to_string())
                .or_insert_with(|| Value::String("chat".to_string()));
        }
        ModelEntryConfigRepr::deserialize(value)
            .map(Into::into)
            .map_err(serde::de::Error::custom)
    }
}

impl ModelEntryConfig {
    /// 创建 chat 条目，供 fetch action 将远端模型归类为文本生成模型。
    pub fn chat(name: &str) -> Self {
        Self::Chat {
            name: name.to_string(),
            config: ChatModelConfig::default(),
        }
    }

    /// 创建 embedding 条目，供 Ollama 拉取动作按官方能力归类。
    pub fn embedding(name: &str) -> Self {
        Self::Embedding {
            name: name.to_string(),
            config: EmbeddingModelConfig::default(),
        }
    }

    /// 返回 provider 内部模型名，供清单和调用路由匹配。
    pub fn name(&self) -> &str {
        match self {
            Self::Chat { name, .. } | Self::Embedding { name, .. } => name,
        }
    }
}

/// chat 条目的默认能力声明。
///
/// 默认声明 `tools` 与 `reasoning`：主流 chat 模型均已支持工具调用，默认勾选免去逐条配置；
/// 能力清单仍是 provider 校验请求的依据，模型不支持时用户需在条目里取消勾选。
fn default_chat_capabilities() -> Vec<ChatCapability> {
    vec![ChatCapability::Reasoning, ChatCapability::Tools]
}

/// embedding 条目的默认能力声明。
fn default_embedding_capabilities() -> Vec<EmbeddingCapability> {
    vec![EmbeddingCapability::OutputDimensions]
}

/// 默认（也是旧版配置沿用的）提供方标识。
pub const DEFAULT_VENDOR_ID: &str = "openai";

/// 内置 OpenAI 兼容服务预设（提供方标识 + 展示名 + 默认 API 地址）。
///
/// 提供方标识同时作为 model_id 的 `{provider}/` 前缀与模型来源展示名；
/// 默认地址只在这里声明一次，配置组件据此渲染选项、归一化配置。
#[derive(Debug, Clone, Copy)]
pub struct OpenAiVendor {
    /// 提供方标识（小写，作为 model_id 前缀）。
    pub id: &'static str,
    /// 展示名（品牌专有名词，各语言共用一个标签）。
    pub label: &'static str,
    /// OpenAI 兼容协议的服务根地址（含版本段，无尾斜杠）。
    pub base_url: &'static str,
}

/// 预设厂商清单；`custom` 不在此表，由用户自行填写标识与地址。
pub const OPENAI_COMPATIBLE_VENDORS: &[OpenAiVendor] = &[
    OpenAiVendor {
        id: DEFAULT_VENDOR_ID,
        label: "OpenAI",
        base_url: "https://api.openai.com/v1",
    },
    OpenAiVendor {
        id: "deepseek",
        label: "DeepSeek",
        base_url: "https://api.deepseek.com/v1",
    },
    OpenAiVendor {
        id: "moonshot",
        label: "Moonshot (Kimi)",
        base_url: "https://api.moonshot.cn/v1",
    },
    OpenAiVendor {
        id: "zhipu",
        label: "Zhipu (GLM)",
        base_url: "https://open.bigmodel.cn/api/paas/v4",
    },
    OpenAiVendor {
        id: "dashscope",
        label: "DashScope (Qwen)",
        base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1",
    },
    OpenAiVendor {
        id: "siliconflow",
        label: "SiliconFlow",
        base_url: "https://api.siliconflow.cn/v1",
    },
    OpenAiVendor {
        id: "openrouter",
        label: "OpenRouter",
        base_url: "https://openrouter.ai/api/v1",
    },
    OpenAiVendor {
        id: "groq",
        label: "Groq",
        base_url: "https://api.groq.com/openai/v1",
    },
    OpenAiVendor {
        id: "xai",
        label: "xAI",
        base_url: "https://api.x.ai/v1",
    },
    OpenAiVendor {
        id: "mistral",
        label: "Mistral",
        base_url: "https://api.mistral.ai/v1",
    },
    OpenAiVendor {
        id: "aiapi-network",
        label: "AI API (aiapi.network)",
        base_url: "https://api.aiapi.network/v1",
    },
];

/// 自定义厂商的保留标识；地址与模型前缀由用户在设置页填写。
pub const CUSTOM_VENDOR_ID: &str = "custom";

/// 返回预设厂商的默认 API 地址；未知标识返回 None。
pub fn vendor_base_url(vendor: &str) -> Option<&'static str> {
    OPENAI_COMPATIBLE_VENDORS
        .iter()
        .find(|item| item.id == vendor)
        .map(|item| item.base_url)
}

/// 解析实际连接地址：预设厂商取内置地址，其余（自定义）取用户填写的地址。
pub fn effective_base_url(provider: &str, base_url: &str) -> String {
    vendor_base_url(provider)
        .map(str::to_string)
        .unwrap_or_else(|| base_url.to_string())
}

/// OpenAI 兼容服务的连接配置。
///
/// 经 model-openai-config 组件持久化，OpenAiCompatibleProvider 消费。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelOpenAiSettings {
    /// 服务商：预设标识（见 `OPENAI_COMPATIBLE_VENDORS`）或 `custom`；
    /// 空串表示旧版配置（字段引入前持久化的数据），由 `normalize` 迁移。
    #[serde(default)]
    pub provider: String,
    /// 自定义服务商标识：作为 model_id 前缀（如 `my-vendor/model`）；
    /// 仅 `provider == custom` 时参与连接配置，空串在归一化时回退为 `custom`。
    #[serde(default)]
    pub provider_label: String,
    /// API 基础地址；预设厂商会被内置地址覆盖，自定义时使用本值。
    #[serde(default = "default_openai_base_url")]
    pub base_url: String,
    /// API Key；空字符串表示未配置认证信息。
    #[serde(default)]
    pub api_key: String,
    /// 用户声明的模型条目清单。
    #[serde(default)]
    pub models: Vec<ModelEntryConfig>,
}

impl ModelOpenAiSettings {
    /// 把配置收敛为一致的 `(provider, provider_label, base_url)` 三元组。
    ///
    /// 入口边界调用：预设厂商的地址以内置表为准；旧配置（无 provider 字段）
    /// 迁到自定义 + `openai` 前缀，保证升级后既有 model_id 继续可路由。
    pub fn normalize(&mut self) {
        self.provider = self.provider.trim().to_string();
        if self.provider.is_empty() {
            self.provider = CUSTOM_VENDOR_ID.to_string();
            if self.provider_label.trim().is_empty() {
                self.provider_label = DEFAULT_VENDOR_ID.to_string();
            }
        }
        match vendor_base_url(&self.provider) {
            Some(url) => {
                self.base_url = url.to_string();
                self.provider_label.clear();
            }
            None => {
                self.provider_label = self.provider_label.trim().to_string();
                if self.provider_label.is_empty() {
                    self.provider_label = CUSTOM_VENDOR_ID.to_string();
                }
            }
        }
    }

    /// 返回模型 id 的提供方前缀：预设取预设标识，自定义取用户填写的标识。
    pub fn vendor_id(&self) -> &str {
        match vendor_base_url(&self.provider) {
            Some(_) => &self.provider,
            None => &self.provider_label,
        }
    }

    /// 返回实际连接地址：预设取内置地址，自定义取填写值。
    pub fn api_base_url(&self) -> String {
        effective_base_url(&self.provider, &self.base_url)
    }
}

/// OpenAI 兼容服务的默认 API 地址。
fn default_openai_base_url() -> String {
    "https://api.openai.com/v1".to_string()
}

impl Default for ModelOpenAiSettings {
    fn default() -> Self {
        Self {
            provider: DEFAULT_VENDOR_ID.to_string(),
            provider_label: String::new(),
            base_url: default_openai_base_url(),
            api_key: String::new(),
            models: Vec::new(),
        }
    }
}

/// Ollama 服务的连接配置。
///
/// 经 model-ollama-config 组件持久化，OllamaProvider 消费。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelOllamaSettings {
    /// Ollama 服务地址；默认指向本机 11434 端口。
    #[serde(default = "default_ollama_base_url")]
    pub base_url: String,
    /// 用户声明的模型条目清单；空清单表示本地模型全部按 chat 列出。
    #[serde(default)]
    pub models: Vec<ModelEntryConfig>,
}

/// Ollama 服务的默认地址。
fn default_ollama_base_url() -> String {
    "http://localhost:11434".to_string()
}

impl Default for ModelOllamaSettings {
    fn default() -> Self {
        Self {
            base_url: default_ollama_base_url(),
            models: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openai_settings_missing_fields_fall_back_to_defaults() {
        let s: ModelOpenAiSettings =
            serde_json::from_value(serde_json::json!({ "base_url": "http://x/v1" })).unwrap();
        assert_eq!(s.base_url, "http://x/v1");
        assert_eq!(s.api_key, "");
        assert!(s.models.is_empty());
    }

    /// 验证 AI API 预设使用内置地址，且不会沿用切换前保存的自定义地址与标识。
    #[test]
    fn aiapi_network_preset_uses_builtin_address() {
        let mut s: ModelOpenAiSettings = serde_json::from_value(serde_json::json!({
            "provider": "aiapi-network",
            "provider_label": "my-vendor",
            "base_url": "http://x/v1"
        }))
        .unwrap();
        s.normalize();
        assert_eq!(s.base_url, "https://api.aiapi.network/v1");
        assert_eq!(s.api_base_url(), "https://api.aiapi.network/v1");
        assert_eq!(s.vendor_id(), "aiapi-network");
        assert!(s.provider_label.is_empty());
    }

    #[test]
    fn entry_without_kind_defaults_to_chat() {
        let entry: ModelEntryConfig =
            serde_json::from_value(serde_json::json!({ "name": "qwen3:8b" })).unwrap();
        assert!(matches!(entry, ModelEntryConfig::Chat { .. }));
    }

    #[test]
    fn embedding_entry_uses_only_embedding_configuration() {
        let entry: ModelEntryConfig = serde_json::from_value(serde_json::json!({
            "name": "gemma-embedding",
            "kind": "embedding",
            "context_length": 8192,
            "similarity": "dotProduct",
            "embedding_capabilities": ["outputDimensions"]
        }))
        .unwrap();
        let ModelEntryConfig::Embedding { config, .. } = entry else {
            panic!("expected embedding entry");
        };
        assert_eq!(config.context_length, 8192);
        assert_eq!(config.similarity, ModelSimilarity::DotProduct);
    }

    #[test]
    fn entry_roundtrip_preserves_kind_specific_params() {
        let entry = ModelEntryConfig::Chat {
            name: "gpt-4o-mini".to_string(),
            config: ChatModelConfig {
                temperature: 0.7,
                max_tokens: 1024,
                top_p: 0.9,
                reasoning_effort: "medium".to_string(),
                context_length: 128000,
                ..Default::default()
            },
        };
        let json = serde_json::to_value(&entry).unwrap();
        let back: ModelEntryConfig = serde_json::from_value(json).unwrap();
        assert_eq!(back, entry);
    }
}
