//! 证券交易分录构建主流程。
//!
//! 该模块负责把证券交易上下文转换为最终 `Transaction`，并根据交易语义
//! 选择现货或逆回购构建路径。

mod accounts;
use super::{
    REPO_FACE_VALUE,
    posting::{append_buy_fee_or_rounding, append_fee_delta, append_repo_interest_or_loss},
};
use rust_decimal::Decimal;

use crate::{
    error::{ImporterError, ImporterResult},
    model::{
        account::{amount::Amount, cost::Cost, posting::Posting, price::Price},
        config::{meta_value::MetaValue, provider::ProviderConfig},
        rule::match_result::MatchResult,
        transaction::Transaction,
    },
    providers::shared::{append_extra_metadata, append_order_id, apply_match_result},
};

use self::accounts::build_trade_account_plan;
use super::{
    SecurityTransformOptions,
    context::SecurityRecordContext,
    logic::{TradeDirection, infer_trade_direction, is_repo_trade, is_split_trade},
    normalize::normalize_security_commodity,
};

/// 构建证券交易分录。
///
/// 输入使用 `SecurityRecordContext` 承载，避免长参数链路。
/// 函数会在必要字段缺失时返回 `ImporterError::Conversion`。
pub(super) fn build_security_trade_transaction(
    provider_name: &str,
    display_name: &str,
    options: SecurityTransformOptions,
    match_result: &MatchResult,
    config: &ProviderConfig,
    context: SecurityRecordContext,
) -> ImporterResult<Transaction> {
    // ETF 份额分拆：同时移除旧份额和添加新份额，无现金无 PnL
    if is_split_trade(context.transaction_type.as_deref()) {
        return build_split_transaction(
            provider_name,
            display_name,
            options,
            match_result,
            config,
            context,
        );
    }

    let SecurityRecordContext {
        date,
        amount,
        cash_currency,
        payee,
        narration,
        transaction_type,
        reference,
        symbol,
        security_name,
        quantity,
        unit_price,
        fee,
        tax,
        extra,
    } = context;

    let symbol = symbol
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| ImporterError::Conversion("Missing security symbol".to_string()))?;

    let quantity =
        quantity.ok_or_else(|| ImporterError::Conversion("Missing quantity".to_string()))?;

    let commodity_symbol = normalize_security_commodity(
        &symbol,
        transaction_type.as_deref(),
        security_name.as_deref(),
    );

    let narration = match_result
        .narration
        .clone()
        .or(narration)
        .unwrap_or_else(|| format!("Trade {}", symbol));

    let tx = Transaction::new(date, narration);

    // 交易方向与交易类型共同决定账户选型和金额符号。
    let trade_direction =
        infer_trade_direction(transaction_type.as_deref(), amount).ok_or_else(|| {
            ImporterError::Conversion(format!(
                "Cannot determine buy/sell direction for transaction type '{}' (symbol '{}'): \
             neither buy nor sell keyword matched",
                transaction_type.as_deref().unwrap_or(""),
                symbol
            ))
        })?;
    let is_buy = trade_direction == TradeDirection::Buy;
    let repo_trade = is_repo_trade(&symbol, transaction_type.as_deref());
    let account_plan = build_trade_account_plan(match_result, config, is_buy);

    let overflow =
        || ImporterError::Conversion(format!("trade arithmetic out of range symbol={symbol}"));
    let units = quantity.abs();
    if units.is_zero() {
        return Err(ImporterError::Conversion(format!(
            "zero quantity for trade symbol={symbol}"
        )));
    }
    let price = if repo_trade {
        Decimal::from(REPO_FACE_VALUE)
    } else if let Some(value) = unit_price {
        value
    } else {
        amount
            .ok_or_else(|| ImporterError::Conversion("missing both price and amount".into()))?
            .abs()
            .checked_div(units)
            .ok_or_else(overflow)?
    };
    if price < Decimal::ZERO {
        return Err(ImporterError::Conversion(format!(
            "negative trade price symbol={symbol}"
        )));
    }
    let principal = units.checked_mul(price).ok_or_else(overflow)?;
    let fees = fee
        .unwrap_or_default()
        .checked_add(tax.unwrap_or_default())
        .ok_or_else(overflow)?;
    let cash = match amount {
        Some(value) => value.abs(),
        None if is_buy => principal.checked_add(fees).ok_or_else(overflow)?,
        None => principal.checked_sub(fees).ok_or_else(overflow)?,
    };
    if cash < Decimal::ZERO {
        return Err(ImporterError::Conversion(
            "fees exceed gross proceeds".into(),
        ));
    }
    let delta = cash - principal;
    let holdings = Posting::new(account_plan.holdings_account).with_amount(Amount::new(
        if is_buy { units } else { -units },
        commodity_symbol,
    ));
    let holdings = if is_buy || repo_trade {
        holdings.with_cost(Cost::new(price, cash_currency.clone()))
    } else {
        holdings
            .with_inferred_cost()
            .with_price(Price::new(price, cash_currency.clone()))
    };
    let tx = tx.with_posting(holdings).with_posting(
        Posting::new(account_plan.cash_account).with_amount(Amount::new(
            if is_buy { -cash } else { cash },
            cash_currency.clone(),
        )),
    );
    let mut tx = if is_buy {
        append_buy_fee_or_rounding(
            tx,
            delta,
            &cash_currency,
            &account_plan.fee_account,
            &account_plan.rounding_account,
        )
    } else if repo_trade {
        append_repo_interest_or_loss(
            tx,
            delta,
            &cash_currency,
            &account_plan.interest_account,
            &account_plan.fee_account,
        )
    } else {
        append_fee_delta(tx, -delta, &cash_currency, &account_plan.fee_account)
            .with_posting(Posting::new(account_plan.pnl_account))
    };
    tx.trade_fees = fees;
    tx = tx.with_meta("symbol", MetaValue::String(symbol));
    if let Some(security_name) = security_name {
        tx = tx.with_meta("securityName", MetaValue::String(security_name));
    }
    tx = append_order_id(tx, provider_name, reference);
    tx = append_extra_metadata(tx, provider_name, extra);
    tx = apply_match_result(
        tx,
        provider_name,
        match_result,
        payee.or_else(|| Some(options.default_payee.to_string())),
        display_name,
    );

    if let Some(fee) = fee {
        tx = tx.with_meta("fee", MetaValue::Number(fee));
    }
    if let Some(tax) = tax {
        tx = tx.with_meta("tax", MetaValue::Number(tax));
    }

    Ok(tx)
}

