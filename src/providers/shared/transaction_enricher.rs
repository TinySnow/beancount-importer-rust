//! Shared presentation boundary. Financial events are complete before rules add display fields.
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
    // The standard field may be a full name and the explicit display
    // column a short name (Yinhe). Use the full name only as a fallback.
    if let Some(name) = row.security_name {
        tx.metadata
            .entry("securityName".into())
            .or_insert(MetaValue::String(name));
    }
    // Each action was checked separately before merging in precedence order.
    for (key, value) in &rules.metadata {
        tx.metadata
            .insert(key.clone(), MetaValue::String(value.clone()));
    }
    // A missing fee or an unresolved gain must also stay missing.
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
