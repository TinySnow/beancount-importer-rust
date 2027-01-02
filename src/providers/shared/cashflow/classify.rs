//! 现金流方向判定逻辑。
//!
//! 本模块聚焦“是否为支出”的语义判定，提供对中英文关键字和金额符号的
//! 组合推断，供现金流转换流程复用。

use rust_decimal::Decimal;

/// 根据方向字段与金额符号推断是否为支出。
///
/// 判定优先级：
/// 1. 方向字段中的中英文关键词。
/// 2. 若方向缺失或无法识别，则回退到金额符号（正数视为支出）。
///
/// 这个回退约定只适用于普通现金流。缺少可识别方向时，负数和零都走收入分支。
/// 若输入的正负号本身表示方向，映射时先取绝对值就会丢掉这条线索。
pub(super) fn infer_is_expense(direction: Option<&str>, amount: Decimal) -> bool {
    use crate::model::data::raw_record::CashflowDirection;
    direction
        .and_then(CashflowDirection::parse)
        .map_or(amount > Decimal::ZERO, |v| v == CashflowDirection::Expense)
}

#[cfg(test)]
mod tests {
    use rust_decimal::Decimal;

    use super::infer_is_expense;

    /// 中文收支关键词优先于金额符号。
    #[test]
    fn infers_expense_from_direction_keywords() {
        assert!(infer_is_expense(Some("支出"), Decimal::ZERO));
        assert!(infer_is_expense(Some("转出"), Decimal::ZERO));
        assert!(!infer_is_expense(Some("收入"), Decimal::ZERO));
        assert!(!infer_is_expense(Some("转入"), Decimal::ZERO));
    }

    /// 兼容英文收入、支出提示。
    #[test]
    fn infers_expense_from_english_keywords() {
        assert!(infer_is_expense(Some("expense"), Decimal::ZERO));
        assert!(infer_is_expense(Some("out"), Decimal::ZERO));
        assert!(!infer_is_expense(Some("income"), Decimal::ZERO));
        assert!(!infer_is_expense(Some("in"), Decimal::ZERO));
    }

    /// 缺失方向时才按现金流的金额约定回退。
    #[test]
    fn falls_back_to_amount_sign_when_direction_missing() {
        assert!(infer_is_expense(None, Decimal::new(10, 0)));
        assert!(!infer_is_expense(None, Decimal::new(-10, 0)));
    }
}
