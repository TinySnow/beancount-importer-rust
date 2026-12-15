//! 证券转换中的语义判定与账户推导逻辑。
//!
//! 该模块不直接创建分录，专注于：
//! - 交易类型分类；
//! - 方向推断；
//! - 账户名称推导；
//! - 特殊交易（逆回购）识别。

use rust_decimal::Decimal;

/// 交易种类语义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TransactionKind {
    /// 纯现金划转（如银证转账）。
    CashTransfer,
    /// 证券现金收益（红利、股息等）：只改变现金与收入，不改变持仓。
    ///
    /// 这类记录通常也带证券代码与数量（享有分红的股数），不能按
    /// “有证券代码就是买卖”归类，否则会被当作 0 元卖出冲掉持仓。
    CashIncome,
    /// 证券交易（买入、卖出、逆回购等）。
    SecurityTrade,
}

/// 资金方向语义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Direction {
    /// 资金流入券商现金账户。
    In,
    /// 资金流出券商现金账户。
    Out,
}

/// 证券交易方向语义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TradeDirection {
    /// 买入方向。
    Buy,
    /// 卖出方向。
    Sell,
}

/// 从手续费账户推导舍入差异账户。
///
/// 例如：
/// - `Expenses:Broker:Galaxy:Fee` -> `Expenses:Broker:Galaxy:Rounding`
/// - 无层级时回落到 `Expenses:Investing:Rounding`
pub(super) fn derive_rounding_account(fee_account: &str) -> String {
    if let Some((prefix, _)) = fee_account.rsplit_once(':') {
        return format!("{}:Rounding", prefix);
    }

    "Expenses:Investing:Rounding".to_string()
}

/// 识别交易种类。
///
/// 规则：
/// - 交易类型命中现金收益关键词（红利/股息/分红）时，优先判定为 `CashIncome`，
///   即使记录带有证券代码（分红股数并不是成交数量）；
/// - 证券代码非空时，判定为 `SecurityTrade`；
/// - 否则基于交易类型关键词识别是否为 `CashTransfer`；
/// - 未命中时默认 `SecurityTrade`，由后续校验报缺失字段错误。
pub(super) fn classify_transaction_kind(
    transaction_type: Option<&str>,
    symbol: Option<&str>,
) -> TransactionKind {
    // 必须先于 symbol 判断：红利入账同样带证券代码。
    if is_cash_income_keyword(transaction_type) {
        return TransactionKind::CashIncome;
    }

    if symbol.filter(|value| !value.trim().is_empty()).is_some() {
        return TransactionKind::SecurityTrade;
    }

    if is_cash_transfer_keyword(transaction_type) {
        return TransactionKind::CashTransfer;
    }

    TransactionKind::SecurityTrade
}

/// 判断交易类型是否为“证券现金收益”（红利、股息、分红等）。
///
/// 保守匹配：只识别明确的分红语义，并排除送转股、红利再投资等会改变
/// 持仓数量的事件，避免把回购/送股误当成现金收入。
fn is_cash_income_keyword(transaction_type: Option<&str>) -> bool {
    let Some(raw) = transaction_type
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return false;
    };

    let normalized = raw.to_ascii_lowercase();

    // 送转股、红利再投资会改变持仓，不是纯现金收入。
    if raw.contains("再投资")
        || raw.contains("送股")
        || raw.contains("转增")
        || raw.contains("红股")
        || normalized.contains("reinvest")
        || normalized.contains("stock dividend")
    {
        return false;
    }

    raw.contains("红利")
        || raw.contains("股息")
        || raw.contains("分红")
        || raw.contains("派息")
        || normalized.contains("dividend")
}

