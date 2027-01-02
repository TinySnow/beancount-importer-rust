//! 在各类交易上补齐用于阅读和检索的字段。借贷账户与金额在进入这里之前就已经确定。
//!
//! 同一源行里两个字段若归一化到同一名称，必须同值。规则间允许有意覆盖展示内容。
//! 成交事实仍从源记录或结算结果取得，不能把展示字符串当成交易费用。
use crate::{
    error::ImporterResult,
    model::{
        account::{amount::Amount, posting::Posting},
        config::meta_value::MetaValue,
        data::raw_record::RawRecord,
        rule::match_result::MatchResult,
        transaction::{FinancialEvent, Transaction},
    },
    utils::metadata::{insert_unique, normalize_metadata_key},
};
use rust_decimal::Decimal;

/// 合并交易对方、标签、链接和元数据，最后写入真实来源。
///
/// 交易对方依次取规则、源列、平台兜底值。标签和链接按顺序追加。
/// 标准参考号先占用 `orderId`，便于检查扩展列里的同名值是否一致。
pub(crate) fn enrich(
    mut tx: Transaction,
    provider: &dyn crate::interface::provider::Provider,
    rules: &MatchResult,
    row: RawRecord,
    default_payee: Option<&str>,
) -> ImporterResult<Transaction> {
    let source = provider.display_name();
    let provider = provider.name();
    tx.payee = rules
        .payee
        .clone()
        .or(row.payee)
        .or_else(|| default_payee.map(str::to_owned));
    tx.flag = rules.flag.unwrap_or(tx.flag);
    tx.tags.extend_from_slice(&rules.tags);
    tx.links.extend_from_slice(&rules.links);
    tx.metadata
        .reserve(row.extra.len() + 1 + usize::from(row.reference.is_some()));
    if let Some(id) = row.reference {
        tx.metadata.insert("orderId".into(), MetaValue::String(id));
    }
    for (key, value) in row.extra {
        insert_unique(
            &mut tx.metadata,
            normalize_metadata_key(provider, &key),
            MetaValue::String(value),
        )?;
    }
    // 银河可能同时有全称和简称。优先展示显式映射的简称，缺少时才补全称。
    if let Some(name) = row.security_name {
        tx.metadata
            .entry("securityName".into())
            .or_insert(MetaValue::String(name));
    }
    // 每条规则内部已独立检查过别名。这里应用按命中顺序合并好的展示覆盖值。
    for (key, value) in &rules.metadata {
        tx.metadata
            .insert(key.clone(), MetaValue::String(value.clone()));
    }
    // 先清掉受保护的字段再按事实补回。即使没填费用、卖出暂时算不出收益，
    // 也不能留下规则写入的假值。来源在最后一步直接覆盖。
    tx.metadata.retain(|key, _| {
        !matches!(
            key.as_str(),
            "grossPnl" | "netPnl" | "feeTotal" | "symbol" | "fee" | "tax"
        )
    });

    if let Some(symbol) = row.symbol.filter(|s| !s.trim().is_empty()) {
        tx.metadata
            .insert("symbol".into(), MetaValue::String(symbol));
    }
    for (key, value) in [("fee", row.fee), ("tax", row.tax)] {
        if let Some(number) = value {
            tx.metadata.insert(key.into(), MetaValue::Number(number));
        }
    }
    Ok(tx.with_meta("source", MetaValue::String(source.trim().into())))
}

/// 创建同币种的两条现金过账。调用者先排好借贷账户，这里用绝对值固定借正、贷负。
/// 现金事件保留传入金额的原符号，便于区分正常入账与冲回。
pub(crate) fn cash_transaction(
    date: chrono::NaiveDate,
    narration: String,
    debit: &str,
    credit: &str,
    amount: Decimal,
    currency: String,
) -> Transaction {
    let mut tx = Transaction::new(date, narration);
    tx.event = Some(FinancialEvent::Cash { amount });
    tx.postings = vec![
        Posting::new(debit).with_amount(Amount::new(amount.abs(), currency.clone())),
        Posting::new(credit).with_amount(Amount::new(-amount.abs(), currency)),
    ];
    tx
}
