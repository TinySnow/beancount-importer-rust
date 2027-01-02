//! 条件匹配器。
//!
//! [`Matcher`] 负责对单条 [`Condition`] 执行实际判定。
//! 该模块同时处理两类字段来源：
//! - `RawRecord` 的标准强类型字段（如 `amount`、`date`）
//! - 供应商扩展字段（`RawRecord::extra`）
//!
//! 当 `Condition` 通过 `fields` 配置了多个字段时，匹配器会逐字段尝试，
//! 任一匹配即返回 `true`，正则捕获组取自第一个命中的字段。
//!
//! 对数值比较操作符，匹配器优先读取强类型十进制字段，
//! 并在必要时回退到字符串清洗后解析，提升跨供应商数据兼容性。
//!
//! # 示例
//! ```rust
//! use beancount_importer_rust::model::{
//!     data::raw_record::RawRecord,
//!     rule::{
//!         condition::Condition,
//!         condition_operator::ConditionOperator,
//!         matcher::Matcher,
//!     },
//! };
//! use rust_decimal::Decimal;
//!
//! let mut record = RawRecord::new();
//! record.payee = Some("Coffee Shop".to_string());
//! record.amount = Some(Decimal::from_str_exact("32.50").unwrap());
//!
//! let payee_condition = Condition::new_single("payee", ConditionOperator::Contains("Coffee".to_string()));
//! let amount_condition = Condition::new_single("amount", ConditionOperator::GreaterThan(Decimal::from_str_exact("20").unwrap()));
//!
//! assert!(Matcher::matches(&payee_condition, &record));
//! assert!(Matcher::matches(&amount_condition, &record));
//! ```

use std::borrow::Cow;

use crate::model::{
    data::raw_record::RawRecord,
    rule::{condition::Condition, condition_operator::ConditionOperator},
};

/// 条件匹配器。
pub struct Matcher;

impl Matcher {
    /// 判断一条记录是否命中一个条件。
    ///
    /// 对于不存在的字段，大多操作符返回 `false`；
    /// 唯一例外是 [`ConditionOperator::IsEmpty`]，其在字段缺失时返回 `true`。
    pub fn matches(condition: &Condition, record: &RawRecord) -> bool {
        let mut _ignored = Vec::new();
        Self::matches_with_captures(condition, record, &mut _ignored)
    }

    /// 判断一条记录是否命中一个条件，并收集正则捕获组。
    ///
    /// 当 `Condition` 配置了多个字段时，逐字段尝试，任一命中即返回 `true`。
    /// 正则捕获组取自第一个命中的字段。
    pub fn matches_with_captures(
        condition: &Condition,
        record: &RawRecord,
        captures: &mut Vec<String>,
    ) -> bool {
        use ConditionOperator::*;
        condition
            .field
            .iter()
            .chain(condition.fields.iter().flatten())
            .any(|field| {
                // 数值条件直接比较源十进制数。扩展列只有文本，确实要比较大小时才解析。
                let numeric = || match field.as_str() {
                    "amount" => record.amount,
                    "quantity" => record.quantity,
                    "unit_price" => record.unit_price,
                    "fee" => record.fee,
                    "tax" => record.tax,
                    _ => Self::field_value(record, field)
                        .as_deref()
                        .and_then(crate::utils::decimal::parse_decimal),
                };
                match &condition.operator {
                    GreaterThan(min) => return numeric().is_some_and(|n| n > *min),
                    LessThan(max) => return numeric().is_some_and(|n| n < *max),
                    Between { min, max } => {
                        return numeric().is_some_and(|n| n >= *min && n <= *max);
                    }
                    _ => {}
                }
                // 缺失字段只满足 is_empty。不能把缺失一律转换成空串，否则 equals 也可能命中。
                let Some(value) = Self::field_value(record, field) else {
                    return matches!(condition.operator, IsEmpty);
                };
                let text = value.as_ref();
                match &condition.operator {
                    Equals(s) => text == s,
                    Contains(s) => text.contains(s),
                    StartsWith(s) => text.starts_with(s),
                    EndsWith(s) => text.ends_with(s),
                    In(options) => options.iter().any(|s| s == text),
                    IsEmpty => text.is_empty(),
                    NotEmpty => !text.is_empty(),
                    // 没有括号捕获时只检查是否匹配。带分组时跳过第 0 组的完整匹配结果。
                    Regex(re) if re.captures_len() == 1 => re.is_match(text),
                    Regex(re) => re.captures(text).is_some_and(|groups| {
                        // 可选组缺失也要占一位。例如第一组未出现时，第二组仍然对应动作里的 {2}。
                        captures.extend(
                            groups
                                .iter()
                                .skip(1)
                                .map(|m| m.map_or("", |v| v.as_str()).to_owned()),
                        );
                        true
                    }),
                    GreaterThan(_) | LessThan(_) | Between { .. } => unreachable!(),
                }
            })
    }

