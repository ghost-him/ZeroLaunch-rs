use serde::Serialize;
use std::fmt;
use tracing::error;
use zerolaunch_plugin_api::config::ConfigError;
use zerolaunch_plugin_api::services::model::ModelError;
use zerolaunch_plugin_api::HostApiError;

use crate::core::agent::{AgentError, HELP_AGENT_CONFIG_ID};
use crate::core::search_accuracy::SearchAccuracyExportError;
use crate::logging::LogArchiveError;
use crate::plugin_framework::PluginManagerError;
use crate::plugin_framework::SessionDispatcherError;
use crate::plugin_market::{MarketError, MarketServiceError};
use crate::SettingsWindowError;

/// 前后端通信统一错误类型。这个只可以用于前端后通信，不可以在内部模块使用该错误。内部模块的错误应该自己定义自己的错误。
/// 用于所有 Tauri command 的 Err 变体，前端可据此展示用户友好的错误提示。
#[derive(Debug, Clone, Serialize)]
pub struct BridgeError {
    #[serde(rename = "code")]
    pub code: ErrorCode,
    #[serde(rename = "message")]
    pub message: String,
    #[serde(rename = "details", default)]
    pub details: Box<Option<serde_json::Value>>,
    #[serde(rename = "componentId", default)]
    pub component_id: Option<String>,
    #[serde(rename = "traceId", serialize_with = "serialize_trace_id")]
    pub trace_id: String,
}

/// 序列化 trace_id，空字符串触发 warning 日志以暴露遗漏（debug 模式额外 panic）。
fn serialize_trace_id<S>(value: &str, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    if value.is_empty() {
        debug_assert!(
            false,
            "BridgeError 缺少 trace_id，说明错误路径未调用 with_trace_id"
        );
        tracing::warn!("BridgeError 缺少 trace_id，某错误路径未调用 with_trace_id");
    }
    serializer.serialize_str(value)
}

#[derive(Debug, Clone, Serialize)]
pub enum ErrorCode {
    #[serde(rename = "INVALID_QUERY")]
    InvalidQuery,
    #[serde(rename = "COMPONENT_NOT_FOUND")]
    ComponentNotFound,
    #[serde(rename = "VALIDATION_FAILED")]
    ValidationFailed,
    #[serde(rename = "ACTION_FAILED")]
    ActionFailed,
    #[serde(rename = "PLUGIN_ERROR")]
    PluginError,
    /// 插件已存在（安装时同名插件已安装）——由 PluginManagerError::AlreadyInstalled 经 From 转换产生，前端按 code 展示「该插件已安装」。
    #[serde(rename = "ALREADY_INSTALLED")]
    AlreadyInstalled,
    /// 组件 id 与已注册组件冲突（插件加载被拒）——由 PluginManagerError::ComponentIdCollision 经 From 转换产生，前端按 code 展示冲突提示。
    #[serde(rename = "COMPONENT_ID_COLLISION")]
    ComponentIdCollision,
    #[serde(rename = "CONFIG_ERROR")]
    ConfigError,
    #[serde(rename = "NETWORK_ERROR")]
    NetworkError,
    #[serde(rename = "INTERNAL_ERROR")]
    InternalError,
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ErrorCode::InvalidQuery => write!(f, "INVALID_QUERY"),
            ErrorCode::ComponentNotFound => write!(f, "COMPONENT_NOT_FOUND"),
            ErrorCode::ValidationFailed => write!(f, "VALIDATION_FAILED"),
            ErrorCode::ActionFailed => write!(f, "ACTION_FAILED"),
            ErrorCode::PluginError => write!(f, "PLUGIN_ERROR"),
            ErrorCode::AlreadyInstalled => write!(f, "ALREADY_INSTALLED"),
            ErrorCode::ComponentIdCollision => write!(f, "COMPONENT_ID_COLLISION"),
            ErrorCode::ConfigError => write!(f, "CONFIG_ERROR"),
            ErrorCode::NetworkError => write!(f, "NETWORK_ERROR"),
            ErrorCode::InternalError => write!(f, "INTERNAL_ERROR"),
        }
    }
}

impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)
    }
}

impl std::error::Error for BridgeError {}

impl From<ConfigError> for BridgeError {
    fn from(e: ConfigError) -> Self {
        let code = match &e {
            ConfigError::NotFound(_) => ErrorCode::ComponentNotFound,
            ConfigError::ValidationFailed(_) => ErrorCode::ValidationFailed,
            _ => ErrorCode::ConfigError,
        };
        BridgeError {
            code,
            message: e.to_string(),
            details: Box::new(None),
            component_id: None,
            trace_id: String::new(),
        }
    }
}

