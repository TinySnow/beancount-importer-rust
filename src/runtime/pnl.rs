//! Profit is only defined for fully resolved sales in one quote currency.
use crate::{
    error::{ImporterError, ImporterResult},
    model::{
        config::meta_value::MetaValue,
        transaction::{FinancialEvent, Transaction},
    },
};
use rust_decimal::Decimal;

pub(crate) fn annotate_trade_profit_metadata(
    transactions: &mut [Transaction],
) -> ImporterResult<()> {
    for tx in transactions {
        let (mut proceeds, mut basis) = (Decimal::ZERO, Decimal::ZERO);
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
                // Sum the two legs independently. A recurring split price can
                // lose its last digit if subtracted from a large price first.
                let units = amount.number.abs();
                let add = |sum: Decimal, unit: Decimal| {
                    unit.checked_mul(units)
                        .and_then(|value| sum.checked_add(value))
                        .ok_or_else(overflow)
                };
                proceeds = add(proceeds, price.number)?;
                basis = add(basis, cost.number)?;
            }
        }
        if quote.is_none() || unresolved {
            continue;
        }
        let Some(FinancialEvent::Trade { fees, .. }) = tx.event else {
            continue;
        };
        if !sold && fees.is_zero() {
            continue;
        }
        let gross = proceeds.checked_sub(basis).ok_or_else(overflow)?;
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

        use crate::model::transaction::{FinancialEvent, TradeDirection};
        let mut transactions = vec![buy, sell];
        for (tx, (side, price, cash, delta)) in transactions.iter_mut().zip([
            (TradeDirection::Buy, dec!(3.06), dec!(306.1), dec!(0.1)),
            (TradeDirection::Sell, dec!(3.07), dec!(306.9), dec!(-0.1)),
        ]) {
            tx.event = Some(FinancialEvent::Trade {
                side,
                units: dec!(100),
                price,
                cash,
                delta,
                fees: dec!(0.1),
                repo: false,
            });
        }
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
        transactions[0].event = Some(super::FinancialEvent::Trade {
            side: crate::model::transaction::TradeDirection::Sell,
            units: dec!(100),
            price: dec!(3.07),
            cash: dec!(306.88),
            delta: dec!(-0.12),
            fees: dec!(0.12),
            repo: false,
        });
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
        transactions[0].event = Some(super::FinancialEvent::Trade {
            side: crate::model::transaction::TradeDirection::Sell,
            units: dec!(100),
            price: dec!(3.07),
            cash: dec!(306.9),
            delta: dec!(-0.1),
            fees: dec!(0.1),
            repo: false,
        });
        annotate_trade_profit_metadata(&mut transactions).unwrap();

        assert_eq!(metadata_number(&transactions[0], "grossPnl"), None);
        assert_eq!(metadata_number(&transactions[0], "feeTotal"), None);
        assert_eq!(metadata_number(&transactions[0], "netPnl"), None);
    }
}
