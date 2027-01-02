//! 跨 Provider 的证券交易转换模块。
//!
//! 统一处理证券相关流水的三类核心场景：
//! - 普通买卖（现货）；
//! - 逆回购；
//! - 银证资金划转。
//!
//! 模块内部完成交易分类、账户规划、分录构建和元数据补充，
//! 对外暴露单一入口 `transform_security_record`。

mod context;
mod income;
mod logic;
mod normalize;
mod trade;
mod transfer;
mod transform;

pub(crate) use logic::broker_cash;
pub(crate) use transform::transform_security_record;

/// 逆回购统一按每份 100 CNY 面值建模。
pub(super) const REPO_FACE_VALUE: i64 = 100;

/// 银证转账对手资产账户默认值。
pub(super) const DEFAULT_TRANSFER_ASSET_ACCOUNT: &str = "Assets:Transfer:Broker";
