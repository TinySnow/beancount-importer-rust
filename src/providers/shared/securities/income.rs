//! 证券现金收益（红利、股息）分录构建。
//!
//! 与普通买卖不同，这类记录不改变证券持仓：
//! - 记录中的 `quantity` 只是享有分红的股数，不是成交数量；
//! - `unit_price` 通常为 0，不能用它推导成交金额。
//!
//! 分录模型：借券商现金账户，贷收益账户（优先 `securities_accounts.pnl_account`，
//! 再回退 `default.income_account`）。不产生证券持仓分录、成本、费用或已实现盈亏。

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
    let amount = ctx.amount(|| {
        format!(
            "Missing cash amount for security cash income '{}'",
            ctx.record.transaction_type.as_deref().unwrap_or("")
        )
    })?;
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
    let fee_total = record
        .fee
        .unwrap_or_default()
        .checked_add(record.tax.unwrap_or_default())
        .ok_or_else(|| ImporterError::Conversion("income fee overflow".into()))?;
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
