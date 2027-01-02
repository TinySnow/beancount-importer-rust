//! FIFO with an optional secondary index for explicitly priced sales.
use super::{Cost, Decimal, InventoryLot};
use std::collections::{HashMap, VecDeque};

type CostIndex = HashMap<Cost, VecDeque<usize>>;

#[derive(Debug, Default)]
pub(super) struct Lots {
    pub(super) fifo: VecDeque<InventoryLot>,
    // Absolute positions survive pops from the front. A lot has one balance,
    // shared by FIFO, dated and undated cost selections.
    first: usize,
    by_cost: Option<CostIndex>,
}

impl Lots {
    pub(super) fn buy(&mut self, quantity: Decimal, mut cost: Cost, day: chrono::NaiveDate) {
        cost.date.get_or_insert(day);
        self.push(InventoryLot {
            remaining: quantity,
            cost,
        });
    }

    fn index(map: &mut CostIndex, position: usize, cost: &Cost) {
        map.entry(cost.clone()).or_default().push_back(position);
        if cost.date.is_some() {
            let mut any_date = cost.clone();
            any_date.date = None;
            map.entry(any_date).or_default().push_back(position);
        }
    }

    pub(super) fn push(&mut self, lot: InventoryLot) {
        if let Some(map) = &mut self.by_cost {
            Self::index(map, self.first + self.fifo.len(), &lot.cost);
        }
        self.fifo.push_back(lot);
    }

    pub(super) fn consume(
        &mut self,
        mut need: Decimal,
        target: Option<&Cost>,
        mut emit: impl FnMut(Decimal, &Cost),
    ) -> Result<Decimal, &'static str> {
        let mut selected = if let Some(cost) = target {
            let map = self.by_cost.get_or_insert_with(|| {
                let mut index = HashMap::new();
                for (offset, lot) in self.fifo.iter().enumerate() {
                    Self::index(&mut index, self.first + offset, &lot.cost);
                }
                index
            });
            let Some(ids) = map.get_mut(cost) else {
                return Ok(need);
            };
            Some(ids)
        } else {
            None
        };
        while !need.is_zero() && !self.fifo.is_empty() {
            // Other selectors may already have spent these lots. Each stale
            // position is discarded at most once per index, never shifted.
            let offset = if let Some(ids) = &mut selected {
                while ids.front().is_some_and(|&id| {
                    id < self.first || self.fifo[id - self.first].remaining.is_zero()
                }) {
                    ids.pop_front();
                }
                let Some(&id) = ids.front() else { break };
                id - self.first
            } else {
                0
            };
            let lot = &mut self.fifo[offset];
            let quantity = lot.remaining.min(need);
            // Decimal can silently reduce scale even on checked subtraction.
            let debit = |balance: Decimal| {
                if balance == quantity {
                    return Ok(Decimal::ZERO);
                }
                let result = balance - quantity;
                if balance - result != quantity {
                    return Err("inventory quantity precision loss");
                }
                Ok(result)
            };
            let remaining = debit(lot.remaining)?;
            need = debit(need)?;
            emit(quantity, &lot.cost);
            lot.remaining = remaining;
            while self.fifo.front().is_some_and(|lot| lot.remaining.is_zero()) {
                self.fifo.pop_front();
                self.first += 1;
            }
        }
        if self.fifo.is_empty() {
            self.by_cost = None;
            self.first = 0;
        }
        Ok(need)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use rust_decimal_macros::dec;

    #[test]
    fn dated_undated_and_fifo_share_one_balance_across_pops_and_new_buys() {
        let mut lots = Lots::default();
        let base = Cost::new(dec!(10), "USD");
        let a = base
            .clone()
            .with_date(NaiveDate::from_ymd_opt(2025, 1, 1).unwrap());
        let b = base
            .clone()
            .with_date(NaiveDate::from_ymd_opt(2025, 1, 2).unwrap());
        let c = a.clone().with_label("other");
        let buy = |cost: &Cost| InventoryLot {
            remaining: dec!(2),
            cost: cost.clone(),
        };
        for cost in [&a, &c, &b] {
            lots.push(buy(cost));
        }
        let mut sold = vec![];
        let mut record = |n, cost: &Cost| sold.push((n, cost.clone()));
        assert_eq!(
            lots.consume(dec!(1.5), Some(&b), &mut record).unwrap(),
            dec!(0)
        );
        assert_eq!(lots.consume(dec!(2), None, &mut record).unwrap(), dec!(0));
        lots.push(buy(&a));
        assert_eq!(
            lots.consume(dec!(3), Some(&base), &mut record).unwrap(),
            dec!(0.5)
        );
        assert_eq!(lots.consume(dec!(2), None, &mut record).unwrap(), dec!(0));
        assert_eq!(
            sold,
            vec![
                (dec!(1.5), b.clone()),
                (dec!(2), a.clone()),
                (dec!(0.5), b),
                (dec!(2), a),
                (dec!(2), c)
            ]
        );
    }

    #[test]
    fn mixed_selectors_agree_with_a_linear_scan_after_every_operation() {
        let mut lots = Lots::default();
        let mut reference: Vec<InventoryLot> = Vec::new();
        let mut seed = 20270101u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 32) as u32
        };
        for _ in 0..4000 {
            let mut cost = Cost::new(Decimal::from(1 + next() % 4), "USD");
            cost.date = NaiveDate::from_ymd_opt(2026, 1, 1 + next() % 3);
            if next() % 2 == 1 {
                cost = cost.with_label("tag");
            }
            let mut amount = Decimal::new(i64::from(1 + next() % 17), 1);
            let mode = next() % 7;
            if mode < 3 {
                let lot = InventoryLot {
                    remaining: amount,
                    cost,
                };
                lots.push(lot.clone());
                reference.push(lot);
            } else {
                if mode == 3 {
                    cost.date = None;
                }
                let target = (mode < 5).then_some(&cost);
                let mut actual = Vec::new();
                let rest = lots
                    .consume(amount, target, |n, c| actual.push((n, c.clone())))
                    .unwrap();
                let mut expected = Vec::new();
                for lot in &mut reference {
                    if amount.is_zero() {
                        break;
                    }
                    if let Some(t) = target
                        && (lot.cost.number != t.number
                            || lot.cost.label != t.label
                            || (t.date.is_some() && t.date != lot.cost.date))
                    {
                        continue;
                    }
                    let n = amount.min(lot.remaining);
                    lot.remaining -= n;
                    amount -= n;
                    expected.push((n, lot.cost.clone()));
                }
                reference.retain(|lot| !lot.remaining.is_zero());
                assert_eq!((actual, rest), (expected, amount));
            }
            assert!(
                lots.fifo
                    .iter()
                    .filter(|lot| !lot.remaining.is_zero())
                    .map(|lot| (&lot.cost, lot.remaining))
                    .eq(reference.iter().map(|lot| (&lot.cost, lot.remaining)))
            );
        }
    }
}
