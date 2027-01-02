//! 跨 Provider 的现金流转换模块。
//!
//! 关注“现金进出”场景（例如银行卡流水、钱包账单、第三方支付明细），
//! 例如支出 30 元，借费用账户 30，贷资产账户 30。若规则只认出银行卡，
//! 它只需改贷方，借方仍可由另一条分类规则或默认费用账户提供。
//!
//! 收支分列时取非零列的方向，单列才由 `classify` 判断。由 `transform` 选定账户，
//! 最终按借正、贷负生成金额相反的两条过账。

mod classify;
mod transform;

pub(crate) use transform::transform_cashflow_record;
