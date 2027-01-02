//! 数值文本解析工具。
//!
//! 提供从交易文本到 [`Decimal`](rust_decimal::Decimal) 的解析逻辑，
//! 并支持常见的一步变换（取反、绝对值）。
//!
//! # 示例
//! ```rust
//! use beancount_importer_rust::utils::decimal::parse_decimal;
//! use rust_decimal::Decimal;
//!
//! assert_eq!(parse_decimal("$1,234.56"), Some(Decimal::new(123456, 2)));
//! ```

use rust_decimal::Decimal;

/// 解析数值字符串。
///
/// 自动处理：
/// - 货币符号 (¥, $, €)
/// - 千分位分隔符 (1,234.56)
/// - 正负号
///
/// # 参数
/// - `s`：待解析文本。
///
/// # 返回值
/// 解析成功返回 `Some(Decimal)`，失败返回 `None`。
///
/// # 示例
/// ```rust
/// use beancount_importer_rust::utils::decimal::parse_decimal;
/// use rust_decimal::Decimal;
///
/// assert_eq!(parse_decimal("123.45"), Some(Decimal::new(12345, 2)));
/// assert_eq!(parse_decimal("¥1,234.56"), Some(Decimal::new(123456, 2)));
/// assert_eq!(parse_decimal(""), None);
/// ```
pub fn parse_decimal(s: &str) -> Option<Decimal> {
    let s = s.trim();
    let units = [
        "CNY", "RMB", "USD", "HKD", "EUR", "GBP", "JPY", "¥", "￥", "$", "€", "£", "元",
    ];
    let s = if s.starts_with(|ch: char| ch.is_ascii_digit() || matches!(ch, '-' | '+' | '.'))
        && s.ends_with(|ch: char| ch.is_ascii_digit())
    {
        s
    } else {
        units
            .iter()
            .find_map(|u| s.strip_prefix(u).or_else(|| s.strip_suffix(u)))
            .unwrap_or(s)
            .trim()
    };
    // Keep signs and grouping strict: never turn "12x34" into 1234.
    if !s
        .bytes()
        .all(|c| c.is_ascii_digit() || b"+-,.".contains(&c))
    {
        return None;
    }
    if !s.contains(',') {
        return Decimal::from_str_exact(s).ok();
    }
    let (integer, fraction) = s.split_once('.').unwrap_or((s, ""));
    let mut groups = integer.trim_start_matches(['+', '-']).split(',');
    if fraction.contains(',')
        || !(1..=3).contains(&groups.next()?.len())
        || groups.any(|g| g.len() != 3)
    {
        return None;
    }
    Decimal::from_str_exact(&s.replace(',', "")).ok()
}

/// 解析数值并应用可选变换。
///
/// 支持的变换：
/// - `"negate"`：取相反数；
/// - `"abs"`：取绝对值；
/// - 其他值或 `None`：保持原值。
///
/// # 参数
/// - `s`：待解析文本。
/// - `transform`：可选变换名称。
///
/// # 示例
/// ```rust
/// use beancount_importer_rust::utils::decimal::parse_decimal_with_transform;
/// use rust_decimal::Decimal;
///
/// assert_eq!(
///     parse_decimal_with_transform("123.45", Some("negate")),
///     Some(Decimal::new(-12345, 2))
/// );
/// assert_eq!(
///     parse_decimal_with_transform("-123.45", Some("abs")),
///     Some(Decimal::new(12345, 2))
/// );
/// ```
pub fn parse_decimal_with_transform(s: &str, transform: Option<&str>) -> Option<Decimal> {
    let value = parse_decimal(s)?;

    Some(match transform {
        Some("negate") => -value,
        Some("abs") => value.abs(),
        _ => value,
    })
}

/// Decimal's checked operations can still round to fit the 96-bit mantissa.
/// A sum is exact only if removing either addend recovers the other.
pub(crate) fn exact_add(a: Decimal, b: Decimal) -> Option<Decimal> {
    let result = a.checked_add(b)?;
    (result.scale() >= a.scale().max(b.scale())
        || (result.checked_sub(a) == Some(b) && result.checked_sub(b) == Some(a)))
    .then_some(result)
}

/// Use checked_sub directly to preserve the sign and scale of a zero result.
pub(crate) fn exact_sub(a: Decimal, b: Decimal) -> Option<Decimal> {
    let result = a.checked_sub(b)?;
    (result.scale() >= a.scale().max(b.scale())
        || (result.checked_add(b) == Some(a) && a.checked_sub(result) == Some(b)))
    .then_some(result)
}

/// A reduction in product scale is lossless only when every discarded
/// decimal digit is zero. Count factors in the operands, without constructing
/// a potentially 192-bit product. This also handles cross factors (2 * 5).
pub(crate) fn exact_mul(a: Decimal, b: Decimal) -> Option<Decimal> {
    let result = a.checked_mul(b)?;
    let dropped = (a.scale() + b.scale()).saturating_sub(result.scale());
    if dropped == 0 || a.is_zero() || b.is_zero() {
        return Some(result);
    }
    let factors = |mut n: i128, divisor: i128| {
        let mut count = 0;
        while n % divisor == 0 {
            count += 1;
            n /= divisor;
        }
        count
    };
    [2, 5]
        .into_iter()
        .all(|d| factors(a.mantissa(), d) + factors(b.mantissa(), d) >= dropped)
        .then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn exact_arithmetic_rejects_rounding_but_accepts_zero_padding_and_cross_factors() {
        let tick = Decimal::new(1, 28);
        assert_eq!(exact_add(Decimal::MAX, tick), None);
        assert_eq!(exact_sub(Decimal::MAX, tick), None);
        assert_eq!(exact_mul(tick, dec!(0.5)), None);
        assert_eq!(exact_mul(Decimal::new(2, 28), dec!(0.5)), Some(tick));
        assert_eq!(exact_mul(Decimal::MAX, dec!(1.00)), Some(Decimal::MAX));
        assert_eq!(
            exact_sub(Decimal::ZERO, Decimal::ZERO).unwrap().to_string(),
            "0"
        );
    }

    #[test]
    fn test_simple() {
        assert_eq!(parse_decimal("123.45"), Some(dec!(123.45)));
    }

    #[test]
    fn test_with_currency() {
        assert_eq!(parse_decimal("¥123.45"), Some(dec!(123.45)));
        assert_eq!(parse_decimal("$1,234.56"), Some(dec!(1234.56)));
    }

    #[test]
    fn test_negative() {
        assert_eq!(parse_decimal("-123.45"), Some(dec!(-123.45)));
    }

    #[test]
    fn test_transform() {
        assert_eq!(
            parse_decimal_with_transform("123.45", Some("negate")),
            Some(dec!(-123.45))
        );
    }
}
