//! 银河证券 Provider 单元测试。
//!
//! 重点覆盖银河特化逻辑：
//! - “利息归本 + 空证券代码”的特判识别；
//! - 逆回购清算交易类型的归一化；
//! - 利息归本交易的借贷方向与账户落点。

use chrono::NaiveDate;
use rust_decimal::Decimal;

use crate::model::{
    config::{
        global::GlobalConfig,
        provider::{ProviderConfig, SecuritiesAccountsConfig},
    },
    data::raw_record::RawRecord,
    rule::{Rule, rule_engine::RuleEngine},
};

use super::YinheProvider;
use super::{
    build_yinhe_interest_rollover_transaction, is_interest_rollover_without_symbol,
    normalize_yinhe_record,
};
use crate::interface::provider::Provider;

/// 无代码的利息归本应单独走现金路径。
#[test]
fn recognizes_interest_rollover_without_symbol() {
    // 空白 symbol 视为“无证券代码”，应走利息归本特判路径。
    let mut record = RawRecord::new();
    record.transaction_type = Some("利息归本".to_string());
    record.symbol = Some("   ".to_string());

    assert!(is_interest_rollover_without_symbol(&record));
}

/// 带证券代码时不能误走无代码分支。
#[test]
fn keeps_interest_rollover_when_symbol_present() {
    // 有证券代码时仍按证券交易处理，不应触发特判分支。
    let mut record = RawRecord::new();
    record.transaction_type = Some("利息归本".to_string());
    record.symbol = Some("131810".to_string());

    assert!(!is_interest_rollover_without_symbol(&record));
}

/// 普通清算用语要转换成共享分支能识别的购回。
#[test]
fn normalizes_repo_settlement_transaction_type() {
    // 银河“清算”语义统一映射为共享层可识别的“融券购回”。
    let mut record = RawRecord::new();
    record.transaction_type = Some("债券质押回购融券清算".to_string());

    let normalized = normalize_yinhe_record(record);
    assert_eq!(normalized.transaction_type.as_deref(), Some("融券购回"));
}

/// 到期清算也要走购回，避免再次增加持仓。
#[test]
fn normalizes_repo_mature_settlement_transaction_type() {
    // 银河“到期清算”语义同样映射到统一交易类型。
    let mut record = RawRecord::new();
    record.transaction_type = Some("债券质押回购融券到期清算".to_string());

    let normalized = normalize_yinhe_record(record);
    assert_eq!(normalized.transaction_type.as_deref(), Some("融券购回"));
}

/// 利息入账应进入指定收益账户。
#[test]
fn builds_interest_rollover_transaction_into_interest_account() {
    // 正金额利息归本：借现金、贷利息收入。
    let mut record = RawRecord::new();
    record.date = NaiveDate::from_ymd_opt(2026, 2, 1);
    record.amount = Some(Decimal::new(1234, 2));
    record.currency = Some("CNY".to_string());
    record.transaction_type = Some("利息归本".to_string());
    record.reference = Some("order-1".to_string());
    record.payee = Some("银河证券".to_string());
    record
        .extra
        .insert("txType".to_string(), "利息归本".to_string());

    let config = ProviderConfig {
        securities_accounts: SecuritiesAccountsConfig {
            cash_account: Some("Assets:Broker:Galaxy:Cash".to_string()),
            repo_interest_account: Some("Income:Broker:Galaxy:RepoInterest".to_string()),
            ..SecuritiesAccountsConfig::default()
        },
        ..ProviderConfig::default()
    };

    let provider_rules: &'static [Rule] = Box::leak(Vec::<Rule>::new().into_boxed_slice());
    let global: &'static GlobalConfig = Box::leak(Box::new(GlobalConfig::default()));
    let rule_engine = RuleEngine::new(provider_rules, global);

    let tx = build_yinhe_interest_rollover_transaction(
        &super::YinheProvider,
        record,
        &rule_engine,
        &config,
    )
    .expect("interest rollover should build")
    .expect("interest rollover should not be ignored");

    assert_eq!(tx.postings.len(), 2);
    assert_eq!(tx.postings[0].account, "Assets:Broker:Galaxy:Cash");
    assert_eq!(tx.postings[1].account, "Income:Broker:Galaxy:RepoInterest");
    assert_eq!(
        tx.postings[0].amount.as_ref().map(|value| value.number),
        Some(Decimal::new(1234, 2))
    );
    assert_eq!(
        tx.postings[1].amount.as_ref().map(|value| value.number),
        Some(Decimal::new(-1234, 2))
    );
}

/// 分红记录上的数量代表持有股数，不能产生卖出过账。
#[test]
fn dividend_is_cash_income_not_a_zero_price_sale() {
    // 回归：银河「红利入账」带 601881 证券代码、100 股（享有分红的股数）、
    // 单价 0、发生金额 +15。曾因“有证券代码即交易”+“正金额即卖出”被
    // 当作 0 元卖出，冲掉 100 股并算出 grossPnl = -1190。
    let mut record = RawRecord::new();
    record.date = NaiveDate::from_ymd_opt(2026, 11, 13);
    record.amount = Some(Decimal::new(15, 0));
    record.currency = Some("CNY".to_string());
    record.transaction_type = Some("红利入账".to_string());
    record.symbol = Some("601881".to_string());
    record.security_name = Some("中国银河".to_string());
    record.quantity = Some(Decimal::new(100, 0));
    record.unit_price = Some(Decimal::ZERO);
    record.payee = Some("中国银河".to_string());
    record.narration = Some("红利入账".to_string());
    record
        .extra
        .insert("txType".to_string(), "红利入账".to_string());

    let config = ProviderConfig {
        default_asset_account: Some("Assets:Broker:Galaxy:Securities".to_string()),
        securities_accounts: SecuritiesAccountsConfig {
            cash_account: Some("Assets:Broker:Galaxy:Cash".to_string()),
            pnl_account: Some("Income:Broker:Galaxy:PnL".to_string()),
            ..SecuritiesAccountsConfig::default()
        },
        ..ProviderConfig::default()
    };

    let provider_rules: &'static [Rule] = Box::leak(Vec::<Rule>::new().into_boxed_slice());
    let global: &'static GlobalConfig = Box::leak(Box::new(GlobalConfig::default()));
    let rule_engine = RuleEngine::new(provider_rules, global);

    let tx = YinheProvider
        .transform(record, &rule_engine, &config)
        .expect("dividend should transform")
        .expect("dividend should not be ignored");

    assert_eq!(tx.postings.len(), 2);
    assert!(
        tx.postings
            .iter()
            .all(|posting| !posting.account.contains("Securities")),
        "dividend must not touch the securities holdings account"
    );
    assert_eq!(tx.postings[0].account, "Assets:Broker:Galaxy:Cash");
    assert_eq!(tx.postings[1].account, "Income:Broker:Galaxy:PnL");
    assert_eq!(
        tx.postings[0].amount.as_ref().map(|value| value.number),
        Some(Decimal::new(15, 0))
    );
    assert_eq!(
        tx.postings[1].amount.as_ref().map(|value| value.number),
        Some(Decimal::new(-15, 0))
    );

    use crate::model::config::meta_value::MetaValue;
    assert_eq!(
        tx.metadata.get("grossPnl"),
        Some(&MetaValue::Number(Decimal::ZERO))
    );
    assert_eq!(
        tx.metadata.get("netPnl"),
        Some(&MetaValue::Number(Decimal::ZERO))
    );
}
