use crate::host::error::HostApiError;
use crate::services::icon_request::IconRequest;
use async_trait::async_trait;

/// 图标提取器契约：按请求产出可直接消费的图标字节。
/// 提取、光栅化、裁剪、缩放与编码由平台实现负责，调用方只依赖本 trait。
#[async_trait]
pub trait IconExtractor: Send + Sync {
    /// 提取图标并应用统一后处理。
    /// 参数：request - 图标请求。
    /// 返回：处理后的位图字节（通常为 WebP，失败回退位图原始字节）；提取失败返回 HostApiError。
    async fn extract_and_process(&self, request: &IconRequest) -> Result<Vec<u8>, HostApiError>;

    /// 加载默认图标（提取失败时的回退）。
    /// 参数：request - 图标请求（用于区分网址与本地类型）。
    /// 返回：默认图标字节，读取失败返回空 Vec。
    async fn load_default_icon(&self, request: &IconRequest) -> Vec<u8>;

    /// 检测当前平台网络是否可用。
    /// 参数：无。
    /// 返回：网络可用返回 true。
    fn is_network_available(&self) -> bool;
}