/// 判断交易类型是否包含“银证转账”关键词。
///
/// 只做关键字命中，不做更深语义分析；调用方负责兜底路径。
fn is_cash_transfer_keyword(transaction_type: Option<&str>) -> bool {
    transaction_type
        .map(|value| {
            value.contains("银行转证券")
                || value.contains("证券转银行")
                || value.contains("银证转账")
                || value.contains("银证转入")
                || value.contains("银证转出")
        })
        .unwrap_or(false)
}

/// 推断现金划转方向。
///
/// 优先按交易类型关键字识别；无法识别时使用金额符号回退：
/// - 正数视为资金转入券商；
/// - 负数视为资金转出券商。
pub(super) fn infer_transfer_direction(
    transaction_type: Option<&str>,
    amount: Decimal,
) -> Direction {
    if let Some(raw) = transaction_type {
        let normalized = raw.to_ascii_lowercase();

        if raw.contains("银行转证券") || raw.contains("银证转入") || normalized.contains("in")
        {
            return Direction::In;
        }
        if raw.contains("证券转银行") || raw.contains("银证转出") || normalized.contains("out")
        {
            return Direction::Out;
        }
    }

    if amount.is_sign_positive() {
        Direction::In
    } else {
        Direction::Out
    }
}

/// 由证券持仓账户推导同券商现金账户。
///
/// 例如：
/// - `Assets:Broker:Galaxy:Securities` -> `Assets:Broker:Galaxy:Cash`
/// - `Assets:Broker:Futu:Cash` -> 保持不变
pub(super) fn derive_cash_account(default_asset_account: Option<&str>) -> String {
    if let Some(account) = default_asset_account.map(str::trim) {
        if account.ends_with(":Cash") {
            return account.to_string();
        }
        if let Some(prefix) = account.strip_suffix(":Securities") {
            return format!("{}:Cash", prefix);
        }
    }

    "Assets:Broker:Cash".to_string()
}

/// 推断证券交易方向。
///
/// 先按交易类型关键词判断；只有交易类型缺失时才回退到金额符号。
/// 交易类型非空但不含买卖关键词时返回 `None`（而不是猜卖出）：
/// 红利、利息、行权等非交易事件都可能带有证券代码，把它猜成卖出
/// 会错误冲掉持仓（历史事故：红利入账被当成 0 元卖出）。
pub(super) fn infer_trade_direction(
    transaction_type: Option<&str>,
    amount: Option<Decimal>,
) -> Option<TradeDirection> {
    if let Some(raw) = transaction_type
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let normalized = raw.to_ascii_lowercase();

        if normalized.contains("sell")
            || raw.contains("卖")
            || raw.contains("赎回")
            || raw.contains("购回")
        {
            return Some(TradeDirection::Sell);
        }

        if normalized.contains("buy")
            || raw.contains("买")
            || raw.contains("申购")
            || raw.contains("回购")
        {
            return Some(TradeDirection::Buy);
        }

        return None;
    }

    // 经验规则：金额缺失或为负通常对应买入侧现金流出。
    Some(
        if amount.map(|value| value.is_sign_negative()).unwrap_or(true) {
            TradeDirection::Buy
        } else {
            TradeDirection::Sell
        },
    )
}

