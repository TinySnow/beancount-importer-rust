//! 证券转换中的币种与标的代码归一化工具。
//!
//! 负责把 Provider 文本字段转换为 Beancount 可解析的稳定符号，
//! 包括现金币种标准化与证券商品代码规范化。

use crate::utils::text::starts_with_ascii_letter;

/// 将证券代码归一化为合法的 Beancount commodity。
///
/// 规则：
/// - 若净化后的代码以 ASCII 字母开头：直接使用大写代码；
/// - 否则统一添加 `SEC_` 前缀，避免以数字开头导致解析歧义。
/// - 只保留 ASCII 字母、数字、下划线、短横线和点号。空代码回退到 UNKNOWN。
pub(super) fn normalize_security_commodity(raw: &str) -> String {
    let mut token = String::with_capacity(raw.len() + 4);
    for b in raw
        .bytes()
        .filter(|b| b.is_ascii_alphanumeric() || b"_-.".contains(b))
    {
        token.push(b.to_ascii_uppercase() as char);
    }
    if token.is_empty() {
        token.push_str("UNKNOWN");
    } else if !starts_with_ascii_letter(&token) {
        token.insert_str(0, "SEC_");
    }
    token
}

#[cfg(test)]
mod tests {
    use super::normalize_security_commodity;
    use crate::utils::currency::normalize_cash_currency;

    #[test]
    fn normalizes_chinese_currency_to_iso_code() {
        assert_eq!(normalize_cash_currency(Some("人民币")), "CNY");
        assert_eq!(normalize_cash_currency(Some("美元")), "USD");
    }

    #[test]
    fn prefixes_numeric_code_with_uppercase_sec_prefix() {
        let code = normalize_security_commodity("161226");
        assert_eq!(code, "SEC_161226");
    }

    #[test]
    fn keeps_alphabetic_symbol_without_sec_prefix() {
        let code = normalize_security_commodity("GC001");
        assert_eq!(code, "GC001");
    }
}
