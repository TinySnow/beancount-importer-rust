//! 同一组持仓只有一份余额，普通卖出和指定成本的卖出都扣它。
//!
//! 普通卖出直接从队首取。历史账本还可能指定单价、币种、日期和标签，
//! 此时另建按成本查找的队列，只存位置。这样能跳过不匹配的批次，也不会重复计入数量。
use super::{Cost, Decimal, InventoryLot};
use std::collections::{HashMap, VecDeque};

/// 同一成本可以有多次买入，候选位置也要按先后顺序排列。
type CostIndex = HashMap<Cost, VecDeque<usize>>;

/// 一个账户中一种商品的全部批次。中间被用完的批次暂时占位，轮到队首时才释放。
#[derive(Debug, Default)]
pub(super) struct Lots {
    pub(super) fifo: VecDeque<InventoryLot>,
    /// 队首的绝对编号。例如弹出两批后，编号 5 对应当前下标 3，索引里的 5 无需改动。
    first: usize,
    /// 只有首次按指定成本卖出时才创建。只做普通 FIFO 的账本不支付这份内存开销。
    by_cost: Option<CostIndex>,
}

impl Lots {
    /// 登记一批买入。没有写成本日期时用交易日，显式提供的日期原样保留。
    pub(super) fn buy(&mut self, quantity: Decimal, mut cost: Cost, day: chrono::NaiveDate) {
        cost.date.get_or_insert(day);
        self.push(InventoryLot {
            remaining: quantity,
            cost,
        });
    }

    /// 同时登记带日期和不限日期的查找方式。忽略日期仍要求单价、币种和标签匹配。
    fn index(map: &mut CostIndex, position: usize, cost: &Cost) {
        map.entry(cost.clone()).or_default().push_back(position);
        if cost.date.is_some() {
            let mut any_date = cost.clone();
            any_date.date = None;
            map.entry(any_date).or_default().push_back(position);
        }
    }

    /// 追加前用旧长度计算新批次的绝对位置，已启用的成本索引必须同步更新。
    pub(super) fn push(&mut self, lot: InventoryLot) {
        if let Some(map) = &mut self.by_cost {
            Self::index(map, self.first + self.fifo.len(), &lot.cost);
        }
        self.fifo.push_back(lot);
    }

    /// 尝试扣除正数 `need` 份，每匹配一批就把本批数量和单位成本交给 `emit`。
    ///
    /// 返回值是还缺的份额，零表示全部找到。指定成本找不到时不能改扣其他批次。
    /// 精度错误可能发生在前几批已扣除之后，调用方应放弃整个任务的库存。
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
            // 其他查找方式可能先用完了某批。先排除已经弹出的编号，才能安全地换算下标。
            // 每条索引队列只需清除同一个失效位置一次。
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
            // 很大的余额减去极小数量后可能看起来没变。反算实际扣减量，避免凭空多出份额。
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
            // 先确认库存和需求两边都能精确扣减，再通知调用方生成这一笔过账。
            let remaining = debit(lot.remaining)?;
            need = debit(need)?;
            emit(quantity, &lot.cost);
            lot.remaining = remaining;
            while self.fifo.front().is_some_and(|lot| lot.remaining.is_zero()) {
                self.fifo.pop_front();
                self.first += 1;
            }
        }
        // 没有在途批次后才可从零重新编号，同时丢弃还指向旧编号的索引。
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

    /// 混用日期限定、任意日期和普通 FIFO，检查弹出和追加后仍只有一份余额。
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

    /// 用可重现的操作序列逐步对照线性扫描，捕捉中途余额偏差。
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
