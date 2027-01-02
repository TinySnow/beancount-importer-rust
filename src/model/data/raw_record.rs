//! 原始交易记录模型。
//!
//! [`RawRecord`] 表示从银行、券商或支付平台账单解析得到的一条中间记录。
//! 该类型尽量保留上游原始语义，并通过 `extra` 字段承载供应商特有字段，
//! 以便后续映射规则统一读取。
//!
//! 例如银行的“退款”描述业务类型，收入列的非零金额描述资金方向。两者需要同时保留，
//! 前者让规则识别退款，后者决定哪一侧增加现金。时间与委托日同理，展示备注不能改动成交顺序。
//!
//! 行号、时间、分列方向和分拆信息等运行时字段跳过序列化。若要增加影响结算的字段，
//! 同时检查其在读取、证券排序暂存与还原、事件构造中的传递。
//!
//! # 示例
//! ```rust
//! use beancount_importer_rust::model::data::raw_record::RawRecord;
//! use chrono::NaiveDate;
//! use rust_decimal::Decimal;
//!
//! let mut record = RawRecord::new();
//! record.date = Some(NaiveDate::from_ymd_opt(2026, 1, 15).unwrap());
//! record.amount = Some(Decimal::from_str_exact("100.00").unwrap());
//! record.currency = Some("CNY".to_string());
//! record.transaction_type = Some("deposit".to_string());
//! record.set_extra("type", "income");
//!
//! assert_eq!(record.get("currency"), Some("CNY"));
//! assert_eq!(record.get("type"), Some("income"));
//! assert!(!record.is_security_transaction());
//! ```

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// 收支分列提供的资金方向独立于银行的业务类型、规则字段和金额符号。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CashflowDirection {
    /// 收入或转入，通常增加本方资产。
    Income,
    /// 支出或转出，通常减少本方资产。
    Expense,
}

impl CashflowDirection {
    /// 识别中英文方向提示。未知文本保持未定，留给调用方判断能否使用符号回退。
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        let normalized = raw.to_ascii_lowercase();
        if raw.contains("支出")
            || raw.contains("转出")
            || normalized.contains("expense")
            || normalized == "out"
        {
            Some(Self::Expense)
        } else if raw.contains("收入")
            || raw.contains("转入")
            || normalized.contains("income")
            || normalized == "in"
        {
            Some(Self::Income)
        } else {
            None
        }
    }

    /// 返回补入规则字段的统一中文方向，避免不同银行的“转入”和“收入”需要重复配置。
    pub fn label(self) -> &'static str {
        match self {
            Self::Income => "收入",
            Self::Expense => "支出",
        }
    }
}

/// 从源账单解析出的标准化中间记录。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RawRecord {
    /// 源文件物理行号，从 1 开始。手工构造时的零表示未知，不写入用户可见元数据。
    #[serde(skip)]
    pub source_line: usize,
    /// 源成交时间。缺失与明确的午夜不同，同日证券按它和输入次序排列。
    #[serde(skip)]
    pub executed_at: Option<chrono::NaiveTime>,
    /// 收支分列等来源给出的方向，不因摘要或金额取绝对值而改变。
    #[serde(skip)]
    pub split_direction: Option<CashflowDirection>,
    /// 在匹配规则前解析出的源委托日，缺失时只在排序比较中借用交易日。
    #[serde(skip)]
    pub commission_date: Option<NaiveDate>,
    /// 仅分拆需要新份额和可选总成本，按需分配以减少普通行占用。
    #[serde(skip)]
    pub split: Option<Box<crate::model::transaction::SplitTerms>>,
    /// 交易日期。
    pub date: Option<NaiveDate>,
    /// 交易金额（正负方向由上游解析规则决定）。
    pub amount: Option<Decimal>,
    /// 交易币种或商品代码（例如 `CNY`、`USD`）。
    pub currency: Option<String>,
    /// 收款方/商户/对手方名称。
    pub payee: Option<String>,
    /// 交易摘要或备注。
    pub narration: Option<String>,
    /// 标准化交易类型（例如 `income`、`expense`、`transfer`）。
    pub transaction_type: Option<String>,
    /// 上游记录状态（例如成功、撤销、待入账）。
    pub status: Option<String>,
    /// 交易流水号、订单号或外部引用。
    pub reference: Option<String>,

    /// 证券代码（例如 `AAPL`、`510300`）。
    pub symbol: Option<String>,
    /// 证券名称。
    pub security_name: Option<String>,
    /// 成交数量。
    pub quantity: Option<Decimal>,
    /// 成交单价。
    pub unit_price: Option<Decimal>,
    /// 手续费等交易费用。
    pub fee: Option<Decimal>,
    /// 税费金额。
    pub tax: Option<Decimal>,

    /// 供应商专属扩展字段。
    ///
    /// 使用 `#[serde(flatten)]` 后，序列化/反序列化时这些键值会直接并入对象顶层，
    /// 方便接收结构不固定的上游数据。
    #[serde(flatten)]
    pub extra: HashMap<String, String>,
}

