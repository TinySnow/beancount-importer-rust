//! 账户与分录基础模型。
//!
//! 账本里一笔交易的每个账户变动对应一条 [`crate::model::account::posting::Posting`]。
//!
//! 例如卖出 2 份证券，原来每份花 10 元，本次卖 12 元。持仓行的 [`crate::model::account::amount::Amount`]
//! 是负 2 份，[`crate::model::account::cost::Cost`] 是每份 10 元，[`crate::model::account::price::Price`] 是每份 12 元。
//! 三者分开记录才能在回放时扣对批次，并算出扣费前 4 元的收益。

pub mod amount;
pub mod cost;
pub mod posting;
pub mod price;
