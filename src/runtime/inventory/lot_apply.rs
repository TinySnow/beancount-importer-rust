//! Only a split event can turn a removal into replacement inventory.
use super::InventoryState;
use crate::{
    error::{ImporterError, ImporterResult},
    model::{
        account::{cost::Cost, posting::Posting},
        transaction::{FinancialEvent, SplitTerms, Transaction},
    },
};
use rust_decimal::Decimal;

/// Divide in integral quantity ticks. When the price recurs, distribute the
/// remainder over a second lot one price tick higher. Both products are exact
/// even after writing and reloading the ledger. No rounding account is needed.
fn allocation(total: Decimal, units: Decimal) -> Option<Vec<(Decimal, Decimal)>> {
    let total = total.normalize();
    let units = units.normalize();
    let count = units.mantissa();
    let mut basis = total.mantissa();
    let mut scale = total.scale();
    while scale < Decimal::MAX_SCALE && basis <= Decimal::MAX.mantissa() / 10 {
        basis *= 10;
        scale += 1;
    }
    let price_scale = scale.checked_sub(units.scale())?;
    let (price, remainder) = (basis / count, basis % count);
    let mut result = Vec::with_capacity(2);
    for (ticks, cost) in [(count - remainder, price), (remainder, price + 1)] {
        if ticks > 0 {
            result.push((
                Decimal::try_from_i128_with_scale(ticks, units.scale()).ok()?,
                Decimal::try_from_i128_with_scale(cost, price_scale)
                    .ok()?
                    .normalize(),
            ));
        }
    }
    Some(result)
}

fn replacement_lots(
    removed: &[Posting],
    terms: SplitTerms,
    currency: &str,
) -> Result<Vec<(Decimal, Decimal)>, &'static str> {
    let mut total = Decimal::ZERO;
    for posting in removed {
        let cost = posting
            .cost
            .as_ref()
            .ok_or("incomplete split basis, check inventory_seed_files")?;
        if cost.currency != currency {
            return Err("inconsistent split cost currency");
        }
        let units = posting
            .amount
            .as_ref()
            .ok_or("missing split units")?
            .number
            .abs()
            .normalize();
        let price = cost.number.normalize();
        let basis = units
            .checked_mul(price)
            .filter(|v| v.scale() == units.scale() + price.scale() || price.is_zero())
            .ok_or("split basis overflow or precision loss")?;
        total = total
            .checked_add(basis)
            .filter(|v| *v - basis == total && *v - total == basis)
            .ok_or("split cost overflow or precision loss")?;
    }
    if terms.total_cost.is_some_and(|declared| declared != total) {
        return Err("split cost mismatch with removed inventory");
    }
    allocation(total, terms.new_quantity).ok_or("unrepresentable split unit cost")
}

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
            let replacement =
                matches!(tx.event, Some(FinancialEvent::Split { .. })) && quantity > Decimal::ZERO;
            if quantity.is_zero()
                || (!replacement && posting.cost.is_none() && !posting.inferred_cost)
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
            let lots = inventory
                .lots
                .entry((posting.account.clone(), amount.currency.clone()))
                .or_default();
            if quantity > Decimal::ZERO {
                if let Some(FinancialEvent::Split {
                    terms, currency, ..
                }) = &tx.event
                {
                    for (units, price) in
                        replacement_lots(&rewritten, *terms, currency).map_err(problem)?
                    {
                        let mut new = posting.clone();
                        new.amount.as_mut().expect("split increase").number = units;
                        let cost = Cost::new(price, currency);
                        lots.buy(units, cost.clone(), tx.date);
                        rewritten.push(new.with_cost(cost));
                    }
                } else {
                    if let Some(cost) = posting.cost.clone() {
                        lots.buy(quantity, cost, tx.date);
                    }
                    rewritten.push(posting);
                }
                continue;
            }
            let target = if posting.inferred_cost {
                None
            } else {
                posting.cost.as_ref()
            };
            let rest = lots
                .consume(quantity.abs(), target, |units, cost| {
                    let mut split = posting.clone();
                    split.amount.as_mut().expect("sale has amount").number = -units;
                    split.cost = Some(cost.clone());
                    split.inferred_cost = false;
                    rewritten.push(split);
                })
                .map_err(problem)?;
            if !rest.is_zero() {
                if matches!(tx.event, Some(FinancialEvent::Split { .. })) {
                    return Err(problem(
                        "incomplete split basis, check inventory_seed_files",
                    ));
                }
                inventory
                    .unmatched
                    .push((tx.date, amount.currency.clone(), rest));
                posting.amount.as_mut().expect("sale has amount").number = -rest;
                rewritten.push(posting);
            }
        }
        tx.postings = rewritten;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractional_and_recurring_allocations_conserve_total_and_quantity() {
        for cents in [0, 1, 7, 100, 1001, 23456789] {
            let total = Decimal::new(cents, 2);
            for n in 1..=101 {
                for scale in [0, 1, 4, 8] {
                    let units = Decimal::new(n, scale);
                    let lots = allocation(total, units).unwrap();
                    assert_eq!(lots.iter().map(|(q, _)| q).sum::<Decimal>(), units);
                    assert_eq!(lots.iter().map(|(q, c)| q * c).sum::<Decimal>(), total);
                    assert!(
                        lots.iter()
                            .all(|(q, c)| *q > Decimal::ZERO && *c >= Decimal::ZERO)
                    );
                }
            }
        }
    }
}
