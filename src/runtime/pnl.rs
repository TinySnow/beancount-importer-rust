//! Profit is only defined for fully resolved sales in one quote currency.
use crate::{
    error::{ImporterError, ImporterResult},
    model::{config::meta_value::MetaValue, transaction::Transaction},
};
use rust_decimal::Decimal;

pub(crate) fn annotate_trade_profit_metadata(
    transactions: &mut [Transaction],
) -> ImporterResult<()> {
    for tx in transactions {
        let mut gross = Decimal::ZERO;
        let mut quote = None;
        let mut sold = false;
        let mut unresolved = false;
        let overflow =
            || ImporterError::Conversion(format!("stage=pnl date={} arithmetic overflow", tx.date));
        for p in &tx.postings {
            let Some(amount) = &p.amount else { continue };
            if p.inferred_cost {
                unresolved = true;
                break;
            }
            let Some(cost) = &p.cost else { continue };
            if quote.is_some_and(|q| q != cost.currency)
                || p.price
                    .as_ref()
                    .is_some_and(|price| price.currency != cost.currency)
            {
                return Err(ImporterError::Conversion(format!(
                    "stage=pnl date={} commodity={} inconsistent quote and cost currency",
                    tx.date, amount.currency
                )));
            }
            quote = Some(cost.currency.as_str());
            if amount.number < Decimal::ZERO {
                let Some(price) = &p.price else {
                    unresolved = true;
                    break;
                };
                sold = true;
                gross = price
                    .number
                    .checked_sub(cost.number)
                    .and_then(|delta| delta.checked_mul(amount.number.abs()))
                    .and_then(|pnl| gross.checked_add(pnl))
                    .ok_or_else(overflow)?;
            }
        }
        let Some(currency) = quote else { continue };
        if unresolved {
            continue;
        }
        let mut fees = tx.trade_fees;
        if fees.is_zero() {
            for p in &tx.postings {
                if p.account.starts_with("Expenses:")
                    && let Some(amount) = &p.amount
                    && amount.currency == currency
                    && amount.number > Decimal::ZERO
                {
                    fees = fees.checked_add(amount.number).ok_or_else(overflow)?;
                }
            }
        }
        if !sold && fees.is_zero() {
            continue;
        }
        let net = gross.checked_sub(fees).ok_or_else(overflow)?;
        for (key, value) in [("grossPnl", gross), ("feeTotal", fees), ("netPnl", net)] {
            tx.metadata.insert(key.into(), MetaValue::Number(value));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;
    use rust_decimal::Decimal;
    use rust_decimal_macros::dec;

    use crate::model::{
        account::{amount::Amount, cost::Cost, posting::Posting, price::Price},
        config::meta_value::MetaValue,
        transaction::Transaction,
    };

    use super::annotate_trade_profit_metadata;

    fn metadata_number(tx: &Transaction, key: &str) -> Option<Decimal> {
        match tx.metadata.get(key) {
            Some(MetaValue::Number(value)) => Some(*value),
            _ => None,
        }
    }

    #[test]
    fn annotates_trade_profit_metadata_for_buy_and_sell() {
        let buy = Transaction::new(
            NaiveDate::from_ymd_opt(2025, 12, 2).expect("valid date"),
            "security buy",
        )
        .with_posting(
            Posting::new("Assets:Invest:Broker:Securities")
                .with_amount(Amount::new(dec!(100), "SEC_159915"))
                .with_cost(Cost::new(dec!(3.06), "CNY")),
        )
        .with_posting(
            Posting::new("Assets:Invest:Broker:Cash").with_amount(Amount::new(dec!(-306.1), "CNY")),
        )
        .with_posting(
            Posting::new("Expenses:Finance:Trading:Fee").with_amount(Amount::new(dec!(0.1), "CNY")),
        );

        let sell = Transaction::new(
            NaiveDate::from_ymd_opt(2025, 12, 5).expect("valid date"),
            "security sell",
        )
        .with_posting(
            Posting::new("Assets:Invest:Broker:Securities")
                .with_amount(Amount::new(dec!(-100), "SEC_159915"))
                .with_cost(Cost::new(dec!(3.06), "CNY"))
                .with_price(Price::new(dec!(3.07), "CNY")),
        )
        .with_posting(
            Posting::new("Assets:Invest:Broker:Cash").with_amount(Amount::new(dec!(306.9), "CNY")),
        )
        .with_posting(
            Posting::new("Expenses:Finance:Trading:Fee").with_amount(Amount::new(dec!(0.1), "CNY")),
        )
        .with_posting(Posting::new("Income:Finance:Trading:PnL"));

        let mut transactions = vec![buy, sell];
        annotate_trade_profit_metadata(&mut transactions).unwrap();

        assert_eq!(metadata_number(&transactions[0], "grossPnl"), Some(dec!(0)));
        assert_eq!(
            metadata_number(&transactions[0], "feeTotal"),
            Some(dec!(0.1))
        );
        assert_eq!(
            metadata_number(&transactions[0], "netPnl"),
            Some(dec!(-0.1))
        );

        assert_eq!(
            metadata_number(&transactions[1], "grossPnl"),
            Some(dec!(1.0))
        );
        assert_eq!(
            metadata_number(&transactions[1], "feeTotal"),
            Some(dec!(0.1))
        );
        assert_eq!(metadata_number(&transactions[1], "netPnl"), Some(dec!(0.9)));
    }

    #[test]
    fn rules_cannot_overwrite_source_fees() {
        let sell = Transaction::new(
            NaiveDate::from_ymd_opt(2025, 12, 5).expect("valid date"),
            "security sell",
        )
        .with_posting(
            Posting::new("Assets:Invest:Broker:Securities")
                .with_amount(Amount::new(dec!(-100), "SEC_159915"))
                .with_cost(Cost::new(dec!(3.06), "CNY"))
                .with_price(Price::new(dec!(3.07), "CNY")),
        )
        .with_posting(
            Posting::new("Assets:Invest:Broker:Cash").with_amount(Amount::new(dec!(306.88), "CNY")),
        )
        .with_posting(
            Posting::new("Expenses:Finance:Trading:Fee")
                .with_amount(Amount::new(dec!(0.12), "CNY")),
        )
        .with_meta("fee", MetaValue::Number(dec!(0.1)))
        .with_meta("tax", MetaValue::Number(dec!(0.02)));

        let mut transactions = vec![sell];
        transactions[0].trade_fees = dec!(0.12);
        transactions[0]
            .metadata
            .insert("fee".into(), MetaValue::Number(dec!(500)));
        annotate_trade_profit_metadata(&mut transactions).unwrap();

        assert_eq!(
            metadata_number(&transactions[0], "grossPnl"),
            Some(dec!(1.0))
        );
        assert_eq!(
            metadata_number(&transactions[0], "feeTotal"),
            Some(dec!(0.12))
        );
        assert_eq!(
            metadata_number(&transactions[0], "netPnl"),
            Some(dec!(0.88))
        );
    }

    #[test]
    fn skips_profit_metadata_when_sell_lot_is_unresolved() {
        let unresolved_sell = Transaction::new(
            NaiveDate::from_ymd_opt(2025, 12, 5).expect("valid date"),
            "unresolved sell",
        )
        .with_posting(
            Posting::new("Assets:Invest:Broker:Securities")
                .with_amount(Amount::new(dec!(-100), "SEC_159915"))
                .with_inferred_cost()
                .with_price(Price::new(dec!(3.07), "CNY")),
        )
        .with_posting(
            Posting::new("Assets:Invest:Broker:Cash").with_amount(Amount::new(dec!(306.9), "CNY")),
        )
        .with_posting(
            Posting::new("Expenses:Finance:Trading:Fee").with_amount(Amount::new(dec!(0.1), "CNY")),
        );

        let mut transactions = vec![unresolved_sell];
        annotate_trade_profit_metadata(&mut transactions).unwrap();

        assert_eq!(metadata_number(&transactions[0], "grossPnl"), None);
        assert_eq!(metadata_number(&transactions[0], "feeTotal"), None);
        assert_eq!(metadata_number(&transactions[0], "netPnl"), None);
    }
}