impl RawRecord {
    /// 创建一条空的原始记录。
    ///
    /// # 返回值
    /// 返回所有标准字段均为 `None`、`extra` 为空映射的 [`RawRecord`]。
    ///
    /// # 示例
    /// ```rust
    /// use beancount_importer_rust::model::data::raw_record::RawRecord;
    ///
    /// let record = RawRecord::new();
    /// assert!(record.amount.is_none());
    /// assert!(record.extra.is_empty());
    /// ```
    pub fn new() -> Self {
        Self::default()
    }

    /// 按字段名读取字符串值。
    ///
    /// 日期和十进制字段不在这里临时生成字符串。规则匹配器会单独为这些字段选择数值或文本比较。
    ///
    /// 读取顺序如下：
    /// 1. 优先匹配内置标准字段（如 `payee`、`currency`）。
    /// 2. 对于 `type`，优先读取 `extra.type`，若不存在再回退到 `transaction_type`。
    /// 3. 未命中标准字段时，回退读取 `extra[field]`。
    ///
    /// # 参数
    /// - `field`：要读取的字段名
    ///
    /// # 返回值
    /// 返回字段对应的字符串切片；若字段不存在则返回 `None`。
    ///
    /// # 示例
    /// ```rust
    /// use beancount_importer_rust::model::data::raw_record::RawRecord;
    ///
    /// let mut record = RawRecord::new();
    /// record.transaction_type = Some("expense".to_string());
    /// record.set_extra("type", "custom-expense");
    /// record.set_extra("peer", "Alice");
    ///
    /// assert_eq!(record.get("type"), Some("custom-expense"));
    /// assert_eq!(record.get("transaction_type"), Some("expense"));
    /// assert_eq!(record.get("peer"), Some("Alice"));
    /// assert_eq!(record.get("unknown"), None);
    /// ```
    pub fn get(&self, field: &str) -> Option<&str> {
        match field {
            "payee" => self.payee.as_deref(),
            "narration" => self.narration.as_deref(),
            "transaction_type" => self.transaction_type.as_deref(),
            // 兼容规则里常用的 `type` 字段：
            // 优先使用 extra.type；若未显式映射，则回退到标准 transaction_type。
            "type" => self
                .extra
                .get("type")
                .map(String::as_str)
                .or(self.transaction_type.as_deref()),
            "status" => self.status.as_deref(),
            "reference" => self.reference.as_deref(),
            "symbol" => self.symbol.as_deref(),
            "security_name" => self.security_name.as_deref(),
            "currency" => self.currency.as_deref(),
            // peer 和 peerAccount 仍按原名读取，不别名到 counterparty。
            _ => self.extra.get(field).map(String::as_str),
        }
    }

    /// 设置供应商扩展字段。
    ///
    /// 若 `key` 已存在，则使用新值覆盖旧值。
    ///
    /// # 参数
    /// - `key`：扩展字段名
    /// - `value`：字段值
    ///
    /// # 示例
    /// ```rust
    /// use beancount_importer_rust::model::data::raw_record::RawRecord;
    ///
    /// let mut record = RawRecord::new();
    /// record.set_extra("channel", "bank");
    /// record.set_extra("channel", "broker");
    ///
    /// assert_eq!(record.get("channel"), Some("broker"));
    /// ```
    pub fn set_extra(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.extra.insert(key.into(), value.into());
    }

    /// 按标准业务类型识别分拆。只有该场景才允许用旧版 position 列表示新份额。
    pub(crate) fn is_split(&self) -> bool {
        self.transaction_type.as_deref().is_some_and(|kind| {
            kind.contains("分拆")
                || kind.contains("拆分")
                || kind.trim().eq_ignore_ascii_case("split")
        })
    }

    /// 粗略判断是否同时给出了代码和数量，不验证数量大小或买卖方向。
    /// 分红也可能列出持有股数，实际分录必须再按业务类型分类。
    ///
    /// # 返回值
    /// - `true`：`symbol` 与 `quantity` 均存在
    /// - `false`：否则
    ///
    /// # 示例
    /// ```rust
    /// use beancount_importer_rust::model::data::raw_record::RawRecord;
    /// use rust_decimal::Decimal;
    ///
    /// let mut record = RawRecord::new();
    /// assert!(!record.is_security_transaction());
    ///
    /// record.symbol = Some("AAPL".to_string());
    /// record.quantity = Some(Decimal::from_str_exact("10").unwrap());
    /// assert!(record.is_security_transaction());
    /// ```
    pub fn is_security_transaction(&self) -> bool {
        self.symbol.is_some() && self.quantity.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::RawRecord;

    /// 交易对方和对方账号按各自原键查询，避免错误借用其他列。
    #[test]
    fn peer_fields_are_not_aliased_to_counterparty() {
        let mut record = RawRecord::new();
        record.set_extra("peer", "A");
        record.set_extra("peerAccount", "B");

        assert_eq!(record.get("peer"), Some("A"));
        assert_eq!(record.get("peerAccount"), Some("B"));
        assert_eq!(record.get("counterparty"), None);
        assert_eq!(record.get("counterpartyAccount"), None);
    }
}
