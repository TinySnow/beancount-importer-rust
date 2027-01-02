//! 跨 Provider 的证券交易转换模块。
//!
//! 先看业务含义，再看是否带代码。红利即使带着持有股数，也只改变现金与收入。
//! 银证转账只在两个资产账户之间划转。其余记录交给交易分支检查买卖、逆回购或分拆。
//!
//! `logic` 负责分类，`context` 携带源行和规则结果，`trade` 构造持仓过账。
//! 这里可以确定交易价格和现金，但卖出的取得成本必须等运行时查询买入批次。

mod context;
mod income;
mod logic;
mod normalize;
mod trade;
mod transfer;
mod transform;

pub(crate) use logic::broker_cash;
pub(crate) use transform::transform_security_record;

/// 逆回购以每份 100 个计价单位计算本金，账单上的报价可能是利率。
pub(super) const REPO_FACE_VALUE: i64 = 100;

/// 银证转账对手资产账户默认值。
pub(super) const DEFAULT_TRANSFER_ASSET_ACCOUNT: &str = "Assets:Transfer:Broker";