impl From<SettingsWindowError> for BridgeError {
    fn from(e: SettingsWindowError) -> Self {
        BridgeError {
            code: ErrorCode::InternalError,
            message: e.to_string(),
            details: Box::new(None),
            component_id: None,
            trace_id: String::new(),
        }
    }
}

impl From<SearchAccuracyExportError> for BridgeError {
    /// 统计导出失败统一映射为内部错误（文件系统失败无更细的用户可操作分类）。
    fn from(e: SearchAccuracyExportError) -> Self {
        BridgeError {
            code: ErrorCode::InternalError,
            message: e.to_string(),
            details: Box::new(None),
            component_id: None,
            trace_id: String::new(),
        }
    }
}

impl From<HostApiError> for BridgeError {
    fn from(e: HostApiError) -> Self {
        match &e {
            HostApiError::PathTraversalRejected { .. } => BridgeError {
                code: ErrorCode::ValidationFailed,
                message: e.to_string(),
                details: Box::new(None),
                component_id: None,
                trace_id: String::new(),
            },
            _ => BridgeError {
                code: ErrorCode::InternalError,
                message: e.to_string(),
                details: Box::new(None),
                component_id: None,
                trace_id: String::new(),
            },
        }
    }
}

impl From<zerolaunch_plugin_api::PluginError> for BridgeError {
    fn from(e: zerolaunch_plugin_api::PluginError) -> Self {
        BridgeError {
            code: ErrorCode::PluginError,
            message: e.to_string(),
            details: Box::new(None),
            component_id: None,
            trace_id: String::new(),
        }
    }
}

/// 将市场模块错误转换为 IPC 边界使用的 BridgeError。
/// 网络/404/限流 → NETWORK_ERROR；解析/IO → 具体 code（ValidationFailed/Internal）。
impl From<MarketError> for BridgeError {
    fn from(e: MarketError) -> Self {
        match &e {
            MarketError::Network(msg) | MarketError::NotFound(msg) => BridgeError {
                code: ErrorCode::NetworkError,
                message: msg.clone(),
                details: Box::new(None),
                component_id: None,
                trace_id: String::new(),
            },
            // 限流是"稍后重试就好"的环境问题，与网络错误同类，不当作校验失败；
            // 提示已含在 MarketError 的 Display 里，不再重复拼接
            MarketError::RateLimited(_) => BridgeError {
                code: ErrorCode::NetworkError,
                message: e.to_string(),
                details: Box::new(None),
                component_id: None,
                trace_id: String::new(),
            },
            MarketError::NoRelease(_) | MarketError::NoPluginZip(..) => {
                BridgeError::validation_failed(e.to_string())
            }
            MarketError::Parse(msg) => BridgeError::validation_failed(msg.clone()),
        }
    }
}

/// 将市场协调错误转换为 IPC 边界使用的 BridgeError。
/// 网络/安装错误沿用各自映射；文件名非法 → 校验失败；暂存读写失败 → 内部错误。
impl From<MarketServiceError> for BridgeError {
    fn from(e: MarketServiceError) -> Self {
        match e {
            MarketServiceError::Market(e) => e.into(),
            MarketServiceError::Install(e) => e.into(),
            MarketServiceError::InvalidPackage(msg) => {
                BridgeError::validation_failed(format!("插件包文件名不合法: {msg}"))
            }
            MarketServiceError::Staging(msg) => BridgeError::internal(msg),
        }
    }
}

/// 将内部 SessionDispatcherError 转换为 IPC 边界使用的 BridgeError。
impl From<SessionDispatcherError> for BridgeError {
    fn from(e: SessionDispatcherError) -> Self {
        match e {
            SessionDispatcherError::NotInitialized(msg)
            | SessionDispatcherError::InvalidState(msg) => BridgeError::internal(msg),
            SessionDispatcherError::CandidateNotFound(id) => {
                BridgeError::not_found(&format!("Candidate {}", id))
            }
            SessionDispatcherError::InvalidPayload(msg) => BridgeError::validation_failed(msg),
            SessionDispatcherError::PluginError(msg)
            | SessionDispatcherError::ExecutionError(msg)
            | SessionDispatcherError::Internal(msg) => BridgeError::internal(msg),
        }
    }
}

