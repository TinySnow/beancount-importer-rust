//! 跨 Provider 的现金流转换模块。
//!
//! 关注“现金进出”场景（例如银行卡流水、钱包账单、第三方支付明细），
//! 通过统一流程完成：
//! - 收支方向推断；
//! - 借贷账户选择；
//! - 双分录构建；
//! - 规则输出与扩展元数据附加。

mod classify;
mod transform;

pub(crate) use transform::transform_cashflow_record;
