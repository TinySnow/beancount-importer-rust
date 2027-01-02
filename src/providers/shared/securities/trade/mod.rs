//! Validate statement facts first. Account rules and presentation cannot change them.
mod accounts;
#[cfg(test)]
mod tests;

use super::{
    REPO_FACE_VALUE,
    context::SecurityRecordContext,
    logic::{TradeDirection, infer_trade_direction, is_repo_trade},
    normalize::normalize_security_commodity,
};
use crate::{
    error::{ImporterError, ImporterResult},
    model::{
        account::{amount::Amount, cost::Cost, posting::Posting, price::Price},
        data::raw_record::RawRecord,
        transaction::{FinancialEvent, Transaction},
    },
    utils::decimal::{exact_add, exact_mul, exact_sub},
};
use rust_decimal::Decimal;

fn event(row: &RawRecord, symbol: &str, currency: &str) -> ImporterResult<FinancialEvent> {
    let invalid = |message: &str| ImporterError::Conversion(message.into());
    let units = row
        .quantity
        .ok_or_else(|| invalid("Missing quantity"))?
        .abs();
    if row.is_split() {
        if units.is_zero() {
            return Err(invalid("zero quantity on split"));
        }
        let terms = *row
            .split
            .as_deref()
            .ok_or_else(|| invalid("missing split_new_quantity"))?;
        if terms.new_quantity <= Decimal::ZERO {
            return Err(invalid("split_new_quantity must be positive"));
        }
        if terms.total_cost.is_some_and(|v| v < Decimal::ZERO) {
            return Err(invalid("negative split total cost"));
        }
        if [row.amount, row.fee, row.tax]
            .into_iter()
            .flatten()
            .any(|v| !v.is_zero())
        {
            return Err(invalid("nonzero cash, fee or tax on split"));
        }
        return Ok(FinancialEvent::Split {
            old_units: units,
            terms,
            currency: currency.to_owned(),
        });
    }

    let side = infer_trade_direction(row.transaction_type.as_deref(), row.amount)
        .ok_or_else(|| invalid("Cannot determine buy/sell direction"))?;
    if units.is_zero() {
        return Err(invalid("zero quantity"));
    }
    let buy = side == TradeDirection::Buy;
    let repo = is_repo_trade(symbol, row.transaction_type.as_deref());
    let overflow = || invalid("trade arithmetic out of range or precision loss");
    let stated_fees =
        exact_add(row.fee.unwrap_or_default(), row.tax.unwrap_or_default()).ok_or_else(overflow)?;
    let price = if repo {
        Decimal::from(REPO_FACE_VALUE)
    } else if let Some(value) = row.unit_price {
        value
    } else {
        let paid = row
            .amount
            .ok_or_else(|| invalid("missing both price and amount"))?
            .abs();
        let principal = if buy {
            exact_sub(paid, stated_fees)
        } else {
            exact_add(paid, stated_fees)
        };
        let principal = principal.ok_or_else(overflow)?;
        principal
            .checked_div(units)
            .filter(|price| exact_mul(*price, units) == Some(principal))
            .ok_or_else(overflow)?
    };
    if price < Decimal::ZERO {
        return Err(invalid("negative trade price"));
    }
    let principal = exact_mul(units, price).ok_or_else(overflow)?;
    let cash = match row.amount {
        Some(value) => value.abs(),
        None if buy => exact_add(principal, stated_fees).ok_or_else(overflow)?,
        None => exact_sub(principal, stated_fees).ok_or_else(overflow)?,
    };
    if cash < Decimal::ZERO {
        return Err(invalid("fees exceed gross proceeds"));
    }
    // Only an absent statement fee permits inference from the settlement delta.
    let delta = exact_sub(cash, principal).ok_or_else(overflow)?;
    let fees = if row.fee.is_some() || row.tax.is_some() {
        stated_fees
    } else if (buy && delta > Decimal::ZERO) || (!buy && delta < Decimal::ZERO) {
        delta.abs()
    } else {
        Decimal::ZERO
    };
    Ok(FinancialEvent::Trade {
        side,
        units,
        price,
        cash,
        delta,
        fees,
        repo,
    })
}

pub(super) fn build_security_trade_transaction(
    mut ctx: SecurityRecordContext,
) -> ImporterResult<Transaction> {
    let rules = &mut ctx.rules;
    let config = ctx.config;
    let record = &mut ctx.record;
    let currency = config.cash_currency(record.currency.as_deref());
    let symbol = record
        .symbol
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ImporterError::Conversion("Missing security symbol".into()))?;
    let event = event(record, symbol, &currency)?;
    let commodity = normalize_security_commodity(symbol);
    let action = if matches!(event, FinancialEvent::Split { .. }) {
        "Split"
    } else {
        "Trade"
    };
    let narration = rules
        .narration
        .take()
        .or(record.narration.take())
        .unwrap_or_else(|| format!("{action} {symbol}"));
    let mut tx = Transaction::new(ctx.date, narration);
    let buy = matches!(
        event,
        FinancialEvent::Trade {
            side: TradeDirection::Buy,
            ..
        }
    );
    let plan = accounts::TradeAccounts { rules, config, buy };
    let holding = |n| Posting::new(plan.holdings()).with_amount(Amount::new(n, commodity.clone()));
    match event {
        FinancialEvent::Split {
            old_units, terms, ..
        } => {
            // Only inventory settlement can supply the replacement basis.
            tx.postings = vec![
                holding(-old_units).with_inferred_cost(),
                holding(terms.new_quantity),
            ];
        }
        FinancialEvent::Trade {
            units,
            price,
            cash,
            delta,
            repo,
            ..
        } => {
            let money = |account: String, n| {
                Posting::new(account).with_amount(Amount::new(n, currency.clone()))
            };
            let position = holding(if buy { units } else { -units });
            let position = if buy || repo {
                position.with_cost(Cost::new(price, &currency))
            } else {
                position
                    .with_inferred_cost()
                    .with_price(Price::new(price, &currency))
            };
            tx.postings = Vec::with_capacity(4);
            tx.postings.push(position);
            tx.postings
                .push(money(plan.cash(), if buy { -cash } else { cash }));
            if !delta.is_zero() {
                let account = plan.adjustment(repo, delta);
                tx.postings.push(money(
                    account.into_owned(),
                    if buy { delta } else { -delta },
                ));
            }
            if !buy && !repo {
                tx.postings.push(Posting::new(plan.pnl()));
            }
        }
        FinancialEvent::Cash { .. } => unreachable!("cash is routed before trades"),
    }
    tx.event = Some(event);
    ctx.enrich(tx)
}
