//! 供应商根据源账单核实的交易事实。规则可以选择记账账户，不能靠展示文本修改费用、
//! 买卖方向或份额。这里的数值供库存和收益计算使用，不从渲染出的账本字段反推。
use rust_decimal::Decimal;

/// 持仓变动方向独立于数量正负，不同券商导出的数量符号可能不同。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TradeDirection {
    /// 增加持仓，通常伴随现金流出。
    Buy,
    /// 减少持仓，取得成本由已有买入批次确定。
    Sell,
}

/// 分拆后的份额，以及可选的原总成本核对值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitTerms {
    /// 分拆完成后的总份额，必须大于零，不能填新旧份额的差。
    pub new_quantity: Decimal,
    /// 源账单另列的总成本。省略时由旧批次决定，填零则要求旧批次合计也为零。
    pub total_cost: Option<Decimal>,
}

/// 转换完成、库存结算之前的事件。买卖中的数量和现金都用绝对值表示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FinancialEvent {
    /// 收支、转账或现金收益，不消耗持仓批次。
    Cash {
        /// 原始现金金额。过账的正负另由借贷方向决定。
        amount: Decimal,
    },
    /// 普通成交和逆回购共享的交割信息。
    Trade {
        /// 买卖方向，用来确定持仓和现金各自的正负号。
        side: TradeDirection,
        /// 成交份额的绝对值。
        units: Decimal,
        /// 本次成交单价。逆回购使用面值，普通卖出还要另查原始买入成本。
        price: Decimal,
        /// 实收或实付现金的绝对值。
        cash: Decimal,
        /// 现金绝对值减成交本金，正负含义随买卖方向改变。
        delta: Decimal,
        /// 本笔确认的费用和税费合计，显式零与未提供的处理不同。
        fees: Decimal,
        /// 是否按逆回购面值和利息处理。
        repo: bool,
    },
    /// 用原有总成本换入新份额，不产生买卖收益。
    Split {
        /// 要从旧批次中扣除的份额，按正数保存。
        old_units: Decimal,
        /// 新份额与可选的核对金额。
        terms: SplitTerms,
        /// 旧批次和新批次共同使用的成本币种。
        currency: String,
    },
}
