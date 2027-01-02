//! 证券交易构建流程测试。
//!
//! 重点覆盖账户回退优先级，确保配置变体下的现金账户和利息账户行为稳定。

use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

use super::super::context::sample;
use super::build_security_trade_transaction;
use crate::model::{
    config::provider::{ProviderConfig, SecuritiesAccountsConfig},
    data::raw_record::RawRecord,
};

/// 构造普通证券成交，隔离账户选择和方向判定。
fn trade(
    amount: Decimal,
    tx_type: &str,
    symbol: &str,
    quantity: Decimal,
    unit_price: Option<Decimal>,
) -> RawRecord {
    RawRecord {
        date: NaiveDate::from_ymd_opt(2026, 3, 1),
        amount: Some(amount),
        narration: Some("security trade".to_string()),
        transaction_type: Some(tx_type.to_string()),
        symbol: Some(symbol.to_string()),
        security_name: Some("ETF".to_string()),
        quantity: Some(quantity),
        unit_price,
        ..Default::default()
    }
}

/// 未写现金账户时应使用券商的后备路径。
#[test]
fn uses_broker_cash_account_as_fallback_in_security_trade() {
    let config = ProviderConfig {
        default_asset_account: Some("Assets:Broker:Galaxy:Securities".to_string()),
        ..ProviderConfig::default()
    };

    let tx = build_security_trade_transaction(sample(
        trade(dec!(1000), "buy", "159915", dec!(100), Some(dec!(10))),
        &config,
    ))
    .expect("trade should build");

    let has_expected_cash_account = tx
        .postings
        .iter()
        .any(|posting| posting.account == "Assets:Broker:Galaxy:Cash");
    assert!(has_expected_cash_account);
}

/// 显式现金账户应优先于从持仓名推导的值。
#[test]
fn uses_explicit_securities_cash_account_when_configured() {
    let config = ProviderConfig {
        default_asset_account: Some("Assets:Broker:Galaxy:Securities".to_string()),
        securities_accounts: SecuritiesAccountsConfig {
            cash_account: Some("Assets:Invest:Broker:Galaxy:Cash".to_string()),
            ..SecuritiesAccountsConfig::default()
        },
        ..ProviderConfig::default()
    };

    let tx = build_security_trade_transaction(sample(
        trade(dec!(1000), "buy", "159915", dec!(100), Some(dec!(10))),
        &config,
    ))
    .expect("trade should build");

    let has_expected_cash_account = tx
        .postings
        .iter()
        .any(|posting| posting.account == "Assets:Invest:Broker:Galaxy:Cash");
    assert!(has_expected_cash_account);
}

/// 嵌套配置要真正影响现金过账。
#[test]
fn uses_nested_securities_cash_account_when_configured() {
    let config = ProviderConfig {
        default_asset_account: Some("Assets:Broker:Galaxy:Securities".to_string()),
        securities_accounts: SecuritiesAccountsConfig {
            cash_account: Some("Assets:Nested:Broker:Cash".to_string()),
            ..SecuritiesAccountsConfig::default()
        },
        ..ProviderConfig::default()
    };

    let tx = build_security_trade_transaction(sample(
        trade(dec!(1000), "buy", "159915", dec!(100), Some(dec!(10))),
        &config,
    ))
    .expect("trade should build");

    let has_expected_cash_account = tx
        .postings
        .iter()
        .any(|posting| posting.account == "Assets:Nested:Broker:Cash");
    assert!(has_expected_cash_account);
}

/// 回购到期多收的金额进入指定利息账户。
#[test]
fn uses_explicit_repo_interest_account_when_configured() {
    let config = ProviderConfig {
        default_asset_account: Some("Assets:Broker:Galaxy:Securities".to_string()),
        securities_accounts: SecuritiesAccountsConfig {
            cash_account: Some("Assets:Broker:Galaxy:Cash".to_string()),
            repo_interest_account: Some("Income:Broker:Galaxy:RepoInterest".to_string()),
            ..SecuritiesAccountsConfig::default()
        },
        ..ProviderConfig::default()
    };

    let tx = build_security_trade_transaction(sample(
        trade(dec!(1010), "sell", "204001", dec!(10), None),
        &config,
    ))
    .expect("repo trade should build");

    let has_expected_interest_account = tx
        .postings
        .iter()
        .any(|posting| posting.account == "Income:Broker:Galaxy:RepoInterest");
    assert!(has_expected_interest_account);
}

/// 拒绝未知业务，同时检查诊断不泄露交易内容。
#[test]
fn rejects_unknown_transaction_type_instead_of_guessing_sell() {
    // 未知非空业务类型不能再按金额符号猜成卖出：必须显式报错。
    let config = ProviderConfig {
        default_asset_account: Some("Assets:Broker:Galaxy:Securities".to_string()),
        ..ProviderConfig::default()
    };

    let error = build_security_trade_transaction(sample(
        trade(dec!(15), "未知业务", "601881", dec!(100), Some(dec!(0))),
        &config,
    ))
    .expect_err("unknown transaction type must not be guessed as a sell");

    let message = error.to_string();
    assert!(message.contains("Cannot determine buy/sell direction"));
    assert!(!message.contains("未知业务"));
    assert!(!message.contains("601881"));
}
