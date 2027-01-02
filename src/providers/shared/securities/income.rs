//! 证券现金收益（红利、股息）分录构建。
//!
//! 与普通买卖不同，这类记录不改变证券持仓：
//! - 记录中的 `quantity` 只是享有分红的股数，不是成交数量；
//! - `unit_price` 通常为 0，不能用它推导成交金额。
//!
//! 正常入账时借现金、贷收益，冲回时交换两侧。费用和税额之和单独展示，
//! 不从已给的现金金额中再扣一遍。分红不出售持仓，买卖毛收益和净收益都记零。

use rust_decimal::Decimal;

use super::{context::SecurityRecordContext, logic::broker_cash};
use crate::{
    error::{ImporterError, ImporterResult},
    model::{config::meta_value::MetaValue, transaction::Transaction},
    providers::shared::cash_transaction,
};

/// 构建证券现金收益分录。
///
/// 规则：
/// - 正金额：借现金账户、贷收益账户；
/// - 负金额（冲回）：借收益账户、贷现金账户；
/// - 规则显式指定的 `debit_account` 作为现金账户、`credit_account` 作为收益账户。
pub(super) fn build_cash_income_transaction(
    mut ctx: SecurityRecordContext,
) -> ImporterResult<Transaction> {
    let amount = ctx.amount(|| "Missing cash amount for security cash income".into())?;
    let narration = ctx.narration("Security income");
    let config = ctx.config;
    let match_result = &ctx.rules;
    let record = &ctx.record;
    let broker_cash_account = broker_cash(config);

    let income_account = match_result
        .credit_account
        .as_deref()
        .or_else(|| config.securities_pnl_account())
        .or(config.default_income_account.as_deref())
        .filter(|value| *value != "Income:Unknown")
        .unwrap_or("Income:Investing:Dividends");

    let cash_account = match_result
        .debit_account
        .as_deref()
        .unwrap_or(&broker_cash_account);

    // 负数冲回：冲减收益、减少现金。
    let (debit, credit) = if amount.is_sign_negative() {
        (income_account, cash_account)
    } else {
        (cash_account, income_account)
    };
    // 明细即使只有一项也纳入费用合计。这里不按持有股数乘单价推算现金。
    let fee_total = crate::utils::decimal::exact_add(
        record.fee.unwrap_or_default(),
        record.tax.unwrap_or_default(),
    )
    .ok_or_else(|| ImporterError::Conversion("income fee overflow or precision loss".into()))?;
    let tx = cash_transaction(
        ctx.date,
        narration,
        debit,
        credit,
        amount,
        config.cash_currency(record.currency.as_deref()),
    );
    let tx = ctx.enrich(tx)?;
    Ok(tx
        .with_meta("grossPnl", MetaValue::Number(Decimal::ZERO))
        .with_meta("feeTotal", MetaValue::Number(fee_total))
        .with_meta("netPnl", MetaValue::Number(Decimal::ZERO)))
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;
    use rust_decimal::Decimal;
    use rust_decimal_macros::dec;

    use crate::model::{
        config::provider::{ProviderConfig, SecuritiesAccountsConfig},
        data::raw_record::RawRecord,
    };

    use super::{super::context::sample, build_cash_income_transaction};

    /// 提供券商现金和收益账户供分红分支使用。
    fn yinhe_config() -> ProviderConfig {
        ProviderConfig {
            default_asset_account: Some("Assets:Broker:Galaxy:Securities".to_string()),
            securities_accounts: SecuritiesAccountsConfig {
                cash_account: Some("Assets:Broker:Galaxy:Cash".to_string()),
                pnl_account: Some("Income:Broker:Galaxy:PnL".to_string()),
                ..SecuritiesAccountsConfig::default()
            },
            ..ProviderConfig::default()
        }
    }

    /// 构造带证券信息的现金分红，防止误判为买卖。
    fn dividend() -> RawRecord {
        RawRecord {
            date: NaiveDate::from_ymd_opt(2026, 11, 13),
            amount: Some(dec!(15)),
            payee: Some("中国银河".to_string()),
            narration: Some("红利入账".to_string()),
            transaction_type: Some("红利入账".to_string()),
            symbol: Some("601881".to_string()),
            security_name: Some("中国银河".to_string()),
            quantity: Some(dec!(100)),
            unit_price: Some(dec!(0)),

            ..Default::default()
        }
    }

    /// 核对收益和现金两侧，尤其不能冲减原有持股。
    #[test]
    fn dividend_credits_income_without_touching_holdings() {
        let tx = build_cash_income_transaction(sample(dividend(), &yinhe_config()))
            .expect("dividend should build");

        assert_eq!(tx.postings.len(), 2);
        assert_eq!(tx.postings[0].account, "Assets:Broker:Galaxy:Cash");
        assert_eq!(tx.postings[1].account, "Income:Broker:Galaxy:PnL");
        assert_eq!(
            tx.postings[0].amount.as_ref().map(|value| value.number),
            Some(dec!(15))
        );
        assert_eq!(
            tx.postings[1].amount.as_ref().map(|value| value.number),
            Some(dec!(-15))
        );
        // 不能生成任何证券持仓分录（那会冲掉 100 股及成本）。
        assert!(
            tx.postings
                .iter()
                .all(|posting| !posting.account.contains("Securities"))
        );
    }

    /// 分红收入与买卖损益分开，后者保持零。
    #[test]
    fn dividend_has_zero_realized_pnl_metadata() {
        let tx = build_cash_income_transaction(sample(dividend(), &yinhe_config()))
            .expect("dividend should build");

        assert_eq!(
            tx.metadata.get("grossPnl"),
            Some(&crate::model::config::meta_value::MetaValue::Number(
                Decimal::ZERO
            ))
        );
        assert_eq!(
            tx.metadata.get("netPnl"),
            Some(&crate::model::config::meta_value::MetaValue::Number(
                Decimal::ZERO
            ))
        );
        assert!(tx.metadata.contains_key("symbol"));
    }
}
