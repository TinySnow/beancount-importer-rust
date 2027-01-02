//! 将持仓匹配结果写回分录。普通卖出按实际买入批次拆行，份额分拆还要把成本转入新批次。
//!
//! 分拆的两行在转换时只是占位。这里先取出旧份额，再核算总成本，最后按分拆日登记新份额。
//! 只有明确的分拆事件才能走这条路径，不能从一正一负两行或展示字段猜出业务类型。
use super::InventoryState;
use crate::utils::decimal::{exact_add, exact_mul};
use crate::{
    error::{ImporterError, ImporterResult},
    model::{
        account::{cost::Cost, posting::Posting},
        transaction::{FinancialEvent, SplitTerms, Transaction},
    },
};
use rust_decimal::Decimal;

/// 把总成本分到新份额上，返回按入库顺序排列的“数量、单价”对。
///
/// 以 1 元分成 3 份为例。若只演示到分，三份都写 0.33 会少 0.01。
/// 可以给两份定价 0.33，另一份定价 0.34。实际计算会尽量用满十进制数的精度，
/// 只在除不尽时生成第二批。较低单价先入库，部分卖出及跨期回放必须沿用此顺序。
fn allocation(total: Decimal, units: Decimal) -> Option<Vec<(Decimal, Decimal)>> {
    if total < Decimal::ZERO || units <= Decimal::ZERO {
        return None;
    }
    let total = total.normalize();
    let units = units.normalize();
    // 先去掉无意义的尾零，再以最小数量单位计数。例如 1.50 份得到 15 个 0.1 份，
    // 下方的余数决定其中多少个最小单位分到较高单价。
    let count = units.mantissa();
    let mut basis = total.mantissa();
    let mut scale = total.scale();
    // 放大成本的整数系数，同时增加小数位数，数值不变。两项上限分别防止位数过多和系数溢出。
    while scale < Decimal::MAX_SCALE && basis <= Decimal::MAX.mantissa() / 10 {
        basis *= 10;
        scale += 1;
    }
    // 数量的小数位要从总成本的小数位中扣除，剩下的才是单价的小数位。
    // 大额成本有时无法继续放大，仍可尝试直接相除，但必须精确乘回原成本。
    let Some(price_scale) = scale.checked_sub(units.scale()) else {
        let price = total.checked_div(units)?.normalize();
        return (exact_mul(units, price)? == total).then(|| vec![(units, price)]);
    };
    // 设整数商为 p、余数为 r。给 r 个单位多分 1，合计就是 count × p + r。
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

/// 按每条实际扣减的数量乘原单位成本，合并为新份额的成本。
///
/// 必须全部有成本且币种相同。账单另列的总成本只用于交叉核对，连显式零也要核对。
/// 任一乘积或累加丢失有效数字都终止，避免把误差留给下一次卖出。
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
        let basis =
            exact_mul(units, cost.number).ok_or("split basis overflow or precision loss")?;
        total = exact_add(total, basis).ok_or("split cost overflow or precision loss")?;
    }
    if terms.total_cost.is_some_and(|declared| declared != total) {
        return Err("split cost mismatch with removed inventory");
    }
    allocation(total, terms.new_quantity).ok_or("unrepresentable split unit cost")
}

/// 扣库存前核对两条占位过账。旧份额必须先出，新份额后入，账户和商品均不能改变。
fn valid_split_legs(postings: &[Posting], old: Decimal, new: Decimal) -> bool {
    let [out, incoming] = postings else {
        return false;
    };
    let (Some(a), Some(b)) = (&out.amount, &incoming.amount) else {
        return false;
    };
    old > Decimal::ZERO
        && new > Decimal::ZERO
        && out.inferred_cost
        && out.cost.is_none()
        && incoming.cost.is_none()
        && !incoming.inferred_cost
        && out.account == incoming.account
        && a.currency == b.currency
        && a.number == -old
        && b.number == new
}

