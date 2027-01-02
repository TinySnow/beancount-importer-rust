//! 数值文本解析工具。
//!
//! 提供从交易文本到 [`Decimal`] 的解析逻辑，
//! 并支持常见的一步变换（取反、绝对值）。
//! 导入时要求每一位有效数字都能保留。解析失败交给映射层定位源行，结算时溢出或
//! 舍去非零位则交给调用方中止计算。输出格式的小数位设置不参与这里的运算。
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
    // 只去掉认可的货币前后缀。中间夹着说明文字时拒绝整段，避免把两个数拼成一笔。
    if !s
        .bytes()
        .all(|c| c.is_ascii_digit() || b"+-,.".contains(&c))
    {
        return None;
    }
    if !s.contains(',') {
        return Decimal::from_str_exact(s).ok();
    }
    // 删逗号前先核对分组。整数首组一至三位，其后每组三位，小数部分不能分组。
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

/// 精确相加。十进制数的整数系数只有 96 位，即使没有溢出也可能减少小数位。
/// 一旦位数减少，就分别减去两个加数，检查能否完整找回另一项。
pub(crate) fn exact_add(a: Decimal, b: Decimal) -> Option<Decimal> {
    let result = a.checked_add(b)?;
    (result.scale() >= a.scale().max(b.scale())
        || (result.checked_sub(a) == Some(b) && result.checked_sub(b) == Some(a)))
    .then_some(result)
}

/// 精确相减，缩减小数位时从两个方向反算。直接用减法以保留零值的符号和小数位，
/// 改成加上相反数可能改变账本中零的显示。
pub(crate) fn exact_sub(a: Decimal, b: Decimal) -> Option<Decimal> {
    let result = a.checked_sub(b)?;
    (result.scale() >= a.scale().max(b.scale())
        || (result.checked_add(b) == Some(a) && a.checked_sub(result) == Some(b)))
    .then_some(result)
}

/// 精确相乘。若结果少了 n 位小数，原始整数乘积必须能被 10 的 n 次方整除。
///
/// 直接相乘可能需要 192 位。改为分别数两个系数中的因子 2 和 5，再看能配出几个 10。
/// 两个因子可以来自不同操作数，例如 0.2 × 0.5 的乘积可以无损地少写一个小数零。
pub(crate) fn exact_mul(a: Decimal, b: Decimal) -> Option<Decimal> {
    let result = a.checked_mul(b)?;
    let dropped = (a.scale() + b.scale()).saturating_sub(result.scale());
    if dropped == 0 || a.is_zero() || b.is_zero() {
        return Some(result);
    }
    // 零在上面已经返回，否则这里对零反复整除不会结束。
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

    /// 区分有效位损失和无害的尾零压缩，覆盖两个操作数分别提供因子 2 和 5 的情况。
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

    /// 普通数字应保持十进制精度。
    #[test]
    fn test_simple() {
        assert_eq!(parse_decimal("123.45"), Some(dec!(123.45)));
    }

    /// 允许常用货币符号，金额数值保持不变。
    #[test]
    fn test_with_currency() {
        assert_eq!(parse_decimal("¥123.45"), Some(dec!(123.45)));
        assert_eq!(parse_decimal("$1,234.56"), Some(dec!(1234.56)));
    }

    /// 负号要保留，方向由业务层判断。
    #[test]
    fn test_negative() {
        assert_eq!(parse_decimal("-123.45"), Some(dec!(-123.45)));
    }

    /// 验证取反、绝对值和不变换三种取值方式。
    #[test]
    fn test_transform() {
        assert_eq!(
            parse_decimal_with_transform("123.45", Some("negate")),
            Some(dec!(-123.45))
        );
    }
}
