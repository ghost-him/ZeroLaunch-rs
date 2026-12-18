pub mod access_policy;
pub mod atomic_file;
pub mod coalescing_refresh;
pub mod data_url;
pub mod file_prune;
pub mod font_database;
pub mod locale;
pub mod notification;
pub mod trace_id;
pub mod waiting_hashmap;
pub mod windows;

/// 折叠字符串中的连续空格为单个空格，并去除首尾空格
///
/// 与 legacy 版本的输入预处理保持一致，供评分输入归一化与关键词优化器复用。
///
/// # Arguments
/// * `input_text` - 原始输入字符串
///
/// # Returns
/// * 折叠后的字符串（可能等于原字符串）
pub fn collapse_repeated_spaces(input_text: &str) -> String {
    let mut result = String::new();
    let mut is_space = false;

    for c in input_text.chars() {
        if c != ' ' {
            result.push(c);
            is_space = false;
        } else if !is_space && !result.is_empty() {
            result.push(c);
            is_space = true;
        } else {
            is_space = true;
        }
    }

    if result.ends_with(' ') {
        result.pop();
    }

    result
}

/// 归一化搜索文本（查询串与候选项关键字共用）：转小写并折叠多余空格。
///
/// 供搜索入口与候选关键字缓存构建时调用，保证后续匹配直接使用归一化结果。
/// 参数：input_text - 原始文本。
/// 返回：小写且连续空格折叠为单个、去除首尾空格的字符串。
pub fn normalize_search_text(input_text: &str) -> String {
    collapse_repeated_spaces(&input_text.to_lowercase())
}

/// 移除名称中的版本号（括号内容及空格后的「数字.数字」模式）。
///
/// 与 legacy 版本的关键词预处理一致：`"PowerPoint 2024" → "PowerPoint"`、
/// `"Mozilla Firefox 115.0" → "Mozilla Firefox"`、括号内容整体移除。
/// 供候选管道归一化基与 version-number-remover 优化器复用。
///
/// # Arguments
/// * `input_text` - 原始输入字符串（可为任意大小写）
///
/// # Returns
/// * 清理版本号后的字符串（可能等于原字符串）
pub fn remove_version_number(input_text: &str) -> String {
    let mut ret = String::new();
    let mut s = 0;
    let mut in_version = false;
    let chars: Vec<char> = input_text.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];

        if ch == '(' {
            s += 1;
            in_version = true;
        } else if ch == ')' {
            if s > 0 {
                s -= 1;
            }
            in_version = false;
        } else if s == 0 && !in_version {
            // 空格后紧跟数字/点视为版本号起始，整体跳过（如 " 2024"、" 115.0"）。
            if (ch.is_ascii_digit() || ch == '.') && i > 0 && chars[i - 1] == ' ' {
                while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                    i += 1;
                }
                while i < chars.len() && chars[i] == ' ' {
                    i += 1;
                }
                i = i.saturating_sub(1);
                i += 1;
                continue;
            }
            ret.push(ch);
        }

        i += 1;
    }

    while ret.ends_with(' ') {
        ret.pop();
    }

    ret
}
