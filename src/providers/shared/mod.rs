//! 跨 Provider 的共享转换能力。
//!
//! 本模块聚合两类通用转换流程：
//! - 现金流类转换（银行卡、钱包、第三方支付）；
//! - 证券类转换（现货交易、逆回购、银证转账）。
//!
//! 各分支先确定借贷方向、金额与事件，再统一附上交易对方、来源和扩展字段。
//! 新增分支应沿用这一顺序，避免从规则改写后的文本反推费用或持仓。

pub(crate) mod cashflow;
pub(crate) mod securities;
pub(crate) mod transaction_enricher;

pub(crate) use cashflow::transform_cashflow_record;
pub(crate) use securities::transform_security_record;
pub(crate) use transaction_enricher::{cash_transaction, enrich};
