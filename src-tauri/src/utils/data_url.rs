//! 图片字节的轻量类型嗅探与 data URL 编码。

use base64::Engine;
use infer::MatcherType;

/// 按字节头判断是否为可识别位图。
/// 与平台图像管线共用 `infer` 的判定集合，保证提取侧与缓存校验侧口径一致。
/// 参数：data - 图片字节数据。
/// 返回：true 表示是可识别位图。
pub fn is_raster_icon(data: &[u8]) -> bool {
    infer::is_image(data)
}

/// 按指定 MIME 编码为 data URL。
/// 参数：mime - 内容类型（调用方已知，如按扩展名推断）；data - 字节数据。
/// 返回：data URL 字符串。
pub fn to_data_url_with_mime(mime: &str, data: &[u8]) -> String {
    format!(
        "data:{};base64,{}",
        mime,
        base64::engine::general_purpose::STANDARD.encode(data)
    )
}

/// 将图片字节编码为 data URL。
/// 参数：data - 图片字节数据。
/// 返回：data URL 字符串；空数据返回空字符串；无法识别为位图时按 PNG 标注。
pub fn to_data_url(data: &[u8]) -> String {
    if data.is_empty() {
        return String::new();
    }
    let mime = infer::get(data)
        .filter(|kind| kind.matcher_type() == MatcherType::Image)
        .map(|kind| kind.mime_type())
        .unwrap_or("image/png");
    to_data_url_with_mime(mime, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 各格式的字节头（嗅探只读魔数，不需要完整文件）。
    const HEADERS: [(&[u8], &str); 8] = [
        (b"RIFF\x00\x00\x00\x00WEBPVP8L", "image/webp"),
        (b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR", "image/png"),
        (&[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10], "image/jpeg"),
        (b"GIF89a\x01\x00", "image/gif"),
        (
            &[0x00, 0x00, 0x01, 0x00, 0x01, 0x00],
            "image/vnd.microsoft.icon",
        ),
        (b"BM\x00\x00\x00\x00", "image/bmp"),
        (b"II*\x00\x08\x00\x00\x00\x00\x00", "image/tiff"),
        (
            b"\x00\x00\x00\x18ftypavif\x00\x00\x00\x00avifmif1",
            "image/avif",
        ),
    ];

    /// 每种位图字节头都必须被判为位图并标注对应 MIME，含管线回退路径可能透出的 AVIF/TIFF。
    #[test]
    fn detects_headers_and_labels_mime() {
        for (bytes, mime) in HEADERS {
            assert!(is_raster_icon(bytes), "字节头 {bytes:?} 应判为位图");
            let url = to_data_url(bytes);
            assert!(
                url.starts_with(&format!("data:{mime};base64,")),
                "字节头 {bytes:?} 期望 {mime}，实际 {url}"
            );
        }
    }

    /// 非位图（如 SVG 文本）不按位图处理；未知字节回退 image/png，空数据返回空串。
    #[test]
    fn falls_back_for_unknown_and_empty_bytes() {
        assert!(!is_raster_icon(
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"
        ));
        assert!(to_data_url(b"not an image").starts_with("data:image/png;base64,"));
        assert_eq!(to_data_url(b""), "");
    }
}