/// 构建 ETF 份额分拆交易：移除旧份额 + 添加新份额，无现金无 PnL。
fn build_split_transaction(
    provider_name: &str,
    display_name: &str,
    options: SecurityTransformOptions,
    match_result: &MatchResult,
    config: &ProviderConfig,
    context: SecurityRecordContext,
) -> ImporterResult<Transaction> {
    let date = context.date;
    let cash_currency = context.cash_currency;
    let symbol = context
        .symbol
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ImporterError::Conversion("missing split symbol".into()))?;
    let security_name = context.security_name.clone();
    let quantity = context
        .quantity
        .filter(|v| !v.is_zero())
        .ok_or_else(|| ImporterError::Conversion("missing or zero split quantity".into()))?;
    let narration = match_result
        .narration
        .clone()
        .or(context.narration)
        .unwrap_or_else(|| format!("Split {}", symbol));

    let commodity_symbol = normalize_security_commodity(
        &symbol,
        context.transaction_type.as_deref(),
        security_name.as_deref(),
    );

    let account_plan = build_trade_account_plan(match_result, config, false);

    let decimal = |field: &str| {
        context
            .extra
            .get(field)
            .map(|value| {
                crate::utils::decimal::parse_decimal(value)
                    .ok_or_else(|| ImporterError::Conversion(format!("invalid split {field}")))
            })
            .transpose()
    };
    let total_cost = decimal("netPnl")?.unwrap_or_default().abs();
    let new_quantity = decimal("position")?.unwrap_or(quantity);

    // 新成本价 = 总成本 / 新份额数
    if new_quantity <= Decimal::ZERO {
        return Err(ImporterError::Conversion(
            "split position must be positive".into(),
        ));
    }
    let new_unit_cost = if !total_cost.is_zero() {
        total_cost
            .checked_div(new_quantity)
            .ok_or_else(|| ImporterError::Conversion("split unit cost overflow".into()))?
            .round_dp(4)
    } else {
        rust_decimal::Decimal::ZERO
    };

    let mut tx = Transaction::new(date, narration);

    // 移除旧份额（用 {} 让 inventory 系统匹配原始 lot）
    tx = tx.with_posting(
        Posting::new(&account_plan.holdings_account)
            .with_amount(Amount::new(-quantity.abs(), commodity_symbol.clone()))
            .with_inferred_cost(),
    );

    // 添加新份额（调整后成本）
    if !new_unit_cost.is_zero() {
        tx = tx.with_posting(
            Posting::new(&account_plan.holdings_account)
                .with_amount(Amount::new(new_quantity, commodity_symbol.clone()))
                .with_cost(Cost::new(new_unit_cost, cash_currency.clone())),
        );
    } else {
        tx = tx.with_posting(
            Posting::new(&account_plan.holdings_account)
                .with_amount(Amount::new(new_quantity, commodity_symbol)),
        );
    }

    tx = tx.with_meta("symbol", MetaValue::String(symbol));
    if let Some(name) = security_name {
        tx = tx.with_meta("securityName", MetaValue::String(name));
    }

    tx = append_order_id(tx, provider_name, context.reference);
    tx = append_extra_metadata(tx, provider_name, context.extra);
    tx = apply_match_result(
        tx,
        provider_name,
        match_result,
        context
            .payee
            .or_else(|| Some(options.default_payee.to_string())),
        display_name,
    );

    Ok(tx)
}

#[cfg(test)]
mod tests;
