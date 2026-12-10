//! 宿主默认参数解析：模板占位符解析与启动参数填充。

use zerolaunch_plugin_api::services::parameter::types::{
    ParameterError, ParameterSnapshot, SystemParameter,
};
use zerolaunch_plugin_api::services::parameter::ParameterResolver;

/// 模板中的占位符类型
///
/// 解析模板后产生的占位符序列，按出现顺序排列。
/// 从左到右顺序构建结果字符串，避免从后往前替换时的位置偏移问题。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Placeholder {
    /// 纯文本片段
    Text(String),
    /// 用户提供的位置参数 {}
    UserArg,
    /// 系统提供的参数 {clip} {hwnd} {selection}
    System(SystemParameter),
}

/// 模板解析器
///
/// 负责将模板字符串解析为占位符序列，供 ParameterResolver 使用。
pub struct TemplateParser;

impl TemplateParser {
    /// 解析模板，返回占位符序列
    ///
    /// 支持的占位符格式：
    /// - `{}` - 位置参数
    /// - `{clip}` - 剪贴板内容
    /// - `{hwnd}` - 窗口句柄
    /// - `{selection}` - 选中文本
    pub fn parse(template: &str) -> Vec<Placeholder> {
        let mut placeholders = Vec::new();
        let chars: Vec<char> = template.chars().collect();
        let mut i = 0;
        let mut text_start = 0;

        while i < chars.len() {
            if chars[i] == '{' {
                // 找到左大括号，先保存之前的文本
                if i > text_start {
                    let text: String = chars[text_start..i].iter().collect();
                    placeholders.push(Placeholder::Text(text));
                }

                // 查找右大括号
                if let Some(end) = Self::find_closing_brace(&chars, i) {
                    let content: String = chars[i + 1..end].iter().collect();

                    let placeholder = if content.is_empty() {
                        // {} - 位置参数
                        Placeholder::UserArg
                    } else if let Some(sys_param) = SystemParameter::from_name(&content) {
                        // {clip} / {hwnd} / {selection} - 系统参数
                        Placeholder::System(sys_param)
                    } else {
                        // 未知参数名，当作位置参数处理
                        Placeholder::UserArg
                    };

                    placeholders.push(placeholder);
                    i = end + 1;
                    text_start = i;
                    continue;
                }
            }
            i += 1;
        }

        // 保存末尾的文本
        if text_start < chars.len() {
            let text: String = chars[text_start..].iter().collect();
            placeholders.push(Placeholder::Text(text));
        }

        placeholders
    }

    /// 查找匹配的右大括号
    fn find_closing_brace(chars: &[char], start: usize) -> Option<usize> {
        ((start + 1)..chars.len()).find(|&i| chars[i] == '}')
    }

    /// 统计模板中需要用户输入的参数数量（只统计位置参数）
    pub fn count_user_args(template: &str) -> usize {
        Self::parse(template)
            .iter()
            .filter(|p| matches!(p, Placeholder::UserArg))
            .count()
    }

    /// 检查模板是否包含系统参数
    pub fn has_system_params(template: &str) -> bool {
        Self::parse(template)
            .iter()
            .any(|p| matches!(p, Placeholder::System(_)))
    }
}

/// 默认参数解析器实现
///
/// 使用 TemplateParser 解析模板占位符，从快照和用户参数中填充值。
pub struct DefaultParameterResolver;

impl DefaultParameterResolver {
    /// 创建默认参数解析器
    pub fn new() -> Self {
        Self
    }
}

impl Default for DefaultParameterResolver {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl ParameterResolver for DefaultParameterResolver {
    async fn resolve(
        &self,
        template: &str,
        user_args: &[String],
        snapshot: &ParameterSnapshot,
    ) -> Result<String, ParameterError> {
        let placeholders = TemplateParser::parse(template);

        let mut result = String::new();
        let mut user_arg_index = 0;

        for placeholder in placeholders {
            match placeholder {
                Placeholder::Text(text) => result.push_str(&text),
                Placeholder::UserArg => {
                    if user_arg_index < user_args.len() {
                        result.push_str(&user_args[user_arg_index]);
                        user_arg_index += 1;
                    } else {
                        return Err(ParameterError::InsufficientArguments {
                            required: user_arg_index + 1,
                            actual: user_args.len(),
                        });
                    }
                }
                Placeholder::System(param) => {
                    result.push_str(&snapshot.get(param.as_key()));
                }
            }
        }

        Ok(result)
    }

