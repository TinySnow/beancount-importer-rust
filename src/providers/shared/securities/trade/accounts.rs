//! 根据买卖方向选择账户。已经配置好的名称尽量直接借用，只有要拼出新名称时才分配字符串。
use super::super::logic::{broker_cash, derive_rounding_account};
use crate::model::{config::provider::ProviderConfig, rule::match_result::MatchResult};
use rust_decimal::Decimal;
use std::borrow::Cow;

/// 一笔交易的账户选择依据。买入时持仓在借方，卖出时持仓在贷方。
pub(super) struct TradeAccounts<'a> {
    pub rules: &'a MatchResult,
    pub config: &'a ProviderConfig,
    pub buy: bool,
}

impl TradeAccounts<'_> {
    /// 先找规则中对应持仓的一侧，再用默认资产账户。分拆的移出和移入共用同一账户。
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

    /// 现金与持仓分居借贷两侧。规则未指定现金侧时，按券商的现金账户约定选择。
    pub fn cash(&self) -> String {
        let side = if self.buy {
            &self.rules.credit_account
        } else {
            &self.rules.debit_account
        };
        side.clone().unwrap_or_else(|| broker_cash(self.config))
    }

    /// 选择普通卖出的盈亏承接账户。未分类收入占位值会让位于投资收益专用账户。
    pub fn pnl(&self) -> &str {
        self.rules
            .pnl_account
            .as_deref()
            .or_else(|| self.config.securities_pnl_account())
            .or(self.config.default_income_account.as_deref())
            .filter(|s| *s != "Income:Unknown")
            .unwrap_or("Income:Investing:Capital-Gains")
    }

    /// 为非零交割差额选择账户。逆回购到期多收的部分记利息，买入少付的部分记舍入差异，
    /// 其余走费用账户。这里选择分录去向，收益计算仍使用交易事件中确认的费用。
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
        // 舍入账户未明示时，与刚选定的费用账户放在同一层级。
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
