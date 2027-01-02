//! Shared presentation boundary. Financial events are complete before rules add display fields.
use crate::{
    error::{ImporterError, ImporterResult},
    model::{
        account::{amount::Amount, posting::Posting},
        config::meta_value::MetaValue,
        data::raw_record::RawRecord,
        rule::match_result::MatchResult,
        transaction::{FinancialEvent, Transaction},
    },
    utils::metadata::normalize_metadata_key,
};
use rust_decimal::Decimal;
use std::collections::HashMap;

/// Aliases within one layer must agree. Never depend on HashMap iteration order.
fn insert_unique<T: PartialEq>(
    map: &mut HashMap<String, T>,
    key: String,
    value: T,
) -> ImporterResult<()> {
    use std::collections::hash_map::Entry;
    match map.entry(key) {
        Entry::Occupied(old) if old.get() != &value => Err(ImporterError::Conversion(format!(
            "conflicting metadata aliases for {}",
            old.key()
        ))),
        slot => {
            slot.or_insert(value);
            Ok(())
        }
    }
}

pub(crate) fn rule_metadata(
    provider: &str,
    metadata: &HashMap<String, String>,
) -> ImporterResult<HashMap<String, String>> {
    let mut normalized = HashMap::with_capacity(metadata.len());
    for (key, value) in metadata {
        insert_unique(
            &mut normalized,
            normalize_metadata_key(provider, key),
            value.clone(),
        )?;
    }
    Ok(normalized)
}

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
    if let Some(name) = row.security_name {
        tx.metadata
            .entry("securityName".into())
            .or_insert(MetaValue::String(name));
    }
    if !rules.metadata.is_empty() {
        for (key, value) in rule_metadata(provider, &rules.metadata)? {
            tx.metadata.insert(key, MetaValue::String(value));
        }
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