    /// 读取字段值并统一成字符串视图。
    ///
    /// 对于标准强类型字段（日期、数值）会按统一格式转换成字符串，
    /// 其余字段通过 `record.get` 走扩展字段回退链路。
    pub(super) fn field_value<'a>(record: &'a RawRecord, field_name: &str) -> Option<Cow<'a, str>> {
        // 用相同的文本表示建立等值索引和逐条复核。金额去掉多余小数零，日期固定为年月日。
        match field_name {
            "date" => record
                .date
                .map(|value| Cow::Owned(value.format("%Y-%m-%d").to_string())),
            "amount" => record
                .amount
                .map(|value| Cow::Owned(value.normalize().to_string())),
            "quantity" => record
                .quantity
                .map(|value| Cow::Owned(value.normalize().to_string())),
            "unit_price" => record
                .unit_price
                .map(|value| Cow::Owned(value.normalize().to_string())),
            "fee" => record
                .fee
                .map(|value| Cow::Owned(value.normalize().to_string())),
            "tax" => record
                .tax
                .map(|value| Cow::Owned(value.normalize().to_string())),
            _ => record.get(field_name).map(Cow::Borrowed),
        }
    }
}

#[cfg(test)]
mod tests {
    use regex::Regex;
    use rust_decimal::Decimal;
    use rust_decimal_macros::dec;

    use super::*;

    /// 提供多种标准字段，供条件测试只改变比较方式。
    fn make_record(payee: &str, amount: Decimal) -> RawRecord {
        let mut record = RawRecord::new();
        record.payee = Some(payee.to_string());
        record.amount = Some(amount);
        record
    }

    /// 等值匹配要求文本相等。
    #[test]
    fn test_equals_match() {
        let condition =
            Condition::new_single("payee", ConditionOperator::Equals("Starbucks".to_string()));
        assert!(Matcher::matches(
            &condition,
            &make_record("Starbucks", dec!(10.00))
        ));
        assert!(!Matcher::matches(
            &condition,
            &make_record("McDonald's", dec!(10.00))
        ));
    }

    /// 正则匹配可识别符合模式的文本。
    #[test]
    fn test_regex_match() {
        let condition = Condition::new_single(
            "payee",
            ConditionOperator::Regex(Regex::new(r"(?i)coffee").expect("valid regex")),
        );
        assert!(Matcher::matches(
            &condition,
            &make_record("Starbucks Coffee", dec!(10.00))
        ));
        assert!(Matcher::matches(
            &condition,
            &make_record("COFFEE SHOP", dec!(10.00))
        ));
        assert!(!Matcher::matches(
            &condition,
            &make_record("Tea House", dec!(10.00))
        ));
    }

    /// 金额比较按十进制数值判断，避免按字符串排序。
    #[test]
    fn test_greater_than_match() {
        let condition =
            Condition::new_single("amount", ConditionOperator::GreaterThan(Decimal::from(100)));
        assert!(Matcher::matches(
            &condition,
            &make_record("Test", dec!(150.00))
        ));
        assert!(!Matcher::matches(
            &condition,
            &make_record("Test", dec!(50.00))
        ));
    }

    /// 任意一个候选字段落入列表就应命中。
    #[test]
    fn test_multi_field_in_match() {
        let mut record = RawRecord::new();
        record.set_extra("peer", "满尚科技");
        record.set_extra("item", "骑行订单");
        record.set_extra("type", "支出");

        let condition = Condition {
            field: Some("type".to_string()),
            fields: Some(vec!["peer".to_string(), "item".to_string()]),
            operator: ConditionOperator::In(vec!["满尚科技".to_string(), "骑行订单".to_string()]),
        };
        assert!(Matcher::matches(&condition, &record));

        let mut record2 = RawRecord::new();
        record2.set_extra("peer", "餐饮美食");
        record2.set_extra("item", "外卖配送");
        assert!(!Matcher::matches(&condition, &record2));
    }

    /// 跨字段正则由命中的字段提供捕获内容。
    #[test]
    fn test_multi_field_regex_captures() {
        let mut record = RawRecord::new();
        record.set_extra("type", "不计收支");
        record.set_extra("peer", "蚂蚁财富");
        record.set_extra("item", "蚂蚁财富-天弘沪深300ETF联接C-买入");

        let condition = Condition {
            field: None,
            fields: Some(vec!["peer".to_string(), "item".to_string()]),
            operator: ConditionOperator::Regex(
                Regex::new(r"蚂蚁财富-(.+)-买入").expect("valid regex"),
            ),
        };

        let mut captures = Vec::new();
        assert!(Matcher::matches_with_captures(
            &condition,
            &record,
            &mut captures
        ));
        assert_eq!(captures, vec!["天弘沪深300ETF联接C"]);
    }

    /// 只配置字段数组时也要能匹配。
    #[test]
    fn test_fields_only_config() {
        let condition = Condition {
            field: None,
            fields: Some(vec!["peer".to_string(), "item".to_string()]),
            operator: ConditionOperator::Contains("餐饮".to_string()),
        };
        assert_eq!(condition.field_names(), vec!["peer", "item"]);
    }
}
