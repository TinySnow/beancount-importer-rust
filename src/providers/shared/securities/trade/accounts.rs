//! Borrow configured names and derive only accounts used by this trade.
use super::super::logic::{broker_cash, derive_rounding_account};
use crate::model::{config::provider::ProviderConfig, rule::match_result::MatchResult};
use rust_decimal::Decimal;
use std::borrow::Cow;

pub(super) struct TradeAccounts<'a> {
    pub rules: &'a MatchResult,
    pub config: &'a ProviderConfig,
    pub buy: bool,
}

impl TradeAccounts<'_> {
    pub fn holdings(&self) -> &str {
        let side = if self.buy {
            &self.rules.debit_account
        } else {
            &self.rules.credit_account
        };
        side.as_deref()
            .or(self.config.default_asset_account.as_deref())
            .unwrap_or("Assets:Investments")
    }

    pub fn cash(&self) -> String {
        let side = if self.buy {
            &self.rules.credit_account
        } else {
            &self.rules.debit_account
        };
        side.clone().unwrap_or_else(|| broker_cash(self.config))
    }

    pub fn pnl(&self) -> &str {
        self.rules
            .pnl_account
            .as_deref()
            .or_else(|| self.config.securities_pnl_account())
            .or(self.config.default_income_account.as_deref())
            .filter(|s| *s != "Income:Unknown")
            .unwrap_or("Income:Investing:Capital-Gains")
    }

    pub fn adjustment(&self, repo: bool, delta: Decimal) -> Cow<'_, str> {
        if repo && !self.buy && delta.is_sign_positive() {
            return self
                .rules
                .repo_interest_account
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| self.config.securities_repo_interest_account())
                .unwrap_or("Income:Investing:Interest")
                .into();
        }
        let fee = self
            .rules
            .fee_account
            .as_deref()
            .or_else(|| self.config.securities_fee_account())
            .or(self.config.default_expense_account.as_deref())
            .unwrap_or("Expenses:Investing:Fees");
        if self.buy && delta.is_sign_negative() {
            return self
                .rules
                .rounding_account
                .as_deref()
                .or_else(|| self.config.securities_rounding_account())
                .map(Cow::Borrowed)
                .unwrap_or_else(|| Cow::Owned(derive_rounding_account(fee)));
        }
        fee.into()
    }
}
