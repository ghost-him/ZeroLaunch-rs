//! 服务契约。
//!
//! - 平台端口：由具体平台 crate 实现，经 `PlatformServices` 注入宿主（如热键、焦点、外壳）。
//! - 宿主服务契约（`timer` / `parameter` / `storage` / `model`）：由宿主实现，并作为公开
//!   接口同时提供给插件（`PluginHandle` 的同名能力）；不需要平台 crate 提供实现。
//! - 纯数据类型随契约导出，供插件与宿主共享。

pub mod app;
pub mod autostart;
pub mod clipboard;
pub mod focus_monitor;
pub mod hotkey;
pub mod icon;
pub mod icon_request;
pub mod installation_monitor;
pub mod model;
pub mod parameter;
pub mod path;
pub mod shell;
pub mod storage;
pub mod theme;
pub mod timer;
pub mod window;

pub use app::*;
pub use autostart::*;
pub use clipboard::*;
pub use focus_monitor::{FocusCallback, FocusEvent, FocusMonitor};
pub use hotkey::types::CallbackRegistration;
pub use hotkey::{
    Hotkey, HotkeyCallback, HotkeyConfig, HotkeyEvent, HotkeyEventFilter, HotkeyManager,
    HotkeyRegistration,
};
pub use icon::*;
pub use icon_request::IconRequest;
pub use model::{
    ChatCapability, EmbeddingCapability, EmbeddingTemplateArgs, ModelChatMessage, ModelChatRequest,
    ModelChatResponse, ModelChatRole, ModelEmbeddingRequest, ModelEmbeddingResponse, ModelError,
    ModelInfo, ModelKind, ModelProvider, ModelService, ModelSimilarity, ModelStreamChunk,
    ModelTokenUsage, SemanticTask,
};
pub use parameter::types::{ParameterError, ParameterSnapshot};
pub use parameter::*;
pub use path::*;
pub use shell::*;
pub use storage::*;
pub use theme::{Theme, ThemeProvider};
pub use timer::{TimerCallback, TimerId, TimerManager, TimerMode};
pub use window::*;