/// 判断是否属于 ETF 份额分拆交易。
pub(super) fn is_split_trade(transaction_type: Option<&str>) -> bool {
    transaction_type
        .map(|value| value.contains("分拆"))
        .unwrap_or(false)
}
///
/// 通过常见逆回购代码和交易类型关键词双重识别。
pub(super) fn is_repo_trade(symbol: &str, transaction_type: Option<&str>) -> bool {
    if symbol == "204001" || symbol == "131810" {
        return true;
    }

    transaction_type
        .map(|value| {
            value.contains("逆回购") || value.contains("融券回购") || value.contains("融券购回")
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use rust_decimal::Decimal;

    use super::{
        Direction, TradeDirection, TransactionKind, classify_transaction_kind, derive_cash_account,
        derive_rounding_account, infer_trade_direction, infer_transfer_direction,
    };

    #[test]
    fn derives_rounding_account_from_fee_account_prefix() {
        assert_eq!(
            derive_rounding_account("Expenses:Investing:Fees"),
            "Expenses:Investing:Rounding"
        );
    }

    #[test]
    fn detects_cash_transfer_without_symbol() {
        assert_eq!(
            classify_transaction_kind(Some("银行转证券"), None),
            TransactionKind::CashTransfer
        );
        assert_eq!(
            classify_transaction_kind(Some("证券转银行"), Some("")),
            TransactionKind::CashTransfer
        );
        assert_eq!(
            classify_transaction_kind(Some("证券买入"), None),
            TransactionKind::SecurityTrade
        );
        assert_eq!(
            classify_transaction_kind(Some("证券卖出"), Some("159915")),
            TransactionKind::SecurityTrade
        );
    }

    #[test]
    fn classifies_dividend_as_cash_income_even_with_symbol() {
        // 红利入账带有证券代码与数量（享有分红的股数），必须优先识别为
        // 现金收益，不能落入“有证券代码就是买卖”的分支。
        assert_eq!(
            classify_transaction_kind(Some("红利入账"), Some("601881")),
            TransactionKind::CashIncome
        );
        assert_eq!(
            classify_transaction_kind(Some("股息入账"), Some("601881")),
            TransactionKind::CashIncome
        );
        // 送转股/红利再投资会改变持仓，不应识别为现金收益。
        assert_eq!(
            classify_transaction_kind(Some("红利再投资"), Some("601881")),
            TransactionKind::SecurityTrade
        );
        assert_eq!(
            classify_transaction_kind(Some("分红送股"), Some("601881")),
            TransactionKind::SecurityTrade
        );
    }

    #[test]
    fn infers_transfer_direction_from_type_or_amount() {
        assert_eq!(
            infer_transfer_direction(Some("银行转证券"), Decimal::new(5000, 0)),
            Direction::In
        );
        assert_eq!(
            infer_transfer_direction(Some("证券转银行"), Decimal::new(-5000, 0)),
            Direction::Out
        );
        assert_eq!(
            infer_transfer_direction(None, Decimal::new(1, 0)),
            Direction::In
        );
        assert_eq!(
            infer_transfer_direction(None, Decimal::new(-1, 0)),
            Direction::Out
        );
    }

    #[test]
    fn derives_cash_account_from_securities_account() {
        assert_eq!(
            derive_cash_account(Some("Assets:Broker:Galaxy:Securities")),
            "Assets:Broker:Galaxy:Cash"
        );
        assert_eq!(
            derive_cash_account(Some("Assets:Broker:Futu:Cash")),
            "Assets:Broker:Futu:Cash"
        );
    }

    #[test]
    fn infers_trade_direction_from_type_or_amount() {
        assert_eq!(
            infer_trade_direction(Some("证券买入"), Some(Decimal::new(-100, 0))),
            Some(TradeDirection::Buy)
        );
        assert_eq!(
            infer_trade_direction(Some("证券卖出"), Some(Decimal::new(100, 0))),
            Some(TradeDirection::Sell)
        );
        assert_eq!(
            infer_trade_direction(None, Some(Decimal::new(-1, 0))),
            Some(TradeDirection::Buy)
        );
        assert_eq!(
            infer_trade_direction(None, Some(Decimal::new(1, 0))),
            Some(TradeDirection::Sell)
        );
    }

    #[test]
    fn does_not_guess_direction_for_unknown_transaction_type() {
        // 非空但无法识别的业务类型不能靠金额符号猜方向：
        // 红利入账正是因此被当成 0 元卖出（正数 → Sell）。
        assert_eq!(
            infer_trade_direction(Some("红利入账"), Some(Decimal::new(15, 0))),
            None
        );
        assert_eq!(
            infer_trade_direction(Some("股份转入"), Some(Decimal::ZERO)),
            None
        );
    }
}