/// 将内部 PluginManagerError 转换为 IPC 边界使用的 BridgeError。
impl From<PluginManagerError> for BridgeError {
    fn from(e: PluginManagerError) -> Self {
        match e {
            PluginManagerError::PluginNotFound(msg) | PluginManagerError::FileNotFound(msg) => {
                BridgeError::not_found(&msg)
            }
            PluginManagerError::UnsupportedFormat(msg) => BridgeError::validation_failed(msg),
            PluginManagerError::AlreadyInstalled(id) => BridgeError {
                code: ErrorCode::AlreadyInstalled,
                message: format!("插件已安装: {}", id),
                details: Box::new(None),
                component_id: None,
                trace_id: String::new(),
            },
            PluginManagerError::ComponentIdCollision(id) => BridgeError {
                code: ErrorCode::ComponentIdCollision,
                message: format!("组件 id 已被其他已注册组件占用: {}", id),
                details: Box::new(None),
                component_id: Some(id),
                trace_id: String::new(),
            },
            PluginManagerError::Internal(msg) => BridgeError::internal(msg),
        }
    }
}

/// 将 AI 助手错误转换为 IPC 边界使用的 BridgeError。
///
/// 配置/参数问题（问题为空、模型未配置/不在清单）→ 校验失败，供前端引导用户去配置；
/// 提供方不可用/传输失败 → 网络错误；其余模型错误 → 内部错误。
/// 错误指向助手配置组件，前端据此定位到 `help-agent-config`。
impl From<AgentError> for BridgeError {
    fn from(e: AgentError) -> Self {
        let code = match &e {
            AgentError::QuestionEmpty
            | AgentError::ModelNotConfigured
            | AgentError::ModelUnknown(_) => ErrorCode::ValidationFailed,
            AgentError::Model(ModelError::ProviderUnavailable(_))
            | AgentError::Model(ModelError::Transport(_)) => ErrorCode::NetworkError,
            AgentError::Model(model_error) => match model_error {
                ModelError::NotSupported | ModelError::InvalidRequest(_) => {
                    ErrorCode::ValidationFailed
                }
                _ => ErrorCode::InternalError,
            },
        };
        BridgeError {
            code,
            message: e.to_string(),
            details: Box::new(None),
            component_id: Some(HELP_AGENT_CONFIG_ID.to_string()),
            trace_id: String::new(),
        }
    }
}

impl From<LogArchiveError> for BridgeError {
    /// 日志归档错误 → 前端错误：空日志目录由用户操作导致，其余视为内部错误。
    fn from(e: LogArchiveError) -> Self {
        let code = match &e {
            LogArchiveError::Empty => ErrorCode::ValidationFailed,
            LogArchiveError::NotInitialized
            | LogArchiveError::Io(_)
            | LogArchiveError::Zip(_)
            | LogArchiveError::Task(_) => ErrorCode::InternalError,
        };
        BridgeError {
            code,
            message: e.to_string(),
            details: Box::new(None),
            component_id: None,
            trace_id: String::new(),
        }
    }
}

impl BridgeError {
    pub fn not_found(component_id: &str) -> Self {
        BridgeError {
            code: ErrorCode::ComponentNotFound,
            message: format!("Component not found: {}", component_id),
            details: Box::new(None),
            component_id: Some(component_id.to_string()),
            trace_id: String::new(),
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        BridgeError {
            code: ErrorCode::InternalError,
            message: message.into(),
            details: Box::new(None),
            component_id: None,
            trace_id: String::new(),
        }
    }

    pub fn validation_failed(message: impl Into<String>) -> Self {
        BridgeError {
            code: ErrorCode::ValidationFailed,
            message: message.into(),
            details: Box::new(None),
            component_id: None,
            trace_id: String::new(),
        }
    }

    /// 注入 trace_id 到当前 BridgeError。
    pub fn with_trace_id(mut self, trace_id: &str) -> Self {
        self.trace_id = trace_id.to_string();
        self
    }
}

/// 为 Result<T, E: Into<BridgeError>> 提供链式 trace_id 注入。
/// 用法: `some_result.with_trace_id(&trace_id)?`
pub trait WithTraceId<T> {
    fn with_trace_id(self, trace_id: &str) -> Result<T, BridgeError>;
}

impl<T, E: Into<BridgeError>> WithTraceId<T> for Result<T, E> {
    fn with_trace_id(self, trace_id: &str) -> Result<T, BridgeError> {
        self.map_err(|e| {
            let bridge_err: BridgeError = e.into().with_trace_id(trace_id);
            // IPC 边界统一失败日志：命令错误仅经此唯一转换点，此处打印与返回前端的
            // 错误一一对应（可经 trace_id 关联定位）。
            error!(
                trace_id = %bridge_err.trace_id,
                code = %bridge_err.code,
                error = %bridge_err.message,
                "IPC 命令执行失败"
            );
            bridge_err
        })
    }
}
