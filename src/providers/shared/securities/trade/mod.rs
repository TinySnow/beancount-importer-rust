//! 先根据源行确定实际发生的交易，再决定用哪些账户、怎样写分录。
//!
//! 例如买入 10 份，每份 5 元，实际支付 51 元。持仓增加 10 份，单位成本为 5 元，
//! 现金减少 51 元，另有 1 元差额。卖出时，售价和当初的买入成本必须分开记录。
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

/// 根据代码、源业务类型、数量、价格和现金构造财务事件，不查询任何展示字段。
///
/// 数量统一取绝对值，方向单独保存。普通交易允许缺金额或缺单价之一，
/// 推算出的单价必须能精确还原本金。纯分拆则只转移成本，禁止夹带现金和非零费用。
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
        // 不能把含现金补偿的业务当作纯分拆，否则下面只生成持仓行时会漏掉一笔钱。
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
    // 逆回购按面值计算本金。普通交易有源单价时保留它，现金里的差额稍后另算。
    let price = if repo {
        Decimal::from(REPO_FACE_VALUE)
    } else if let Some(value) = row.unit_price {
        value
    } else {
        let paid = row
            .amount
            .ok_or_else(|| invalid("missing both price and amount"))?
            .abs();
        // 买入实付包含费用，卖出实收已经扣费。还原费用前的本金时运算方向相反。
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
    // 缺现金列时反过来从本金推算实收或实付。负的卖出实收说明费用超过本金。
    let cash = match row.amount {
        Some(value) => value.abs(),
        None if buy => exact_add(principal, stated_fees).ok_or_else(overflow)?,
        None => exact_sub(principal, stated_fees).ok_or_else(overflow)?,
    };
    if cash < Decimal::ZERO {
        return Err(invalid("fees exceed gross proceeds"));
    }
    // 差额统一定义为“现金绝对值减本金”。只有手续费和税都没填才允许推算费用。
    // 买入多付、卖出少收可能是费用，逆回购到期多收的利息不能算成费用。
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

/// 生成一笔证券交易或待结算的分拆。持仓行在前，现金、差额和盈亏行按需追加。
/// 普通卖出的空成本等待 FIFO 补全，空金额的盈亏行则交给 Beancount 平衡。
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
    // 识别逆回购要用源代码。持仓商品名稍后才做大写、过滤和前缀处理。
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
            // 先按旧负新正写两条占位行。只有扣完旧批次才知道新单价，不能拿账单收益来填。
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
            // 买入登记取得成本，逆回购两端都用面值。普通卖出只知道本次售价，保留空成本。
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
            // 买入时现金为负，要加回差额。卖出时现金为正，差额过账取相反数。
            if !delta.is_zero() {
                let account = plan.adjustment(repo, delta);
                tx.postings.push(money(
                    account.into_owned(),
                    if buy { delta } else { -delta },
                ));
            }
            // 普通卖出留一行承接售价和历史成本之差，逆回购的利息已由差额行处理。
            if !buy && !repo {
                tx.postings.push(Posting::new(plan.pnl()));
            }
        }
        FinancialEvent::Cash { .. } => unreachable!("cash is routed before trades"),
    }
    tx.event = Some(event);
    ctx.enrich(tx)
}
