//! Replay each position once. A split must carry the full cost of the removed lots.
use super::{InventoryLot, InventoryState, lot_matcher::consume_lots};
use crate::{
    error::{ImporterError, ImporterResult},
    model::{account::cost::Cost, transaction::Transaction},
};
use rust_decimal::Decimal;

pub(crate) fn resolve_inferred_cost_postings_with_inventory(
    transactions: &mut [Transaction],
    inventory: &mut InventoryState,
) -> ImporterResult<()> {
    for tx in transactions {
        let mut rewritten = Vec::with_capacity(tx.postings.len());
        for mut posting in tx.postings.drain(..) {
            let Some(amount) = posting.amount.as_ref() else {
                rewritten.push(posting);
                continue;
            };
            let quantity = amount.number;
            if quantity.is_zero()
                || (posting.cost.is_none() && !posting.inferred_cost && quantity.is_sign_negative())
            {
                rewritten.push(posting);
                continue;
            }
            let problem = |reason: &str| {
                ImporterError::Conversion(format!(
                    "stage=inventory date={} commodity={} {reason}",
                    tx.date, amount.currency
                ))
            };
            if quantity.is_sign_positive() {
                // The only unpriced increase in a split follows a reduction of the same commodity.
                if posting.cost.is_none() {
                    let mut removed = Decimal::ZERO;
                    let mut currency = None;
                    for old in &rewritten {
                        let Some(units) = &old.amount else { continue };
                        if old.account != posting.account
                            || units.currency != amount.currency
                            || units.number >= Decimal::ZERO
                        {
                            continue;
                        }
                        let cost = old.cost.as_ref().ok_or_else(|| {
                            problem("incomplete split basis, check inventory_seed_files")
                        })?;
                        if currency.is_some_and(|c| c != cost.currency) {
                            return Err(problem("multiple split cost currencies"));
                        }
                        currency = Some(cost.currency.as_str());
                        removed = units
                            .number
                            .abs()
                            .checked_mul(cost.number)
                            .and_then(|v| removed.checked_add(v))
                            .ok_or_else(|| problem("split cost overflow"))?;
                    }
                    if let Some(currency) = currency {
                        let unit = removed
                            .checked_div(quantity)
                            .ok_or_else(|| problem("split price overflow"))?;
                        posting.cost = Some(Cost::new(unit.round_dp(4), currency));
                    }
                }
                if let Some(mut cost) = posting.cost.clone() {
                    cost.date.get_or_insert(tx.date);
                    inventory
                        .lots
                        .entry((posting.account.clone(), amount.currency.clone()))
                        .or_default()
                        .push_back(InventoryLot {
                            remaining: quantity,
                            cost,
                        });
                }
                rewritten.push(posting);
                continue;
            }
            let key = (posting.account.clone(), amount.currency.clone());
            let lots = inventory.lots.entry(key).or_default();
            let target = if posting.inferred_cost {
                None
            } else {
                posting.cost.as_ref()
            };
            let (matched, rest) = consume_lots(lots, quantity.abs(), target);
            if !rest.is_zero() {
                log::warn!(
                    "stage=inventory date={} commodity={} unmatched={rest} check inventory_seed_files",
                    tx.date,
                    amount.currency
                );
            }
            for lot in matched {
                let mut split = posting.clone();
                split.amount.as_mut().expect("sale has amount").number = -lot.quantity;
                split.cost = Some(lot.cost);
                split.inferred_cost = false;
                rewritten.push(split);
            }
            if !rest.is_zero() {
                posting.amount.as_mut().expect("sale has amount").number = -rest;
                rewritten.push(posting);
            }
        }
        tx.postings = rewritten;
    }
    Ok(())
}