/// 按已排好的成交顺序修改库存并替换交易中的持仓行。调用者不能在出错后复用这份库存。
///
/// 普通卖出允许部分匹配，剩余数量保留原成本标记。分拆必须找齐旧成本，
/// 否则分给新份额的单价会偏低，之后每次卖出都可能高估收益。
pub(crate) fn resolve_inferred_cost_postings_with_inventory(
    transactions: &mut [Transaction],
    inventory: &mut InventoryState,
) -> ImporterResult<()> {
    for tx in transactions {
        if let Some(FinancialEvent::Split {
            old_units, terms, ..
        }) = &tx.event
            && !valid_split_legs(&tx.postings, *old_units, terms.new_quantity)
        {
            return Err(ImporterError::Conversion(
                "inconsistent split postings".into(),
            ));
        }
        let mut rewritten = Vec::with_capacity(tx.postings.len());
        for mut posting in tx.postings.drain(..) {
            let Some(amount) = posting.amount.as_ref() else {
                rewritten.push(posting);
                continue;
            };
            let quantity = amount.number;
            let replacement =
                matches!(tx.event, Some(FinancialEvent::Split { .. })) && quantity > Decimal::ZERO;
            // 无成本的现金和手续费原样保留。分拆新增的份额还没有单价，是这里唯一需要处理的例外。
            if quantity.is_zero()
                || (!replacement && posting.cost.is_none() && !posting.inferred_cost)
            {
                rewritten.push(posting);
                continue;
            }
            let problem = |reason: &str| ImporterError::Conversion(reason.into());
            let lots = inventory
                .lots
                .entry((posting.account.clone(), amount.currency.clone()))
                .or_default();
            if quantity > Decimal::ZERO {
                if let Some(FinancialEvent::Split {
                    terms, currency, ..
                }) = &tx.event
                {
                    // 已验证旧份额排在最前面，因此 rewritten 此刻只含刚刚移除的旧批次。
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
            // 空花括号表示按顺序取，明确指定的成本则限制可选批次。
            let target = if posting.inferred_cost {
                None
            } else {
                posting.cost.as_ref()
            };
            let rest = lots
                .consume(quantity.abs(), target, |units, cost| {
                    // 复制价格等附加信息，只替换实际匹配的负数量和成本，避免多批卖出重复整笔数量。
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
                // 未匹配数量只留在分录里。计数器按原过账加一，以免日志透露持仓规模。
                inventory.unmatched += 1;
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

    /// 逐批乘回单价并合计，同时核对总成本和总数量守恒。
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

    /// 分拆不能借机换账户、换商品或改写新旧份额。
    #[test]
    fn split_cannot_move_cost_between_positions_or_change_either_quantity() {
        use crate::model::account::amount::Amount;
        let leg = |n| Posting::new("Assets:Test").with_amount(Amount::new(n, "XYZ"));
        let mut legs = [leg(-Decimal::ONE).with_inferred_cost(), leg(Decimal::TWO)];
        assert!(valid_split_legs(&legs, Decimal::ONE, Decimal::TWO));
        assert!(!valid_split_legs(&legs, Decimal::TWO, Decimal::TWO));
        assert!(!valid_split_legs(&legs, Decimal::ONE, Decimal::ONE));
        legs[1].account = "Assets:Other".into();
        assert!(!valid_split_legs(&legs, Decimal::ONE, Decimal::TWO));
    }

    /// 非法或无法精确表示的分配必须失败。
    #[test]
    fn allocation_rejects_invalid_or_inexact_terms() {
        for units in [Decimal::ZERO, -Decimal::ONE, Decimal::new(1, 28)] {
            assert!(allocation(Decimal::MAX, units).is_none());
        }
        assert!(allocation(-Decimal::ONE, Decimal::ONE).is_none());
        assert!(allocation(Decimal::MAX, Decimal::new(16, 1)).is_none());
    }

    /// 总成本很小且份额含小数时也不能丢失尾数。
    #[test]
    fn allocation_handles_small_total_and_fractional_units_without_loss() {
        for (total, units) in [
            ("0.0000000000000000000000000001", "3"),
            ("1", "0.0000000000000000000000000003"),
            ("1.1", "0.0000000000000000000000000003"),
            ("79228162514264337593543950335", "1.5"),
        ] {
            let total = Decimal::from_str_exact(total).unwrap();
            let units = Decimal::from_str_exact(units).unwrap();
            let lots = allocation(total, units).expect("exact allocation");
            assert_eq!(
                lots.iter().map(|(quantity, _)| quantity).sum::<Decimal>(),
                units
            );
            assert_eq!(
                lots.iter()
                    .map(|(quantity, price)| quantity.checked_mul(*price).unwrap())
                    .sum::<Decimal>(),
                total
            );
        }
    }
}
