//! 将证券代码转换为持仓过账使用的商品名。例如数字开头的代码会加上 `SEC_`。
//!
//! 同一代码在买入、卖出和历史回放间必须保持一致。`symbol` 元数据仍保留源代码，
//! 便于对账。现金币种由配置和币种工具另行处理。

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

    /// 常见中文币种应变成统一代码。
    #[test]
    fn normalizes_chinese_currency_to_iso_code() {
        assert_eq!(normalize_cash_currency(Some("人民币")), "CNY");
        assert_eq!(normalize_cash_currency(Some("美元")), "USD");
    }

    /// 纯数字代码增加字母前缀以便写入商品名。
    #[test]
    fn prefixes_numeric_code_with_uppercase_sec_prefix() {
        let code = normalize_security_commodity("161226");
        assert_eq!(code, "SEC_161226");
    }

    /// 字母开头的标的不重复添加前缀。
    #[test]
    fn keeps_alphabetic_symbol_without_sec_prefix() {
        let code = normalize_security_commodity("GC001");
        assert_eq!(code, "GC001");
    }
}
