//! 证券现金收益（红利、股息）分录构建。
//!
//! 与普通买卖不同，这类记录不改变证券持仓：
//! - 记录中的 `quantity` 只是享有分红的股数，不是成交数量；
//! - `unit_price` 通常为 0，不能用它推导成交金额。
//!
//! 分录模型：借券商现金账户，贷收益账户（优先 `securities_accounts.pnl_account`，
//! 再回退 `default.income_account`）。不产生证券持仓分录、成本、费用或已实现盈亏。

use rust_decimal::Decimal;

use crate::{
    error::{ImporterError, ImporterResult},
    model::{
        account::{amount::Amount, posting::Posting},
        config::{meta_value::MetaValue, provider::ProviderConfig},
        rule::match_result::MatchResult,
        transaction::Transaction,
    },
    providers::shared::{append_extra_metadata, append_order_id, apply_match_result},
};

use super::{SecurityTransformOptions, context::SecurityRecordContext, logic::derive_cash_account};

/// 构建证券现金收益分录。
///
/// 规则：
/// - 正金额：借现金账户、贷收益账户；
/// - 负金额（冲回）：借收益账户、贷现金账户；
/// - 规则显式指定的 `debit_account` 作为现金账户、`credit_account` 作为收益账户。
pub(super) fn build_cash_income_transaction(
    provider_name: &str,
    display_name: &str,
    options: SecurityTransformOptions,
    match_result: &MatchResult,
    config: &ProviderConfig,
    context: SecurityRecordContext,
) -> ImporterResult<Transaction> {
    let SecurityRecordContext {
        date,
        amount,
        cash_currency,
        payee,
        narration,
        transaction_type,
        reference,
        symbol,
        security_name,
        fee,
        tax,
        extra,
        ..
    } = context;

    let amount = amount.ok_or_else(|| {
        ImporterError::Conversion(format!(
            "Missing cash amount for security cash income '{}'",
            transaction_type.as_deref().unwrap_or("")
        ))
    })?;

    let narration = match_result
        .narration
        .clone()
        .or(narration)
        .or_else(|| transaction_type.clone())
        .unwrap_or_else(|| "Security income".to_string());

    let broker_cash_account = config
        .securities_cash_account()
        .map(str::to_string)
        .unwrap_or_else(|| derive_cash_account(config.default_asset_account.as_deref()));

    let income_account = match_result
        .credit_account
        .clone()
        .or_else(|| config.securities_pnl_account().map(str::to_string))
        .or(config.default_income_account.clone())
        .filter(|value| value != "Income:Unknown")
        .unwrap_or_else(|| "Income:Investing:Dividends".to_string());

    let cash_account = match_result
        .debit_account
        .clone()
        .unwrap_or(broker_cash_account);

    let abs_amount = amount.abs();
    let mut tx = Transaction::new(date, narration);

    if amount.is_sign_negative() {
        // 负数冲回：冲减收益、减少现金。
        tx = tx.with_posting(
            Posting::new(&income_account)
                .with_amount(Amount::new(abs_amount, cash_currency.clone())),
        );
        tx = tx.with_posting(
            Posting::new(&cash_account).with_amount(Amount::new(-abs_amount, cash_currency)),
        );
    } else {
        tx = tx.with_posting(
            Posting::new(&cash_account).with_amount(Amount::new(abs_amount, cash_currency.clone())),
        );
        tx = tx.with_posting(
            Posting::new(&income_account).with_amount(Amount::new(-abs_amount, cash_currency)),
        );
    }

    if let Some(symbol) = symbol.filter(|value| !value.trim().is_empty()) {
        tx = tx.with_meta("symbol", MetaValue::String(symbol));
    }
    if let Some(security_name) = security_name {
        tx = tx.with_meta("securityName", MetaValue::String(security_name));
    }
    if let Some(fee) = fee {
        tx = tx.with_meta("fee", MetaValue::Number(fee));
    }
    if let Some(tax) = tax {
        tx = tx.with_meta("tax", MetaValue::Number(tax));
    }

    tx = append_order_id(tx, provider_name, reference);
    tx = append_extra_metadata(tx, provider_name, extra);
    tx = apply_match_result(
        tx,
        provider_name,
        match_result,
        payee.or_else(|| Some(options.default_payee.to_string())),
        display_name,
    );

    // 现金收益不是买卖，不产生已实现盈亏；显式写 0，避免下游把
    // 缺失字段误读为未计算。
    let fee_total = fee.unwrap_or_default() + tax.unwrap_or_default();
    tx = tx
        .with_meta("grossPnl", MetaValue::Number(Decimal::ZERO))
        .with_meta("feeTotal", MetaValue::Number(fee_total))
        .with_meta("netPnl", MetaValue::Number(Decimal::ZERO));

    Ok(tx)
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;
    use rust_decimal::Decimal;
    use rust_decimal_macros::dec;

    use crate::model::{
        config::provider::{ProviderConfig, SecuritiesAccountsConfig},
        rule::match_result::MatchResult,
    };

    use super::{SecurityRecordContext, SecurityTransformOptions, build_cash_income_transaction};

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

    fn dividend_context() -> SecurityRecordContext {
        SecurityRecordContext {
            date: NaiveDate::from_ymd_opt(2026, 11, 13).expect("valid date"),
            amount: Some(dec!(15)),
            cash_currency: "CNY".to_string(),
            payee: Some("中国银河".to_string()),
            narration: Some("红利入账".to_string()),
            transaction_type: Some("红利入账".to_string()),
            reference: None,
            symbol: Some("601881".to_string()),
            security_name: Some("中国银河".to_string()),
            quantity: Some(dec!(100)),
            unit_price: Some(dec!(0)),
            fee: None,
            tax: None,
            extra: Default::default(),
        }
    }

    #[test]
    fn dividend_credits_income_without_touching_holdings() {
        let tx = build_cash_income_transaction(
            "yinhe",
            "银河证券",
            SecurityTransformOptions {
                default_payee: "Galaxy",
            },
            &MatchResult::default(),
            &yinhe_config(),
            dividend_context(),
        )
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
        let tx = build_cash_income_transaction(
            "yinhe",
            "银河证券",
            SecurityTransformOptions {
                default_payee: "Galaxy",
            },
            &MatchResult::default(),
            &yinhe_config(),
            dividend_context(),
        )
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
