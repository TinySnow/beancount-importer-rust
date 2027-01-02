//! 文本辅助工具。
//!
//! 现金币种与证券商品名共用首字符检查。这里只判断第一个字符，调用方负责先清理空白，
//! 并检查后续是否含有该标识符不允许的字符。
//!
//! # 示例
//! ```rust
//! use beancount_importer_rust::utils::text::starts_with_ascii_letter;
//!
//! assert!(starts_with_ascii_letter("USD"));
//! assert!(!starts_with_ascii_letter("1USD"));
//! ```

/// 判断字符串首字符是否为 ASCII 字母。
///
/// 空字符串返回 `false`。
///
/// # 示例
/// ```rust
/// use beancount_importer_rust::utils::text::starts_with_ascii_letter;
///
/// assert!(starts_with_ascii_letter("A1"));
/// assert!(!starts_with_ascii_letter("_A1"));
/// assert!(!starts_with_ascii_letter(""));
/// ```
pub fn starts_with_ascii_letter(value: &str) -> bool {
    value
        .chars()
        .next()
        .map(|ch| ch.is_ascii_alphabetic())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::starts_with_ascii_letter;

    /// 只认首字符为 ASCII 字母的代码。
    #[test]
    fn detects_ascii_letter_prefix() {
        assert!(starts_with_ascii_letter("USD"));
        assert!(starts_with_ascii_letter("a1"));
        assert!(!starts_with_ascii_letter("1A"));
        assert!(!starts_with_ascii_letter(""));
    }
}
