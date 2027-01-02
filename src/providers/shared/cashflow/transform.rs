//! 现金流原始记录到交易对象的编排入口。
//!
//! 该模块负责把来自不同 Provider 的现金流水记录转换为统一的
//! `Transaction`：先做规则匹配与字段归一，再根据收支方向选择账户并构建双分录。

use crate::{
    error::{ImporterError, ImporterResult},
    interface::provider::Provider,
    model::{
        config::provider::ProviderConfig,
        data::raw_record::{CashflowDirection, RawRecord},
        rule::rule_engine::RuleEngine,
        transaction::Transaction,
    },
    providers::shared::{cash_transaction, enrich},
};

use super::classify::infer_is_expense;

/// 银行/钱包/第三方支付类供应商的通用现金流转换入口。
///
/// 处理流程：
/// 1. 执行规则引擎并处理 `ignore`。
/// 2. 解析必要字段（日期、金额、币种）。
/// 3. 判定收支方向并构建分录。
/// 4. 附加订单号、扩展字段与规则输出元数据。
///
/// 当缺少必要字段时返回 `ImporterError::Conversion`，调用方可据此决定是否记录失败项。
pub(crate) fn transform_cashflow_record(
    // 统一使用 Provider trait 的 `name()` 结果作为 metadata 命名空间。
    provider: &dyn Provider,
    default_asset: &str,
    mut record: RawRecord,
    rule_engine: &RuleEngine,
    config: &ProviderConfig,
) -> ImporterResult<Option<Transaction>> {
    // 先匹配再检查转换必填项。读取阶段就已拒绝的坏行不会走到这里。
    let mut match_result = rule_engine.match_for_import(&record, provider.name())?;
    if match_result.ignore {
        return Ok(None);
    }

    let date = record
        .date
        .ok_or_else(|| ImporterError::Conversion("Missing date".into()))?;
    let amount = record
        .amount
        .ok_or_else(|| ImporterError::Conversion("Missing amount".into()))?;
    let currency = config.cash_currency(record.currency.as_deref());
    let narration = match_result
        .narration
        .take()
        .or(record.narration.take())
        .unwrap_or_else(|| "Unknown transaction".into());
    // “退款”等业务类型仍可参与匹配。分列账单的实际借贷方向以非零金额所在列为准。
    let is_expense = match record.split_direction {
        Some(direction) => direction == CashflowDirection::Expense,
        None => infer_is_expense(record.transaction_type.as_deref(), amount),
    };

    let asset = config
        .default_asset_account
        .as_deref()
        .unwrap_or(default_asset);
    let (debit, credit) = if is_expense {
        (
            config
                .default_expense_account
                .as_deref()
                .unwrap_or("Expenses:Unknown"),
            asset,
        )
    } else {
        (
            asset,
            config
                .default_income_account
                .as_deref()
                .unwrap_or("Income:Unknown"),
        )
    };
    // 允许只指定一侧。另一侧保留刚按收支方向算出的默认账户。
    let debit = match_result.debit_account.as_deref().unwrap_or(debit);
    let credit = match_result.credit_account.as_deref().unwrap_or(credit);
    let tx = cash_transaction(date, narration, debit, credit, amount, currency);
    enrich(tx, provider, &match_result, record, None).map(Some)
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;
    use rust_decimal_macros::dec;

    use crate::model::{
        config::{global::GlobalConfig, provider::ProviderConfig},
        data::raw_record::RawRecord,
        rule::rule_engine::RuleEngine,
    };

    use super::transform_cashflow_record;
    use crate::providers::banks::ccb::CcbProvider;

    /// 提取各条过账的单位，检查借贷两边是否一致。
    fn currencies(currency: Option<&str>, default: Option<&str>) -> Vec<String> {
        let mut record = RawRecord::new();
        record.date = NaiveDate::from_ymd_opt(2026, 3, 6);
        record.amount = Some(dec!(2000));
        record.currency = currency.map(String::from);
        record.transaction_type = Some("支出".to_string());
        record.narration = Some("基金下账".to_string());
        let config = ProviderConfig {
            default_currency: default.map(String::from),
            ..Default::default()
        };
        let global = GlobalConfig::default();
        let tx = transform_cashflow_record(
            &CcbProvider,
            "Assets:CCB",
            record,
            &RuleEngine::new(&[], &global),
            &config,
        )
        .expect("cashflow transform should succeed")
        .expect("record should not be ignored");
        tx.postings
            .into_iter()
            .map(|p| p.amount.expect("cash amount").currency)
            .collect()
    }

    /// 源行的人民币别名应统一为 CNY。
    #[test]
    fn normalizes_rmb_currency_from_record_to_cny() {
        assert_eq!(currencies(Some("人民币"), None), ["CNY", "CNY"]);
    }

    /// 缺少源币种时，对默认币种也做同样的规范化。
    #[test]
    fn normalizes_rmb_default_currency_when_record_currency_missing() {
        assert_eq!(currencies(None, Some("人民币")), ["CNY", "CNY"]);
    }

    /// 美元中文名应保留美元含义，不能回退成人民币。
    #[test]
    fn normalizes_chinese_usd_label_to_usd() {
        assert_eq!(currencies(Some("美元"), None), ["USD", "USD"]);
    }

    /// 有金额仍必须有日期，不能把坏行视为忽略。
    #[test]
    fn missing_date_with_amount_remains_a_conversion_error() {
        let mut record = RawRecord::new();
        record.amount = Some(dec!(520.00));
        record.transaction_type = Some("支出".to_string());

        let config = ProviderConfig::default();
        let global = GlobalConfig::default();
        let rule_engine = RuleEngine::new(&[], &global);

        let error =
            transform_cashflow_record(&CcbProvider, "Assets:CCB", record, &rule_engine, &config)
                .expect_err("a row with an amount but no date must still fail");

        assert!(error.to_string().contains("Missing date"));
    }
}
