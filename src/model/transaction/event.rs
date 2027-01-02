//! Verified import facts. Neither metadata nor rendered account names are inputs to settlement.
use rust_decimal::Decimal;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TradeDirection {
    Buy,
    Sell,
}

/// The broker's post-split quantity and optional independent statement of basis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitTerms {
    pub new_quantity: Decimal,
    pub total_cost: Option<Decimal>,
}

/// A normalized event before FIFO settlement. Cash amounts on trades are absolute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FinancialEvent {
    Cash {
        amount: Decimal,
    },
    Trade {
        side: TradeDirection,
        units: Decimal,
        price: Decimal,
        cash: Decimal,
        /// Difference between settled cash and gross principal.
        delta: Decimal,
        fees: Decimal,
        repo: bool,
    },
    Split {
        old_units: Decimal,
        terms: SplitTerms,
        currency: String,
    },
}