    fn count_user_parameters(&self, template: &str) -> usize {
        TemplateParser::count_user_args(template)
    }

    fn has_system_parameters(&self, template: &str) -> bool {
        TemplateParser::has_system_params(template)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_snapshot(clipboard: &str, hwnd: &str, selection: &str) -> ParameterSnapshot {
        let mut snapshot = ParameterSnapshot::empty();
        if !clipboard.is_empty() {
            snapshot.insert("clipboard".to_string(), clipboard.to_string());
        }
        if !hwnd.is_empty() {
            snapshot.insert("hwnd".to_string(), hwnd.to_string());
        }
        if !selection.is_empty() {
            snapshot.insert("selection".to_string(), selection.to_string());
        }
        snapshot
    }

    #[test]
    fn test_parse_empty_template() {
        let placeholders = TemplateParser::parse("");
        assert_eq!(placeholders.len(), 0);
    }

    #[test]
    fn test_parse_no_parameters() {
        let placeholders = TemplateParser::parse("notepad.exe test.txt");
        assert_eq!(placeholders.len(), 1);
        assert_eq!(
            placeholders[0],
            Placeholder::Text("notepad.exe test.txt".to_string())
        );
    }

    #[test]
    fn test_parse_positional_parameter() {
        let placeholders = TemplateParser::parse("cmd /c echo {}");
        assert_eq!(placeholders.len(), 2);
        assert_eq!(
            placeholders[0],
            Placeholder::Text("cmd /c echo ".to_string())
        );
        assert_eq!(placeholders[1], Placeholder::UserArg);
    }

    #[test]
    fn test_parse_multiple_positional() {
        let placeholders = TemplateParser::parse("program {} {} {}");
        assert_eq!(placeholders.len(), 6);
        let user_args: Vec<_> = placeholders
            .iter()
            .filter(|p| matches!(p, Placeholder::UserArg))
            .collect();
        assert_eq!(user_args.len(), 3);
    }

    #[test]
    fn test_parse_clipboard_parameter() {
        let placeholders = TemplateParser::parse("notepad {clip}");
        assert_eq!(placeholders.len(), 2);
        assert_eq!(placeholders[0], Placeholder::Text("notepad ".to_string()));
        assert_eq!(
            placeholders[1],
            Placeholder::System(SystemParameter::Clipboard)
        );
    }

    #[test]
    fn test_parse_hwnd_parameter() {
        let placeholders = TemplateParser::parse("tool --hwnd {hwnd}");
        assert_eq!(placeholders.len(), 2);
        assert_eq!(
            placeholders[1],
            Placeholder::System(SystemParameter::WindowHandle)
        );
    }

    #[test]
    fn test_parse_selection_parameter() {
        let placeholders = TemplateParser::parse("translate {selection}");
        assert_eq!(placeholders.len(), 2);
        assert_eq!(
            placeholders[1],
            Placeholder::System(SystemParameter::Selection)
        );
    }

    #[test]
    fn test_parse_mixed_parameters() {
        let placeholders = TemplateParser::parse("program {} {clip} {} {hwnd}");
        assert_eq!(placeholders.len(), 8);
    }

    #[test]
    fn test_count_user_args() {
        assert_eq!(
            TemplateParser::count_user_args("program {} {clip} {} {hwnd}"),
            2
        );
        assert_eq!(TemplateParser::count_user_args("program {clip} {hwnd}"), 0);
        assert_eq!(TemplateParser::count_user_args("program {} {}"), 2);
        assert_eq!(TemplateParser::count_user_args("program {selection}"), 0);
        assert_eq!(
            TemplateParser::count_user_args("program {} {selection} {}"),
            2
        );
    }

    #[test]
    fn test_has_system_params() {
        assert!(TemplateParser::has_system_params("program {clip}"));
        assert!(TemplateParser::has_system_params("program {hwnd}"));
        assert!(TemplateParser::has_system_params("program {selection}"));
        assert!(TemplateParser::has_system_params("program {} {clip}"));
        assert!(!TemplateParser::has_system_params("program {}"));
        assert!(!TemplateParser::has_system_params("program"));
    }

    #[test]
    fn test_parse_trailing_text() {
        let placeholders = TemplateParser::parse("cmd /c echo {} --flag");
        assert_eq!(placeholders.len(), 3);
        assert_eq!(placeholders[2], Placeholder::Text(" --flag".to_string()));
    }

    #[tokio::test]
    async fn test_resolve_no_parameters() {
        let resolver = DefaultParameterResolver::new();
        let snapshot = make_snapshot("test", "12345", "");
        let result = resolver.resolve("notepad.exe", &[], &snapshot).await;
        assert_eq!(result.unwrap(), "notepad.exe");
    }

    #[tokio::test]
    async fn test_resolve_positional_parameters() {
        let resolver = DefaultParameterResolver::new();
        let snapshot = ParameterSnapshot::empty();
        let result = resolver
            .resolve("cmd /c echo {}", &["hello".to_string()], &snapshot)
            .await;
        assert_eq!(result.unwrap(), "cmd /c echo hello");
    }

    #[tokio::test]
    async fn test_resolve_clipboard_parameter() {
        let resolver = DefaultParameterResolver::new();
        let snapshot = make_snapshot("clipboard_content", "", "");
        let result = resolver.resolve("notepad {clip}", &[], &snapshot).await;
        assert_eq!(result.unwrap(), "notepad clipboard_content");
    }

    #[tokio::test]
    async fn test_resolve_hwnd_parameter() {
        let resolver = DefaultParameterResolver::new();
        let snapshot = make_snapshot("", "98765", "");
        let result = resolver.resolve("tool --hwnd {hwnd}", &[], &snapshot).await;
        assert_eq!(result.unwrap(), "tool --hwnd 98765");
    }

    #[tokio::test]
    async fn test_resolve_selection_parameter() {
        let resolver = DefaultParameterResolver::new();
        let snapshot = make_snapshot("", "", "selected text");
        let result = resolver
            .resolve("translate {selection}", &[], &snapshot)
            .await;
        assert_eq!(result.unwrap(), "translate selected text");
    }

    #[tokio::test]
    async fn test_resolve_mixed_parameters() {
        let resolver = DefaultParameterResolver::new();
        let snapshot = make_snapshot("clip_data", "54321", "selected");
        let result = resolver
            .resolve(
                "program {} {clip} {} {hwnd} {selection}",
                &["arg1".to_string(), "arg2".to_string()],
                &snapshot,
            )
            .await;
        assert_eq!(
            result.unwrap(),
            "program arg1 clip_data arg2 54321 selected"
        );
    }

    #[tokio::test]
    async fn test_argument_count_mismatch() {
        let resolver = DefaultParameterResolver::new();
        let snapshot = ParameterSnapshot::empty();
        let result = resolver
            .resolve("program {} {}", &["arg1".to_string()], &snapshot)
            .await;
        assert!(result.is_err());
    }

    #[test]
    fn test_count_user_parameters() {
        let resolver = DefaultParameterResolver::new();
        assert_eq!(resolver.count_user_parameters("program {}"), 1);
        assert_eq!(resolver.count_user_parameters("program {} {}"), 2);
        assert_eq!(resolver.count_user_parameters("program {clip} {hwnd}"), 0);
        assert_eq!(resolver.count_user_parameters("program {} {clip} {}"), 2);
    }

    #[test]
    fn test_has_system_parameters() {
        let resolver = DefaultParameterResolver::new();
        assert!(resolver.has_system_parameters("program {clip}"));
        assert!(resolver.has_system_parameters("program {hwnd}"));
        assert!(resolver.has_system_parameters("program {selection}"));
        assert!(!resolver.has_system_parameters("program {}"));
        assert!(!resolver.has_system_parameters("program"));
    }
}
